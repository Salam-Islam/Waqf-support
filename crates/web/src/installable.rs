//! L'outil installé sur un téléphone (P2-T12c, SPEC F-INBOX-6) : manifeste, page « pas de connexion » et service worker.
//! Ces trois adresses sont publiques, ne lisent pas la base et ne portent rien de personnel.

use std::collections::BTreeMap;

use askama::Template;
use axum::extract::State;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use data_encoding::HEXLOWER;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::{AppState, assets, i18n};

const OFFLINE: &str = "/offline";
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

/// `GET /sw.js` : le script, précédé de ce qu'il garde. Le nom du cache est l'empreinte du tout : une livraison, un autre nom
/// d'outil ou une autre langue le changent, et le navigateur refait alors le cache.
pub(crate) async fn service_worker(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let page = match offline_html(&state, &headers) {
        Ok(html) => html,
        Err(status) => return status.into_response(),
    };
    let files = [&assets::STYLESHEET, &assets::FONT_STYLESHEET].map(|a| (format!("/static/{}", a.name), a.integrity));
    let files = BTreeMap::from(files);
    let seen = Sha256::digest(json!([page, files, SCRIPT]).to_string());
    let setup = json!({ "cache": HEXLOWER.encode(&seen), "offline": OFFLINE, "files": files });
    let script = format!("const SETUP = {setup};\n{SCRIPT}");
    ([(CONTENT_TYPE, "text/javascript; charset=utf-8"), (CACHE_CONTROL, "no-cache")], script).into_response()
}

fn offline_html(state: &AppState, headers: &HeaderMap) -> Result<String, StatusCode> {
    OfflinePage { tr: state.i18n.negotiate(headers) }.render().map_err(|error| {
        tracing::error!(%error, "page hors ligne : rendu impossible");
        StatusCode::INTERNAL_SERVER_ERROR
    })
}
