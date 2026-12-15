//! Réponse publique saisie sur la page d'une conversation (P1-T9a2) : texte brut, mis en file d'envoi (outbox) ; un
//! `viewer` reçoit 403. Le formulaire porte la version lue : si la conversation a changé depuis, 409, et le brouillon
//! reste dans la zone de texte (seul le message d'état est remplacé). Ce message offre de recharger la page en gardant
//! la réponse saisie (P1-T11d, `waqf-compose.js`). Rien du contenu n'est journalisé.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::header::{ACCEPT_LANGUAGE, LOCATION};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::can_reply;
use domain::conversation::DomainError;
use domain::decide::{Command, State as Conversation, decide};
use domain::reply::{ReplyBody, ReplyBodyError};
use domain::{ConversationNumber, Version, limits};
use store::conversation::{PgRepo, RepoError};
use store::reply::{QueuedReply, find, new_message_id, queue_public_reply};

use crate::inbox::conversation_location;
use crate::session::signed_in;
use crate::{AppState, i18n, no_store, render};

/// Champs `version` et `body`, chacun présent une seule fois, et rien d'autre.
pub(crate) fn fields(form: &[u8]) -> Option<(String, String)> {
    let pairs: Vec<_> = url::form_urlencoded::parse(form).take(limits::FORM_MAX_FIELDS + 1).collect();
    let one = |name: &str| {
        let mut found = pairs.iter().filter(|(key, _)| key == name);
        match (found.next(), found.next()) {
            (Some((_, value)), None) => Some(value.to_string()),
            _ => None,
        }
    };
    (pairs.len() == 2).then_some(())?;
    Some((one("version")?, one("body")?))
}

/// Version renvoyée par le formulaire : chiffres seulement (ni signe ni espace).
fn version(text: &str) -> Option<Version> {
    let digits = !text.is_empty() && text.len() <= 19 && text.bytes().all(|b| b.is_ascii_digit());
    Version::new(text.parse().ok().filter(|_| digits)?).ok()
}

/// Message d'état traduit, affiché dans `#reply-status`.
fn status(state: &AppState, headers: &HeaderMap, code: StatusCode, id: &str) -> Response {
    no_store((code, state.i18n.negotiate(headers.get(ACCEPT_LANGUAGE)).msg(id)).into_response())
}

/// Collision à l'envoi : la demande a changé depuis l'ouverture de la page.
#[derive(Template)]
#[template(path = "reply_stale.html")]
struct Stale<'a> {
    tr: i18n::Tr<'a>,
}

fn stale(state: &AppState, headers: &HeaderMap) -> Response {
    let mut res = render(&Stale { tr: state.i18n.negotiate(headers.get(ACCEPT_LANGUAGE)) });
    if res.status() == StatusCode::OK {
        *res.status_mut() = StatusCode::CONFLICT;
    }
    no_store(res)
}

enum Outcome {
    Stale,
    Queued,
    NotFound,
    Refused(StatusCode, &'static str),
}

pub(crate) async fn post(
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
            tracing::error!(%error, "réponse : session illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let Ok(cap) = can_reply(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let Some((expected, body)) = fields(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    let Some(expected) = version(&expected) else { return StatusCode::BAD_REQUEST.into_response() };
    let body = match ReplyBody::parse(&body) {
        Ok(body) => body,
        Err(ReplyBodyError::Empty) => return status(&state, &headers, StatusCode::UNPROCESSABLE_ENTITY, "reply-empty"),
        Err(ReplyBodyError::TooLong) => {
            return status(&state, &headers, StatusCode::UNPROCESSABLE_ENTITY, "reply-too-long");
        }
    };
    let now = state.clock.now();
    let queued = async {
        let Some(id) = find(&state.pool, number).await? else {
            return Ok(Outcome::NotFound);
        };
        let Some(conversation) = PgRepo::new(state.pool.clone()).load(id).await? else { return Ok(Outcome::NotFound) };
        // La réponse est décidée sur cette version ; `queue_public_reply` refuse une version périmée sous le verrou.
        let message = new_message_id(&state.pool).await?;
        let command = Command::SendPublicReply { cap, expected, message };
        let decided = match decide(&Conversation::Opened(Box::new(conversation)), command, now) {
            Ok(decided) => decided,
            Err(DomainError::StaleVersion) => return Ok(Outcome::Stale),
            Err(DomainError::ReplyNotAllowed) => return Ok(Outcome::Refused(StatusCode::CONFLICT, "reply-closed")),
            Err(error) => return Err(RepoError::Domain(error)),
        };
        queue_public_reply(&state.pool, QueuedReply { decided: &decided, body: &body, now }).await?;
        Ok::<_, RepoError>(Outcome::Queued)
    };
    let refused = |code, id| status(&state, &headers, code, id);
    match queued.await {
        Ok(Outcome::Queued) => match conversation_location(&headers, &number.to_text(prefix)) {
            Some(to) => no_store([("HX-Redirect", to)].into_response()),
            None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        },
        Ok(Outcome::NotFound) => StatusCode::NOT_FOUND.into_response(),
        Ok(Outcome::Refused(code, id)) => refused(code, id),
        Ok(Outcome::Stale) | Err(RepoError::StaleVersion) => stale(&state, &headers),
        Err(RepoError::NoMailbox) => refused(StatusCode::UNPROCESSABLE_ENTITY, "reply-no-mailbox"),
        Err(RepoError::NoRecipient) => refused(StatusCode::UNPROCESSABLE_ENTITY, "reply-no-recipient"),
        Err(error) => {
            tracing::error!(%error, "réponse non mise en file");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
