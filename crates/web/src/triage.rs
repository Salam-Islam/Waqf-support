//! Tri d'une conversation depuis sa page (P1-T11a) : statut, assignation, priorité, étiquettes (P1-T11b2), langue (P1-T13c3), produit
//! et thème (P2-T29b). Un formulaire de deux champs, `version` (celle de la page) et `value` ; il faut pouvoir traiter les conversations (`can_assign`), sinon 403. La
//! page périmée est refusée (409) sans rien écrire. Toute décision passe par `domain::decide`. « Pas un spam » est
//! réservé à l'admin (403 sinon) et inscrit au journal d'audit, comme la correction de la langue (un code de la liste).

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget, AuditValue};
use domain::authz::{CanAssign, CanReception, can_assign, can_reception};
use domain::catalogue::CatalogueField;
use domain::conversation::{DomainError, Priority};
use domain::decide::{Command, State as Conversation, decide};
use domain::pause::Pause;
use domain::{AgentId, CatalogueItemId, ConversationNumber, Locale, TagId, Timestamp, Version, limits};
use store::conversation::{Change, PgRepo, RepoError};
use store::reply::find;

use crate::conversation_page::known_language;
use crate::done::Gesture;
use crate::i18n::Tr;
use crate::inbox::{around, conversation_done, conversation_refresh};
use crate::session::Signed;
use crate::{AppState, i18n, no_store, render};

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Assign,
    Status,
    Priority,
    Language,
    Choice(CatalogueField),
    Tag,
    Untag,
}

/// Choix « Remettre dans Libres » de « Passer à » : la demande revient à l'équipe.
const UNASSIGN: &str = "none";
/// « Non précisé » : le produit ou le thème est retiré.
pub(crate) const UNSPECIFIED: &str = "none";

struct Fields {
    version: Version,
    value: String,
    /// Demande suivante proposée après le geste (P1-T20).
    next: Option<String>,
    /// Résoudre sans avoir répondu, confirmé (P1-T22f).
    confirmed: bool,
}

/// Champs `version` et `value`, chacun présent une seule fois, `next` et `confirm=1` au plus une fois, rien d'autre.
fn fields(form: &[u8]) -> Option<Fields> {
    let pairs: Vec<_> = url::form_urlencoded::parse(form).take(limits::FORM_MAX_FIELDS + 1).collect();
    let one = |name: &str| {
        let mut found = pairs.iter().filter(|(key, _)| key == name);
        match (found.next(), found.next()) {
            (Some((_, value)), None) => Some(value.to_string()),
            _ => None,
        }
    };
    let (next, confirm) = (one("next"), one("confirm"));
    (pairs.len() == 2 + usize::from(next.is_some()) + usize::from(confirm.is_some())).then_some(())?;
    if confirm.as_deref().is_some_and(|value| value != "1") {
        return None;
    }
    let version = one("version")?;
    let digits = !version.is_empty() && version.len() <= 19 && version.bytes().all(|b| b.is_ascii_digit());
    let version = Version::new(version.parse().ok().filter(|_| digits)?).ok()?;
    Some(Fields { version, value: one("value")?, next, confirmed: confirm.is_some() })
}

/// Valeur de « Mettre en pause » dans le formulaire (P1-T20b) : la durée affichée, telle quelle. Une page ouverte avant un
/// changement des réglages fait donc ce qu'elle dit.
pub(crate) fn pause_value(pause: Pause) -> String {
    format!("snooze-{}h", pause.hours())
}

/// La seule écriture admise est celle de `pause_value`.
fn parse_pause(value: &str) -> Option<Pause> {
    let hours = value.strip_prefix("snooze-")?.strip_suffix('h')?.parse().ok()?;
    Pause::from_hours(hours).filter(|pause| pause_value(*pause) == value)
}

/// Une pause en toutes lettres, dans la plus grande unité qui tombe juste ; suit « Mettre en pause pendant ».
pub(crate) fn spoken_pause(tr: &Tr<'_>, pause: Pause) -> String {
    let hours = pause.hours();
    match (hours % 168, hours % 24) {
        (0, _) => tr.with("pause-weeks", hours / 168),
        (_, 0) => tr.with("pause-days", hours / 24),
        _ => tr.with("pause-hours", hours),
    }
}

/// Action de statut : un mot fermé, jamais une valeur libre. « Pas un spam » n'existe que pour l'admin (le 403 est
/// rendu avant).
fn status_command(cap: CanAssign, admin: Option<CanReception>, action: &str, now: Timestamp) -> Option<Command> {
    Some(match (action, admin) {
        ("resolve", _) => Command::Resolve { cap },
        ("reopen", _) => Command::Reopen { cap },
        ("unsnooze", _) => Command::Unsnooze { cap },
        ("spam", _) => Command::MarkSpam { cap },
        ("not-spam", Some(cap)) => Command::NotSpam { cap },
        (other, _) => Command::Snooze { cap, until: now.checked_add(parse_pause(other)?.duration()).ok()? },
    })
}

