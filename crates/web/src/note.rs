//! Note interne écrite depuis la page d'une demande (P1-T10, SPEC F-COLLAB-2) : un seul champ, `body`. Il faut pouvoir
//! écrire une note (`can_note`), sinon 403. Une note ne se heurte à rien : pas de version, elle s'ajoute au fil sous le
//! verrou de la demande. Jamais d'envoi. Rien du contenu n'est journalisé. Un collègue nommé `@nom` (P1-T10b) est gardé
//! avec la note.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::header::LOCATION;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::can_note;
use domain::inbox::neutralize_bidi;
use domain::mention::mentions;
use domain::note::{NoteBody, NoteBodyError};
use domain::{AgentId, ConversationNumber};
use store::conversation::RepoError;
use store::reply::find;

use crate::inbox::conversation_refresh;
use crate::session::signed_in;
use crate::{AppState, no_store};

/// Le champ `body`, présent une seule fois, et rien d'autre.
fn body(form: &[u8]) -> Option<String> {
    // Deux paires lues au plus : une seule est attendue.
    let pairs: Vec<_> = url::form_urlencoded::parse(form).take(2).collect();
    match pairs.as_slice() {
        [(key, value)] if key == "body" => Some(value.to_string()),
        _ => None,
    }
}

fn status(state: &AppState, headers: &HeaderMap, code: StatusCode, id: &str) -> Response {
    no_store((code, state.i18n.negotiate(headers).msg(id)).into_response())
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
            tracing::error!(%error, "note : session illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let Ok(cap) = can_note(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let Some(text) = body(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    let text = match NoteBody::parse(&text) {
        Ok(text) => text,
        Err(NoteBodyError::Empty) => return status(&state, &headers, StatusCode::UNPROCESSABLE_ENTITY, "note-empty"),
        Err(NoteBodyError::TooLong) => {
            return status(&state, &headers, StatusCode::UNPROCESSABLE_ENTITY, "note-too-long");
        }
    };
    let now = state.clock.now();
    let added = async {
        let Some(id) = find(&state.pool, number).await? else { return Ok(false) };
        // Les collègues nommés (`@nom`, P1-T10b) sont cherchés parmi ceux qui traitent les demandes, sauf l'auteur, sous
        // le nom que montre la page (neutralisé) ; la base revérifie. Sans `@`, rien à lire.
        let mut named = Vec::new();
        if text.as_str().contains('@') {
            let mut conn = state.pool.acquire().await?;
            let members = store::agents::assignable(&mut conn).await?;
            drop(conn);
            let members: Vec<(AgentId, String)> = members
                .iter()
                .filter_map(|m| Some((AgentId::parse(&m.id).ok()?, neutralize_bidi(&m.display_name))))
                .filter(|(agent, _)| *agent != cap.agent())
                .collect();
            let members: Vec<(AgentId, &str)> = members.iter().map(|(agent, name)| (*agent, name.as_str())).collect();
            named = mentions(text.as_str(), &members);
        }
        store::note::add(&state.pool, cap, id, &text, &named, now).await?;
        Ok::<_, RepoError>(true)
    };
    match added.await {
        // La page est relue sans rechargement (P1-T20c) : le brouillon de réponse reste dans son champ.
        Ok(true) => match conversation_refresh(&headers, &number.to_text(prefix)) {
            Some(to) => no_store([("HX-Location", to)].into_response()),
            None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        },
        Ok(false) | Err(RepoError::NotFound) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::error!(%error, "note non écrite");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
