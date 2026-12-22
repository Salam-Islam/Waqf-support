//! Brouillon de réponse enregistré depuis le champ (P1-T12f2, F-COLLAB-5) : le script du champ l'envoie toutes les 5 s
//! quand le texte a changé ; la page le rend à son auteur seul. Le champ `seen` dit quel brouillon l'onglet connaît : un
//! vieil onglet n'écrase pas un texte écrit ailleurs depuis. Le jeton CSRF est vérifié par la couche commune.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderName, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::can_reply;
use domain::reply::{ReplyBody, ReplyBodyError};
use domain::{ConversationNumber, Timestamp, Version};
use store::conversation::RepoError;
use store::drafts::{self, Saved};
use store::reply::find;

use crate::reply::version;
use crate::session::signed_in;
use crate::{AppState, no_store};

/// Instant (µs) du brouillon enregistré, que l'onglet renvoie dans `seen` ; absent quand il n'y a plus de brouillon.
const DRAFT_AT: HeaderName = HeaderName::from_static("x-waqf-draft-at");

/// `version`, `body` et `seen` (vide ou absent : aucun brouillon connu), chacun une fois ; tout autre champ est refusé.
fn fields(form: &[u8]) -> Option<(Version, String, Option<Timestamp>)> {
    let (mut base, mut body, mut seen) = (None, None, None);
    for (key, value) in url::form_urlencoded::parse(form).take(4) {
        let slot = match key.as_ref() {
            "version" => &mut base,
            "body" => &mut body,
            "seen" => &mut seen,
            _ => return None,
        };
        if slot.replace(value.into_owned()).is_some() {
            return None;
        }
    }
    let seen = match seen.filter(|text| !text.is_empty()) {
        Some(text) if text.bytes().all(|b| b.is_ascii_digit()) => {
            Some(Timestamp::from_unix_micros(text.parse().ok()?).ok()?)
        }
        Some(_) => return None,
        None => None,
    };
    Some((version(&base?)?, body?, seen))
}

/// `204` quand le brouillon est enregistré, effacé (texte vide) ou ignoré parce que la réponse est partie : le script n'a
/// rien à faire. `409` avec le texte du brouillon écrit ailleurs depuis, que cet onglet ne connaît pas : rien n'est
/// changé, l'agent choisit. `422` pour un texte trop long, qui n'est pas gardé.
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
    let Some((base, body, seen)) = fields(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    let body = match ReplyBody::parse(&body) {
        Ok(body) => Some(body),
        Err(ReplyBodyError::Empty) => None,
        Err(ReplyBodyError::TooLong) => return StatusCode::UNPROCESSABLE_ENTITY.into_response(),
    };
    let now = state.clock.now();
    let saved = async {
        let id = find(&state.pool, number).await?.ok_or(RepoError::NotFound)?;
        match body {
            Some(body) => Ok((drafts::save(&state.pool, &cap, id, &body, base, seen, now).await?, Some(now))),
            None => Ok((drafts::clear(&state.pool, &cap, id, seen).await?, None)),
        }
    };
    match saved.await {
        Ok((Saved::Written, Some(at))) => {
            no_store((StatusCode::NO_CONTENT, [(DRAFT_AT, at.as_unix_micros().to_string())]).into_response())
        }
        Ok((Saved::Written | Saved::Superseded, _)) => no_store(StatusCode::NO_CONTENT.into_response()),
        Ok((Saved::Newer(newer), _)) => {
            let at = newer.updated_at.as_unix_micros().to_string();
            no_store((StatusCode::CONFLICT, [(DRAFT_AT, at)], newer.body).into_response())
        }
        Err(RepoError::NotFound) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::error!(%error, "brouillon non enregistré");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
