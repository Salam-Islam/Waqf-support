//! Gestes de gestion d'une réponse (P1-T12c3, BOT §5), depuis sa page : archiver ou restaurer, marquer vérifiée (qui
//! peut la modifier), joindre ou retirer une capture, transférer le responsable, changer la portée et les marques « procédure officielle » et
//! « après action » (rédacteur).
//! Le stockage contrôle chaque droit sous le verrou de la réponse ; un refus remontre la page avec son message.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::response::ResponseScope;
use domain::response_actions::MacroActions;
use domain::{AgentId, ArticleImageId, ResponseId, limits};
use store::response_images::{self, ImagesError};
use store::responses::{self, ResponseState, ResponsesError};

use crate::AppState;
use crate::admin_tags::field;
use crate::response_edit::{self, Shown};
use crate::response_list::{in_service, reopened};
use crate::responses_page::{Rights, internal};

enum Action {
    State(ResponseState),
    Verify,
    Owner(AgentId),
    Scope(ResponseScope, bool, Option<bool>),
    /// Actions de la macro (P1-T12e) ; `None` : une valeur hors de la liste fermée.
    Actions(Option<MacroActions>),
    /// Attacher une capture prête (P1-T21f6), avec le nom de son fichier ; en retirer une.
    Attach(ArticleImageId, String),
    Detach(ArticleImageId),
}

/// Actions d'une macro lues dans le formulaire : étiquettes cochées, assignation et statut (vide = aucune action).
fn macro_actions(form: &[u8]) -> Option<MacroActions> {
    let tags: Vec<String> = url::form_urlencoded::parse(form)
        .take(limits::FORM_MAX_FIELDS)
        .filter(|(key, _)| key == "tag")
        .map(|(_, value)| value.into_owned())
        .collect();
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    let (assign, status) = (field(form, "assign"), field(form, "status"));
    let some = |value: &str| if value.is_empty() { None } else { Some(value.to_owned()) };
    MacroActions::parse(&tags, some(&assign).as_deref(), some(&status).as_deref()).ok()
}

fn action(form: &[u8]) -> Option<Action> {
    match field(form, "action").as_str() {
        "archive" => Some(Action::State(ResponseState::Archived)),
        "restore" => Some(Action::State(ResponseState::Active)),
        "verify" => Some(Action::Verify),
        "owner" => AgentId::parse(&field(form, "owner")).ok().map(Action::Owner),
        "actions" => Some(Action::Actions(macro_actions(form))),
        "image" => ArticleImageId::parse(&field(form, "image")).ok().map(|id| Action::Attach(id, field(form, "name"))),
        "image-remove" => ArticleImageId::parse(&field(form, "image")).ok().map(Action::Detach),
        "scope" => {
            let official = field(form, "official") == "on";
            // Changée seulement si la case a bougé : une page ouverte avant la marque d'un collègue ne la retire pas.
            let after = field(form, "after_action") == "on";
            let after = Some(after).filter(|after| *after != (field(form, "after_action_seen") == "on"));
            ResponseScope::parse(&field(form, "scope")).ok().map(|scope| Action::Scope(scope, official, after))
        }
        _ => None,
    }
}

pub(crate) async fn manage(
    State(state): State<AppState>,
    rights: Rights,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: Bytes,
) -> Response {
    let (Ok(id), Some(action)) = (ResponseId::parse(&id), action(&form)) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let editor = rights.editor();
    let kb_only = matches!(action, Action::Owner(_) | Action::Scope(..));
    let is_actions = matches!(action, Action::Actions(_));
    let setting = kb_only || is_actions;
    let restores = matches!(action, Action::State(ResponseState::Active));
    let done = async {
        let mut conn = state.pool.acquire().await.map_err(ResponsesError::from)?;
        let now = state.clock.now();
        match (action, rights.kb.as_ref()) {
            (Action::State(wanted), _) => responses::set_state(&mut conn, editor, id, wanted, now).await.map(|_| ()),
            (Action::Verify, _) => responses::mark_verified(&mut conn, editor, id, now).await,
            (Action::Owner(owner), Some(kb)) => responses::set_owner(&mut conn, kb, id, owner).await,
            (Action::Scope(scope, official, after), Some(kb)) => {
                responses::set_scope(&mut conn, kb, id, scope, official, after).await
            }
            (Action::Owner(_) | Action::Scope(..), None) => Err(ResponsesError::Denied),
            (Action::Actions(Some(actions)), _) => responses::set_actions(&mut conn, editor, id, &actions).await,
            (Action::Actions(None), _) => Err(ResponsesError::UnknownTag),
            (Action::Attach(image, name), _) => {
                return response_images::attach(&mut conn, editor, id, image, &name).await;
            }
            (Action::Detach(image), _) => response_images::detach(&mut conn, editor, id, image).await,
        }
        .map_err(ImagesError::from)
    };
    let refuse =
        |status, key| response_edit::refuse(&state, &headers, &rights, id, status, Shown::Managed(key, setting));
    let done = match done.await {
        Err(ImagesError::Response(error)) => Err(error),
        Err(ImagesError::TooMany) => return refuse(StatusCode::CONFLICT, "responses-images-many").await,
        Err(ImagesError::TooHeavy) => return refuse(StatusCode::CONFLICT, "responses-images-heavy").await,
        Err(ImagesError::NotReady) => return refuse(StatusCode::CONFLICT, "org-logo-failed").await,
        Err(error @ ImagesError::Library(_)) => return internal(&error),
        Ok(()) => Ok(()),
    };
    match done {
        Ok(()) if restores => in_service(&headers, id),
        Ok(()) => reopened(&headers, id, None),
        Err(ResponsesError::Denied) if kb_only => refuse(StatusCode::FORBIDDEN, "responses-error-manage-denied").await,
        Err(ResponsesError::Denied) => refuse(StatusCode::FORBIDDEN, "responses-error-edit-denied").await,
        Err(ResponsesError::Archived) => refuse(StatusCode::CONFLICT, "responses-error-archived").await,
        Err(ResponsesError::Busy) => refuse(StatusCode::CONFLICT, "responses-error-busy").await,
        Err(ResponsesError::UnknownAgent) if is_actions => {
            refuse(StatusCode::UNPROCESSABLE_ENTITY, "macro-actions-error").await
        }
        Err(ResponsesError::UnknownAgent) => refuse(StatusCode::UNPROCESSABLE_ENTITY, "responses-error-owner").await,
        Err(ResponsesError::UnknownTag) => refuse(StatusCode::UNPROCESSABLE_ENTITY, "macro-actions-error").await,
        Err(ResponsesError::UnknownResponse) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => internal(&error),
    }
}
