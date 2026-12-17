//! Brouillon de réponse enregistré depuis le champ (P1-T12f2, F-COLLAB-5) : le script du champ l'envoie toutes les 5 s
//! quand le texte a changé ; la page le rend à son auteur seul. Le jeton CSRF est vérifié par la couche commune.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::ConversationNumber;
use domain::authz::can_reply;
use domain::reply::{ReplyBody, ReplyBodyError};
use store::conversation::RepoError;
use store::drafts;
use store::reply::find;

use crate::reply::{fields, version};
use crate::session::signed_in;
use crate::{AppState, no_store};

/// `204` quand le brouillon est enregistré, effacé (texte vide) ou ignoré parce qu'un plus récent est déjà là ou que la
/// réponse est partie : le script n'a rien à faire dans ces cas. `422` pour un texte trop long, qui n'est pas gardé.
pub(crate) async fn save(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(number): Path<String>,
    form: Bytes,
) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let Ok(number) = ConversationNumber::parse(&number, prefix) else { return StatusCode::NOT_FOUND.into_response() };
    let principal = match signed_in(&state, &headers).await {
        Ok(Some((_, principal))) => principal,
        Ok(None) => return StatusCode::UNAUTHORIZED.into_response(),
        Err(error) => {
            tracing::error!(%error, "brouillon : session illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let Ok(cap) = can_reply(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let Some((base, body, false)) = fields(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    let Some(base) = version(&base) else { return StatusCode::BAD_REQUEST.into_response() };
    let body = match ReplyBody::parse(&body) {
        Ok(body) => Some(body),
        Err(ReplyBodyError::Empty) => None,
        Err(ReplyBodyError::TooLong) => return StatusCode::UNPROCESSABLE_ENTITY.into_response(),
    };
    let now = state.clock.now();
    let saved = async {
        let id = find(&state.pool, number).await?.ok_or(RepoError::NotFound)?;
        match body {
            Some(body) => drafts::save(&state.pool, &cap, id, &body, base, now).await.map(drop),
            None => drafts::clear(&state.pool, &cap, id).await,
        }
    };
    match saved.await {
        Ok(()) => no_store(StatusCode::NO_CONTENT.into_response()),
        Err(RepoError::NotFound) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::error!(%error, "brouillon non enregistré");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