fn status(state: &AppState, headers: &HeaderMap, code: StatusCode, id: &str) -> Response {
    no_store((code, state.i18n.negotiate(headers).msg(id)).into_response())
}

pub(crate) async fn assign(
    state: State<AppState>,
    signed: Signed,
    headers: HeaderMap,
    number: Path<String>,
    form: Bytes,
) -> Response {
    run(Kind::Assign, state, signed, headers, number, form).await
}

pub(crate) async fn set_status(
    state: State<AppState>,
    signed: Signed,
    headers: HeaderMap,
    number: Path<String>,
    form: Bytes,
) -> Response {
    run(Kind::Status, state, signed, headers, number, form).await
}

pub(crate) async fn set_priority(
    state: State<AppState>,
    signed: Signed,
    headers: HeaderMap,
    number: Path<String>,
    form: Bytes,
) -> Response {
    run(Kind::Priority, state, signed, headers, number, form).await
}

pub(crate) async fn set_language(
    state: State<AppState>,
    signed: Signed,
    headers: HeaderMap,
    number: Path<String>,
    form: Bytes,
) -> Response {
    run(Kind::Language, state, signed, headers, number, form).await
}

pub(crate) async fn set_product(
    state: State<AppState>,
    signed: Signed,
    headers: HeaderMap,
    number: Path<String>,
    form: Bytes,
) -> Response {
    run(Kind::Choice(CatalogueField::Product), state, signed, headers, number, form).await
}

pub(crate) async fn set_theme(
    state: State<AppState>,
    signed: Signed,
    headers: HeaderMap,
    number: Path<String>,
    form: Bytes,
) -> Response {
    run(Kind::Choice(CatalogueField::Theme), state, signed, headers, number, form).await
}

pub(crate) async fn tag(
    state: State<AppState>,
    signed: Signed,
    headers: HeaderMap,
    number: Path<String>,
    form: Bytes,
) -> Response {
    run(Kind::Tag, state, signed, headers, number, form).await
}

pub(crate) async fn untag(
    state: State<AppState>,
    signed: Signed,
    headers: HeaderMap,
    number: Path<String>,
    form: Bytes,
) -> Response {
    run(Kind::Untag, state, signed, headers, number, form).await
}

/// Ligne d'audit de « pas un spam » (sans détail) ou de la langue corrigée (son code) : l'agent et la conversation.
/// Aucune donnée personnelle.
fn triage_audit(
    agent: AgentId,
    conversation: domain::ConversationId,
    language: Option<&'static str>,
) -> Result<AuditEntry, RepoError> {
    let code = |text| AuditCode::from_static(text).map_err(|_| RepoError::Corrupt);
    let mut details = AuditDetails::default();
    if let Some(language) = language {
        details.insert(code("language")?, AuditValue::Code(code(language)?)).map_err(|_| RepoError::Corrupt)?;
    }
    Ok(AuditEntry {
        actor: AuditActor::Agent(agent),
        action: code(if language.is_some() { "conversation.language_set" } else { "conversation.not_spam" })?,
        target: Some(AuditTarget::new("conversation", conversation.as_uuid()).map_err(|_| RepoError::Corrupt)?),
        ip_hash: None,
        details,
    })
}

/// « Personne n'a répondu » : le bouton renvoie le même geste avec `confirm=1`.
#[derive(Template)]
#[template(path = "resolve_confirm.html")]
struct ResolveConfirm<'a> {
    tr: i18n::Tr<'a>,
    number: String,
    version: u64,
    next: Option<String>,
}

