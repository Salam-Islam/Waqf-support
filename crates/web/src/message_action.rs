//! Actions d'un agent sur une réponse déjà mise en file, par un formulaire à un seul champ `message` ; un `viewer` reçoit 403.
//! - Renvoi (P1-T9c2, EMAIL §4.4) : l'agent a vérifié « Envoyés » après un résultat inconnu et renvoie. Même `Message-ID`,
//!   action auditée, réservée à ce seul cas.
//! - Annulation (P1-T9c3, F-MAIL-OUT-4) : pendant le délai de 10 s, avant qu'un travailleur ait réservé la ligne.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::header::{ACCEPT_LANGUAGE, LOCATION};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{can_reply, read_scope};
use domain::{ConversationNumber, MessageId, limits};
use store::conversation::RepoError;
use store::reply::{cancel_queued, find, resend_unknown};

use crate::inbox::conversation_location;
use crate::session::signed_in;
use crate::{AppState, no_store};

/// Un seul champ, `message`, présent une seule fois.
fn field(form: &[u8]) -> Option<String> {
    let pairs: Vec<_> = url::form_urlencoded::parse(form).take(limits::FORM_MAX_FIELDS + 1).collect();
    match pairs.as_slice() {
        [(key, value)] if key == "message" => Some(value.to_string()),
        _ => None,
    }
}

fn status(state: &AppState, headers: &HeaderMap, code: StatusCode, id: &str) -> Response {
    no_store((code, state.i18n.negotiate(headers.get(ACCEPT_LANGUAGE)).msg(id)).into_response())
}

#[derive(Clone, Copy)]
enum Action {
    Resend,
    Cancel,
}

pub(crate) async fn resend(state: State<AppState>, headers: HeaderMap, number: Path<String>, form: Bytes) -> Response {
    run(Action::Resend, state, headers, number, form).await
}

pub(crate) async fn cancel(state: State<AppState>, headers: HeaderMap, number: Path<String>, form: Bytes) -> Response {
    run(Action::Cancel, state, headers, number, form).await
}

async fn run(
    action: Action,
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
            tracing::error!(%error, "action sur une réponse : session illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let Ok(cap) = can_reply(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let Some(message) = field(&form).and_then(|text| MessageId::parse(&text).ok()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let resent = async {
        let Some(conversation) = find(&state.pool, number, read_scope(&principal), principal.agent()).await? else {
            return Err(RepoError::NotFound);
        };
        let now = state.clock.now();
        match action {
            Action::Resend => {
                resend_unknown(&state.pool, &cap, read_scope(&principal), &conversation, &message, now).await
            }
            Action::Cancel => cancel_queued(&state.pool, &cap, &conversation, &message, now).await,
        }
    };
    match resent.await {
        Ok(()) => match conversation_location(&headers, read_scope(&principal), &number.to_text(prefix)) {
            Some(to) => no_store([("HX-Redirect", to)].into_response()),
            None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        },
        Err(RepoError::NotFound) => StatusCode::NOT_FOUND.into_response(),
        Err(RepoError::NotResendable) => status(&state, &headers, StatusCode::CONFLICT, "resend-refused"),
        Err(RepoError::NotCancellable) => status(&state, &headers, StatusCode::CONFLICT, "cancel-refused"),
        Err(RepoError::NoRecipient) => status(&state, &headers, StatusCode::UNPROCESSABLE_ENTITY, "reply-no-recipient"),
        Err(error) => {
            tracing::error!(%error, "action sur une réponse refusée par la base");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
