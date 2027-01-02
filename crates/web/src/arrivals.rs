//! Notifications du navigateur (P2-T12g, SPEC F-NOTIF-3) : `GET /arrivals` dit à la page quelles demandes viennent d'arriver, et
//! avec quels mots l'annoncer. Le numéro seulement : une notification reste à l'écran de l'ordinateur, sous les yeux de tous.
//! La page la demande d'elle-même quand `/events` annonce un changement (`waqf-nouvelles.js`) : la fin de session n'est pas repoussée.

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::Role;
use serde_json::json;

use crate::session::{Background, Signed};
use crate::{AppState, no_store};

pub(crate) async fn recent(
    State(state): State<AppState>,
    Background(Signed { principal, .. }): Background,
    headers: HeaderMap,
) -> Response {
    // Un lecteur ne reçoit aucun avis de demande : la page ne lui propose rien.
    if principal.role() == Role::Viewer {
        return StatusCode::FORBIDDEN.into_response();
    }
    let found = match store::arrivals::recent(&state.pool, principal.agent(), state.clock.now()).await {
        Ok(found) => found,
        Err(error) => {
            tracing::error!(%error, "nouvelles demandes : erreur interne");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let prefix = &state.settings.conversation_prefix;
    let requests: Vec<String> = found.iter().map(|number| number.to_text(prefix)).collect();
    let tr = state.i18n.negotiate(&headers);
    let said = json!({ "title": tr.app_name(), "requests": requests, "one": tr.msg("arrivals-one"), "many": tr.msg("arrivals-many") });
    no_store(Json(said).into_response())
}