enum Outcome {
    Done(Version),
    Unanswered,
    NotFound,
    Refused(&'static str),
}

async fn run(
    kind: Kind,
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    Path(number): Path<String>,
    form: Bytes,
) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let Ok(number) = ConversationNumber::parse(&number, prefix) else { return StatusCode::NOT_FOUND.into_response() };
    let Ok(cap) = can_assign(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let Some(Fields { version: expected, value, next, confirmed }) = fields(&form) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    // Bandeau (P1-T22f) : après résoudre, mettre en pause, spam, ou passer à un collègue (se l'assigner, c'est continuer).
    let gesture = match kind {
        Kind::Status => Gesture::of_status(&value),
        Kind::Assign if value == UNASSIGN => Some(Gesture::Freed),
        Kind::Assign => (value != principal.agent().to_string()).then_some(Gesture::Passed),
        _ => None,
    };
    if confirmed && gesture != Some(Gesture::Resolved) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    // La demande suivante n'accompagne qu'un de ces gestes, et son numéro est bien formé.
    let next = match next.map(|text| ConversationNumber::parse(&text, prefix)) {
        None => None,
        Some(Ok(next)) if gesture.is_some() => Some(next.to_text(prefix)),
        Some(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    let admin = can_reception(&principal).ok();
    if matches!(kind, Kind::Status) && value == "not-spam" && admin.is_none() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let now = state.clock.now();
    let command = match kind {
        Kind::Assign if value == UNASSIGN => Some(Command::Unassign { cap }),
        Kind::Assign => AgentId::parse(&value).ok().map(|agent| Command::Assign { cap, agent }),
        Kind::Status => status_command(cap, admin, &value, now),
        Kind::Priority => Priority::parse(&value).map(|priority| Command::SetPriority { cap, priority }),
        Kind::Language => known_language(&value)
            .and_then(|(code, _)| Locale::parse(code).ok())
            .map(|language| Command::SetLanguage { cap, language }),
        Kind::Choice(field) if value == UNSPECIFIED => Some(Command::Classify { cap, field, item: None }),
        Kind::Choice(field) => {
            CatalogueItemId::parse(&value).ok().map(|item| Command::Classify { cap, field, item: Some(item) })
        }
        Kind::Tag => TagId::parse(&value).ok().map(|tag| Command::Tag { cap, tag }),
        Kind::Untag => TagId::parse(&value).ok().map(|tag| Command::Untag { cap, tag }),
    };
    let Some(command) = command else { return StatusCode::BAD_REQUEST.into_response() };
    let done = async {
        let Some(id) = find(&state.pool, number).await? else {
            return Ok(Outcome::NotFound);
        };
        let repo = PgRepo::new(state.pool.clone());
        let Some(conversation) = repo.load(id).await? else { return Ok(Outcome::NotFound) };
        if conversation.version() != expected {
            return Ok(Outcome::Refused("triage-stale"));
        }
        let audit = matches!(command, Command::NotSpam { .. } | Command::SetLanguage { .. });
        let language = known_language(&value).map(|(code, _)| code).filter(|_| matches!(kind, Kind::Language));
        let decided = match decide(&Conversation::Opened(Box::new(conversation)), command, now) {
            Ok(decided) => decided,
            Err(DomainError::NoChange) => return Ok(Outcome::Refused("triage-no-change")),
            Err(DomainError::InvalidTransition) => return Ok(Outcome::Refused("triage-invalid")),
            Err(DomainError::TooManyTags) => return Ok(Outcome::Refused("triage-too-many-tags")),
            Err(error) => return Err(RepoError::Domain(error)),
        };
        if gesture == Some(Gesture::Resolved) && !confirmed && !store::reply::answered(&state.pool, id).await? {
            return Ok(Outcome::Unanswered);
        }
        let entry = audit.then(|| triage_audit(principal.agent(), id, language)).transpose()?;
        let committed = repo.commit(Change { decided: &decided, now, outbox: &[], audit: entry.as_ref() }).await?;
        Ok::<_, RepoError>(Outcome::Done(committed.version))
    };
    match done.await {
        // La même page est relue sans rechargement (P1-T20c), avec le bandeau après un geste qui clôt ou transmet.
        Ok(Outcome::Done(version)) => {
            let number = number.to_text(prefix);
            let to = match gesture {
                Some(gesture) => {
                    let to = AgentId::parse(&value).ok().filter(|_| gesture == Gesture::Passed);
                    conversation_done(&headers, &number, gesture, to, next.as_deref())
                }
                None => conversation_refresh(&headers, &number),
            };
            match to {
                Some(to) => no_store(([("HX-Location", to)], [around(expected, version)]).into_response()),
                None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            }
        }
        Ok(Outcome::Unanswered) => {
            let tr = state.i18n.negotiate(&headers);
            let version = expected.get();
            let view = ResolveConfirm { tr, number: number.to_text(prefix), version, next };
            no_store((StatusCode::CONFLICT, render(&view)).into_response())
        }
        Ok(Outcome::NotFound) => StatusCode::NOT_FOUND.into_response(),
        Ok(Outcome::Refused(id)) => status(&state, &headers, StatusCode::CONFLICT, id),
        Err(RepoError::StaleVersion) => status(&state, &headers, StatusCode::CONFLICT, "triage-stale"),
        // Vérifié dans la transaction d'écriture (`store::conversation::write_change`) : désactivé, `viewer` ou inconnu.
        Err(RepoError::AssigneeUnavailable) => status(&state, &headers, StatusCode::CONFLICT, "triage-unknown-agent"),
        // Entrée retirée du catalogue, inconnue ou d'une autre sorte : de même.
        Err(RepoError::CatalogueItemUnavailable) => {
            status(&state, &headers, StatusCode::CONFLICT, "triage-choice-unavailable")
        }
        // Tag archivé ou inconnu : vérifié dans la même transaction d'écriture, rien n'est écrit.
        Err(RepoError::TagUnavailable) => status(&state, &headers, StatusCode::CONFLICT, "triage-tag-unavailable"),
        Err(error) => {
            tracing::error!(%error, "tri refusé par la base");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
