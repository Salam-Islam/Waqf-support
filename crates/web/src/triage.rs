//! Tri d'une conversation depuis sa page (P1-T11a) : statut, assignation, priorité et étiquettes (P1-T11b2). Un formulaire de deux champs,
//! `version` (celle de la page) et `value` ; il faut pouvoir traiter les conversations (`can_assign`), sinon 403. La
//! page périmée est refusée (409) sans rien écrire. Toute décision passe par `domain::decide` : les règles des
//! demandes sensibles (pas de résolution sans les quatre yeux) restent celles du domaine.

use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::header::{ACCEPT_LANGUAGE, LOCATION};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget, AuditValue};
use domain::authz::{CanAdmin, CanAssign, can_admin, can_assign, may_read, read_scope};
use domain::conversation::{DomainError, Priority, Sensitivity};
use domain::decide::{Command, State as Conversation, decide};
use domain::{AgentId, ConversationNumber, TagId, Timestamp, Version, limits};
use store::conversation::{Change, PgRepo, RepoError};
use store::reply::find;

use crate::inbox::conversation_location;
use crate::session::signed_in;
use crate::{AppState, no_store};

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Assign,
    Status,
    Priority,
    Tag,
    Untag,
}

/// Champs `version` et `value`, chacun présent une seule fois, et rien d'autre.
fn fields(form: &[u8]) -> Option<(Version, String)> {
    let pairs: Vec<_> = url::form_urlencoded::parse(form).take(limits::FORM_MAX_FIELDS + 1).collect();
    let one = |name: &str| {
        let mut found = pairs.iter().filter(|(key, _)| key == name);
        match (found.next(), found.next()) {
            (Some((_, value)), None) => Some(value.to_string()),
            _ => None,
        }
    };
    (pairs.len() == 2).then_some(())?;
    let version = one("version")?;
    let digits = !version.is_empty() && version.len() <= 19 && version.bytes().all(|b| b.is_ascii_digit());
    Some((Version::new(version.parse().ok().filter(|_| digits)?).ok()?, one("value")?))
}

/// Action de statut : un mot fermé, jamais une valeur libre. Un admin classe en spam par la commande d'admin, seule
/// voie vers le spam d'une demande sensible ; « pas un spam » n'existe que pour lui (le 403 est rendu avant).
fn status_command(cap: CanAssign, admin: Option<CanAdmin>, action: &str, now: Timestamp) -> Option<Command> {
    Some(match (action, admin) {
        ("resolve", _) => Command::Resolve { cap },
        ("reopen", _) => Command::Reopen { cap },
        ("unsnooze", _) => Command::Unsnooze { cap },
        ("spam", Some(cap)) => Command::MarkSpamByAdmin { cap },
        ("spam", None) => Command::MarkSpam { cap },
        ("not-spam", Some(cap)) => Command::NotSpam { cap },
        ("snooze", _) => {
            Command::Snooze { cap, until: now.checked_add(Duration::from_secs(limits::SNOOZE_PRESET_SECS)).ok()? }
        }
        _ => return None,
    })
}

fn status(state: &AppState, headers: &HeaderMap, code: StatusCode, id: &str) -> Response {
    no_store((code, state.i18n.negotiate(headers.get(ACCEPT_LANGUAGE)).msg(id)).into_response())
}

pub(crate) async fn assign(state: State<AppState>, headers: HeaderMap, number: Path<String>, form: Bytes) -> Response {
    run(Kind::Assign, state, headers, number, form).await
}

pub(crate) async fn set_status(
    state: State<AppState>,
    headers: HeaderMap,
    number: Path<String>,
    form: Bytes,
) -> Response {
    run(Kind::Status, state, headers, number, form).await
}

pub(crate) async fn set_priority(
    state: State<AppState>,
    headers: HeaderMap,
    number: Path<String>,
    form: Bytes,
) -> Response {
    run(Kind::Priority, state, headers, number, form).await
}

pub(crate) async fn tag(state: State<AppState>, headers: HeaderMap, number: Path<String>, form: Bytes) -> Response {
    run(Kind::Tag, state, headers, number, form).await
}

pub(crate) async fn untag(state: State<AppState>, headers: HeaderMap, number: Path<String>, form: Bytes) -> Response {
    run(Kind::Untag, state, headers, number, form).await
}

/// Code d'audit d'une action d'admin : « pas un spam » toujours, spam et réassignation seulement sur une demande sensible.
fn audit_code(command: &Command, sensitivity: Sensitivity) -> Option<&'static str> {
    let sensitive = sensitivity == Sensitivity::Sensitive;
    match command {
        Command::NotSpam { .. } => Some("conversation.not_spam"),
        Command::MarkSpamByAdmin { .. } if sensitive => Some("conversation.spam_sensitive"),
        Command::AssignByAdmin { .. } if sensitive => Some("conversation.assign_sensitive"),
        _ => None,
    }
}

