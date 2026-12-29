//! L'outil installé sur un téléphone (P2-T12c, SPEC F-INBOX-6) : manifeste, page « pas de connexion » et service worker.
//! Ces trois adresses sont publiques, ne lisent pas la base et ne portent rien de personnel.

use askama::Template;
use axum::extract::State;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use serde_json::json;

use crate::{AppState, assets, i18n};

const SCRIPT: &str = include_str!("../static/waqf-hors-ligne.js");
/// Jeton `--nuit` clair : la barre du système prolonge celle de l'outil.
const NIGHT: &str = "#141D3C";

#[derive(Template)]
#[template(path = "hors_ligne.html")]
struct OfflinePage<'a> {
    tr: i18n::Tr<'a>,
}

/// `GET /manifest.webmanifest` : demandé sans cookie, donc dans la langue du navigateur.
pub(crate) async fn manifest(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let tr = state.i18n.negotiate_browser(&headers);
    let icon = |edge: u32, purpose: &str| json!({ "src": format!("/static/waqf-app-{edge}.png"), "sizes": format!("{edge}x{edge}"), "type": "image/png", "purpose": purpose });
    let manifest = json!({
        "id": "/",
        "name": tr.app_name(),
        "lang": tr.lang(),
        "dir": tr.dir(),
        "scope": "/",
        "start_url": "/inbox",
        "display": "standalone",
        "background_color": NIGHT,
        "theme_color": NIGHT,
        "icons": [icon(192, "any"), icon(512, "any"), icon(512, "maskable")],
    });
    ([(CONTENT_TYPE, "application/manifest+json"), (CACHE_CONTROL, "no-cache")], manifest.to_string()).into_response()
}

/// `GET /offline` : la page que le service worker garde, dans la langue de l'agent.
pub(crate) async fn offline(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match offline_html(&state, &headers) {
        Ok(html) => ([(CACHE_CONTROL, "no-cache")], Html(html)).into_response(),
        Err(status) => status.into_response(),
    }
}

/// `GET /sw.js` : toujours le même texte, quelles que soient la langue et la livraison. Un script qui change est remplacé par le
/// navigateur pendant l'ouverture d'une page, qui peut alors rester bloquée ; ce qu'il garde se met à jour sans cela.
pub(crate) async fn service_worker() -> Response {
    ([(CONTENT_TYPE, "text/javascript; charset=utf-8"), (CACHE_CONTROL, "no-cache")], SCRIPT).into_response()
}

fn offline_html(state: &AppState, headers: &HeaderMap) -> Result<String, StatusCode> {
    OfflinePage { tr: state.i18n.negotiate(headers) }.render().map_err(|error| {
        tracing::error!(%error, "page hors ligne : rendu impossible");
        StatusCode::INTERNAL_SERVER_ERROR
    })
}
