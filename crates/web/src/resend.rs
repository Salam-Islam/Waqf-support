//! Renvoi humain d'une réponse au résultat d'envoi inconnu (P1-T9c2, EMAIL §4.4) : l'agent a vérifié le dossier
//! « Envoyés » et décide de renvoyer. Même `Message-ID`, action auditée, réservée à ce seul cas ; un `viewer` reçoit 403.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::header::{ACCEPT_LANGUAGE, LOCATION};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{can_reply, read_scope};
use domain::{ConversationNumber, MessageId, limits};
use store::conversation::RepoError;
use store::reply::{find, resend_unknown};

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
            tracing::error!(%error, "renvoi : session illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let Ok(cap) = can_reply(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let Some(message) = field(&form).and_then(|text| MessageId::parse(&text).ok()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let resent = async {
        let Some(conversation) = find(&state.pool, number, read_scope(&principal)).await? else {
            return Err(RepoError::NotFound);
        };
        resend_unknown(&state.pool, &cap, &conversation, &message, state.clock.now()).await
    };
    match resent.await {
        Ok(()) => match HeaderValue::from_str(&format!("/c/{}", number.to_text(prefix))) {
            Ok(to) => no_store([("HX-Redirect", to)].into_response()),
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        },
        Err(RepoError::NotFound) => StatusCode::NOT_FOUND.into_response(),
        Err(RepoError::NotResendable) => status(&state, &headers, StatusCode::CONFLICT, "resend-refused"),
        Err(RepoError::NoRecipient) => status(&state, &headers, StatusCode::UNPROCESSABLE_ENTITY, "reply-no-recipient"),
        Err(error) => {
            tracing::error!(%error, "renvoi non mis en file");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
