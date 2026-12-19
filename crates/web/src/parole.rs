//! Barre de parole (P1-T21d2, CIBLE §9) : `POST /parole` reçoit la phrase tapée par l'agent et rend ce que
//! `domain::parole` en a compris, en JSON. Rien n'est fait ici : la page désigne l'élément déjà présent (la commande de
//! la palette du même nom) et, pour un geste qui change la demande, attend « Valider ». Le jeton CSRF est vérifié par la
//! couche commune ; la phrase n'est ni gardée ni écrite dans un journal.

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::parole::{Order, interpret};
use serde_json::json;

use crate::session::signed_in;
use crate::{AppState, no_store};

pub(crate) async fn understand(State(state): State<AppState>, headers: HeaderMap, form: Bytes) -> Response {
    match signed_in(&state, &headers).await {
        Ok(Some(_)) => {}
        Ok(None) => return StatusCode::UNAUTHORIZED.into_response(),
        Err(error) => {
            tracing::error!(%error, "parole : session illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    }
    let mut fields = url::form_urlencoded::parse(&form).filter(|(key, _)| key == "texte");
    let (Some((_, text)), None) = (fields.next(), fields.next()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let body = match interpret(&text) {
        Ok(Order::Go(view)) => json!({ "kind": "show", "target": format!("palette-view-{}", view.as_str()) }),
        Ok(Order::Do(gesture)) => json!({
            "kind": if gesture.changes_request() { "act" } else { "show" },
            "target": format!("palette-action-{}", gesture.palette_id()),
        }),
        Ok(Order::Prepare(words)) => json!({ "kind": "prepare", "words": words }),
        Ok(Order::Refused) => json!({ "kind": "refused" }),
        Err(_) => json!({ "kind": "unknown" }),
    };
    no_store(Json(body).into_response())
}
