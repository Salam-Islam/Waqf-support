//! Adresse inconnue (P1-T22j, SPEC AC-NAV-4) : un 404 sans corps, demandé comme une page par un navigateur, reçoit une page
//! qui le dit et ramène à l'accueil. La même pour tous : ni session ni droit n'y sont lus, un écran refusé reste
//! impossible à distinguer d'une adresse qui n'existe pas. Seul cookie lu, sur les adresses publiques aussi : le choix de
//! langue de l'agent, une langue livrée ou rien ; la page n'est jamais gardée en cache. Scripts, images et échanges htmx gardent leur réponse vide.

use askama::Template;
use axum::body::HttpBody;
use axum::extract::{Request, State};
use axum::http::header::ACCEPT;
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::Response;

use crate::{AppState, assets, i18n, no_store, render};

#[derive(Template)]
#[template(path = "introuvable.html")]
struct MissingPage<'a> {
    tr: i18n::Tr<'a>,
}

/// Une page demandée par un navigateur, pas par un script.
fn wants_page(headers: &HeaderMap) -> bool {
    let accepted = headers.get(ACCEPT).and_then(|value| value.to_str().ok()).unwrap_or_default();
    accepted.contains("text/html") && !headers.contains_key("hx-request")
}

pub(crate) async fn layer(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let headers = wants_page(request.headers()).then(|| request.headers().clone());
    let res = next.run(request).await;
    let bare = res.status() == StatusCode::NOT_FOUND && res.body().size_hint().exact() == Some(0);
    let Some(headers) = headers.filter(|_| bare) else { return res };
    let mut page = no_store(render(&MissingPage { tr: state.i18n.negotiate(&headers) }));
    if page.status().is_success() {
        *page.status_mut() = StatusCode::NOT_FOUND;
    }
    page
}
