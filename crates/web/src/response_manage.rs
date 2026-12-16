//! Gestes de gestion d'une réponse (P1-T12c3, BOT §5), depuis sa page : archiver ou restaurer, marquer vérifiée (qui
//! peut la modifier), transférer le responsable, changer la portée et la marque « procédure officielle » (rédacteur).
//! Le stockage contrôle chaque droit sous le verrou de la réponse ; un refus remontre la page avec son message.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::response::ResponseScope;
use domain::{AgentId, ResponseId};
use store::responses::{self, Editor, ResponseState, ResponsesError};

use crate::admin_tags::field;
use crate::response_edit::{Shown, show};
use crate::responses_page::{internal, rights};
use crate::{AppState, no_store};

enum Action {
    State(ResponseState),
    Verify,
    Owner(AgentId),
    Scope(ResponseScope, bool),
}

fn action(form: &[u8]) -> Option<Action> {
    match field(form, "action").as_str() {
        "archive" => Some(Action::State(ResponseState::Archived)),
        "restore" => Some(Action::State(ResponseState::Active)),
        "verify" => Some(Action::Verify),
        "owner" => AgentId::parse(&field(form, "owner")).ok().map(Action::Owner),
        "scope" => {
            let official = field(form, "official") == "on";
            ResponseScope::parse(&field(form, "scope")).ok().map(|scope| Action::Scope(scope, official))
        }
        _ => None,
    }
}

pub(crate) async fn manage(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: Bytes,
) -> Response {
    let (reply, kb) = match rights(&state, &headers).await {
        Ok(rights) => rights,
        Err(res) => return *res,
    };
    let (Ok(id), Some(action)) = (ResponseId::parse(&id), action(&form)) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let kb_only = matches!(action, Action::Owner(_) | Action::Scope(..));
    let editor = kb.as_ref().map_or(Editor::Agent(&reply), Editor::Kb);
    let done = async {
        let mut conn = state.pool.acquire().await.map_err(ResponsesError::from)?;
        let now = state.clock.now();
        match (action, kb.as_ref()) {
            (Action::State(wanted), _) => responses::set_state(&mut conn, editor, id, wanted, now).await.map(|_| ()),
            (Action::Verify, _) => responses::mark_verified(&mut conn, editor, id, now).await,
            (Action::Owner(owner), Some(kb)) => responses::set_owner(&mut conn, kb, id, owner).await,
            (Action::Scope(scope, official), Some(kb)) => {
                responses::set_scope(&mut conn, kb, id, scope, official).await
            }
            (Action::Owner(_) | Action::Scope(..), None) => Err(ResponsesError::Denied),
        }
    };
    let refuse = |status, key| show(&state, &headers, id, status, Shown::Alert(key));
    match done.await {
        Ok(()) => no_store([("HX-Redirect", format!("/responses/{}", id.as_uuid().hyphenated()))].into_response()),
        Err(ResponsesError::Denied) if kb_only => refuse(StatusCode::FORBIDDEN, "responses-error-manage-denied").await,
        Err(ResponsesError::Denied) => refuse(StatusCode::FORBIDDEN, "responses-error-edit-denied").await,
        Err(ResponsesError::Archived) => refuse(StatusCode::CONFLICT, "responses-error-archived").await,
        Err(ResponsesError::Busy) => refuse(StatusCode::CONFLICT, "responses-error-busy").await,
        Err(ResponsesError::UnknownAgent) => refuse(StatusCode::UNPROCESSABLE_ENTITY, "responses-error-owner").await,
        Err(ResponsesError::UnknownResponse) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => internal(&error),
    }
}
