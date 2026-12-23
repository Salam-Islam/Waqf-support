//! Tri d'une conversation depuis sa page (P1-T11a) : statut, assignation, priorité, étiquettes (P1-T11b2) et langue (P1-T13c3). Un formulaire de deux champs,
//! `version` (celle de la page) et `value` ; il faut pouvoir traiter les conversations (`can_assign`), sinon 403. La
//! page périmée est refusée (409) sans rien écrire. Toute décision passe par `domain::decide`. « Pas un spam » est
//! réservé à l'admin (403 sinon) et inscrit au journal d'audit, comme la correction de la langue (un code de la liste).

use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget, AuditValue};
use domain::authz::{CanAssign, CanReception, can_assign, can_reception};
use domain::conversation::{DomainError, Priority};
use domain::decide::{Command, State as Conversation, decide};
use domain::{AgentId, ConversationNumber, Locale, TagId, Timestamp, Version, limits};
use store::conversation::{Change, PgRepo, RepoError};
use store::reply::find;

use crate::conversation_page::known_language;
use crate::inbox::{conversation_location, conversation_refresh};
use crate::session::Signed;
use crate::{AppState, no_store};

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Assign,
    Status,
    Priority,
    Language,
    Tag,
    Untag,
}

/// Choix « Non assignée » du formulaire d'assignation : la demande revient à l'équipe.
const UNASSIGN: &str = "none";

/// Champs `version` et `value`, chacun présent une seule fois, et `next` au plus une fois (P1-T20), rien d'autre.
fn fields(form: &[u8]) -> Option<(Version, String, Option<String>)> {
    let pairs: Vec<_> = url::form_urlencoded::parse(form).take(limits::FORM_MAX_FIELDS + 1).collect();
    let one = |name: &str| {
        let mut found = pairs.iter().filter(|(key, _)| key == name);
        match (found.next(), found.next()) {
            (Some((_, value)), None) => Some(value.to_string()),
            _ => None,
        }
    };
    let next = one("next");
    (pairs.len() == 2 + usize::from(next.is_some())).then_some(())?;
    let version = one("version")?;
    let digits = !version.is_empty() && version.len() <= 19 && version.bytes().all(|b| b.is_ascii_digit());
    Some((Version::new(version.parse().ok().filter(|_| digits)?).ok()?, one("value")?, next))
}

/// Délais de « Reporter » (P1-T20b) : (valeur du formulaire, secondes, libellé), dans l'ordre de
/// `limits::SNOOZE_CHOICES_SECS`. « snooze » seul est le délai par défaut (touche z).
pub(crate) const SNOOZE_CHOICES: [(&str, u64, &str); 5] = [
    ("snooze-1h", limits::SNOOZE_CHOICES_SECS[0], "snooze-1h"),
    ("snooze-4h", limits::SNOOZE_CHOICES_SECS[1], "snooze-4h"),
    ("snooze", limits::SNOOZE_CHOICES_SECS[2], "snooze-1d"),
    ("snooze-3d", limits::SNOOZE_CHOICES_SECS[3], "snooze-3d"),
    ("snooze-7d", limits::SNOOZE_CHOICES_SECS[4], "snooze-7d"),
];

/// Action de statut : un mot fermé, jamais une valeur libre. « Pas un spam » n'existe que pour l'admin (le 403 est
/// rendu avant).
fn status_command(cap: CanAssign, admin: Option<CanReception>, action: &str, now: Timestamp) -> Option<Command> {
    Some(match (action, admin) {
        ("resolve", _) => Command::Resolve { cap },
        ("reopen", _) => Command::Reopen { cap },
        ("unsnooze", _) => Command::Unsnooze { cap },
        ("spam", _) => Command::MarkSpam { cap },
        ("not-spam", Some(cap)) => Command::NotSpam { cap },
        // Tout autre mot n'est accepté que s'il est un délai de la liste.
        (other, _) => {
            let (_, secs, _) = SNOOZE_CHOICES.into_iter().find(|(value, ..)| *value == other)?;
            Command::Snooze { cap, until: now.checked_add(Duration::from_secs(secs)).ok()? }
        }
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

enum Outcome {
    Done,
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
    let Some((expected, value, next)) = fields(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    // Demande suivante : seulement après résoudre, reporter ou spam (la demande quitte d'ordinaire la vue ; « Mes
    // demandes » garde les reportées, on passe quand même à la suivante, comme Intercom), et un numéro bien formé.
    let closes = matches!(kind, Kind::Status) && (value == "resolve" || value == "spam" || value.starts_with("snooze"));
    let next = match next.map(|text| ConversationNumber::parse(&text, prefix)) {
        None => None,
        Some(Ok(next)) if closes => Some(next),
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
        let entry = audit.then(|| triage_audit(principal.agent(), id, language)).transpose()?;
        repo.commit(Change { decided: &decided, now, outbox: &[], audit: entry.as_ref() }).await?;
        Ok::<_, RepoError>(Outcome::Done)
    };
    match done.await {
        // Demande suivante : autre page, rechargée. Sinon la même page est relue sans rechargement (P1-T20c).
        Ok(Outcome::Done) => match next {
            Some(next) => match conversation_location(&headers, &next.to_text(prefix)) {
                Some(to) => no_store([("HX-Redirect", to)].into_response()),
                None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            },
            None => match conversation_refresh(&headers, &number.to_text(prefix)) {
                Some(to) => no_store([("HX-Location", to)].into_response()),
                None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            },
        },
        Ok(Outcome::NotFound) => StatusCode::NOT_FOUND.into_response(),
        Ok(Outcome::Refused(id)) => status(&state, &headers, StatusCode::CONFLICT, id),
        Err(RepoError::StaleVersion) => status(&state, &headers, StatusCode::CONFLICT, "triage-stale"),
        // Vérifié dans la transaction d'écriture (`store::conversation::write_change`) : désactivé, `viewer` ou inconnu.
        Err(RepoError::AssigneeUnavailable) => status(&state, &headers, StatusCode::CONFLICT, "triage-unknown-agent"),
        // Tag archivé ou inconnu : vérifié dans la même transaction d'écriture, rien n'est écrit.
        Err(RepoError::TagUnavailable) => status(&state, &headers, StatusCode::CONFLICT, "triage-tag-unavailable"),
        Err(error) => {
            tracing::error!(%error, "tri refusé par la base");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