/// Ligne d'audit : l'admin, la conversation et, pour une réassignation, l'identifiant du nouvel assigné. Aucune donnée personnelle.
fn audit_entry(
    admin: AgentId,
    conversation: domain::ConversationId,
    code: &'static str,
    assignee: Option<AgentId>,
) -> Result<AuditEntry, RepoError> {
    let mut details = AuditDetails::default();
    if let Some(agent) = assignee {
        let key = AuditCode::from_static("assignee").map_err(|_| RepoError::Corrupt)?;
        details.insert(key, AuditValue::Id(agent.as_uuid())).map_err(|_| RepoError::Corrupt)?;
    }
    Ok(AuditEntry {
        actor: AuditActor::Agent(admin),
        action: AuditCode::from_static(code).map_err(|_| RepoError::Corrupt)?,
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
    headers: HeaderMap,
    Path(number): Path<String>,
    form: Bytes,
) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let Ok(number) = ConversationNumber::parse(&number, prefix) else { return StatusCode::NOT_FOUND.into_response() };
    let principal = match signed_in(&state, &headers).await {
        Ok(Some((_, principal))) => principal,
        Ok(None) => return (StatusCode::SEE_OTHER, [(LOCATION, HeaderValue::from_static("/login"))]).into_response(),
        Err(error) => {
            tracing::error!(%error, "tri : session illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let Ok(cap) = can_assign(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let Some((expected, value)) = fields(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    let admin = can_admin(&principal).ok();
    if matches!(kind, Kind::Status) && value == "not-spam" && admin.is_none() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let now = state.clock.now();
    let command = match kind {
        Kind::Assign => AgentId::parse(&value).ok().map(|agent| match admin {
            Some(cap) => Command::AssignByAdmin { cap, agent },
            None => Command::Assign { cap, agent },
        }),
        Kind::Status => status_command(cap, admin, &value, now),
        Kind::Priority => Priority::parse(&value).map(|priority| Command::SetPriority { cap, priority }),
        Kind::Tag => TagId::parse(&value).ok().map(|tag| Command::Tag { cap, tag }),
        Kind::Untag => TagId::parse(&value).ok().map(|tag| Command::Untag { cap, tag }),
    };
    let Some(command) = command else { return StatusCode::BAD_REQUEST.into_response() };
    let done = async {
        let Some(id) = find(&state.pool, number, read_scope(&principal), principal.agent()).await? else {
            return Ok(Outcome::NotFound);
        };
        let repo = PgRepo::new(state.pool.clone());
        let Some(conversation) = repo.load(id).await? else { return Ok(Outcome::NotFound) };
        // Portée revérifiée sur la conversation chargée : le contrôle de version de `commit` (sous `FOR UPDATE`)
        // garantit que l'état décidé est l'état vérifié.
        let (scope, agent) = (read_scope(&principal), principal.agent());
        if !may_read(scope, agent, conversation.sensitivity(), conversation.assignee()) {
            return Ok(Outcome::NotFound);
        }
        if conversation.version() != expected {
            return Ok(Outcome::Refused("triage-stale"));
        }
        let audit_code = audit_code(&command, conversation.sensitivity());
        let assignee = match &command {
            Command::AssignByAdmin { agent, .. } => Some(*agent),
            _ => None,
        };
        let decided = match decide(&Conversation::Opened(Box::new(conversation)), command, now) {
            Ok(decided) => decided,
            Err(DomainError::NoChange) => return Ok(Outcome::Refused("triage-no-change")),
            Err(DomainError::SensitiveRequiresFourEyes) => return Ok(Outcome::Refused("triage-sensitive")),
            Err(DomainError::SensitiveRequiresAdmin) => {
                // Tentative refusée sur une demande sensible : inscrite (qui, quelle demande), sans rien changer d'autre.
                // Au plus une ligne par agent, demande et fenêtre, comme une lecture (le journal ne se gonfle pas).
                let key = crate::sensitive_audit_key("denied", agent, &id.to_string());
                if !state.sensitive_views.already_counted(&key, now) {
                    let entry = audit_entry(agent, id, "conversation.sensitive_denied", None)?;
                    store::audit::append(&mut *state.pool.acquire().await?, &entry).await?;
                    state.sensitive_views.hit(key, now);
                }
                return Ok(Outcome::Refused("triage-sensitive-admin"));
            }
            Err(DomainError::InvalidTransition) => return Ok(Outcome::Refused("triage-invalid")),
            Err(DomainError::TooManyTags) => return Ok(Outcome::Refused("triage-too-many-tags")),
            Err(error) => return Err(RepoError::Domain(error)),
        };
        let entry = audit_code.map(|code| audit_entry(agent, id, code, assignee)).transpose()?;
        repo.commit(Change { decided: &decided, now, outbox: &[], audit: entry.as_ref() }).await?;
        Ok::<_, RepoError>(Outcome::Done)
    };
    match done.await {
        Ok(Outcome::Done) => match conversation_location(&headers, read_scope(&principal), &number.to_text(prefix)) {
            Some(to) => no_store([("HX-Redirect", to)].into_response()),
            None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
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
