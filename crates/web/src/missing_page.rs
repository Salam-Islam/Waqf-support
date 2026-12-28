//! Adresse inconnue ou droit refusé (SPEC AC-NAV-4 et AC-NAV-5) : un 404 ou un 403 sans corps, demandé comme une page par
//! un navigateur, reçoit une page qui le dit et ramène à l'accueil. La même pour tous : ni session ni droit n'y sont lus,
//! un écran caché par un 404 reste impossible à distinguer d'une adresse qui n'existe pas. Seul cookie lu, sur les adresses
//! publiques aussi : le choix de langue de l'agent, une langue livrée ou rien ; la page n'est jamais gardée en cache.
//! Scripts, images et échanges htmx gardent leur réponse vide.

use askama::Template;
use axum::body::HttpBody;
use axum::extract::{Request, State};
use axum::http::header::ACCEPT;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;

use crate::{AppState, assets, i18n, no_store, render};

#[derive(Template)]
#[template(path = "introuvable.html")]
struct MissingPage<'a> {
    tr: i18n::Tr<'a>,
    title: &'static str,
    message: &'static str,
}

/// Une page demandée par un navigateur, pas par un script.
fn wants_page(headers: &HeaderMap) -> bool {
    let accepted = headers.get(ACCEPT).and_then(|value| value.to_str().ok()).unwrap_or_default();
    accepted.contains("text/html") && !headers.contains_key("hx-request")
}

/// Titre et phrase de la page qui remplace une réponse vide. Un 403 n'est remplacé qu'à l'ouverture d'un écran de
/// l'équipe : sur un envoi il peut venir de la protection CSRF, et sur les adresses du widget (`/w/`) d'un contrôle
/// d'origine ; aucun des deux n'est un droit manquant.
fn words(status: StatusCode, screen: bool) -> Option<(&'static str, &'static str)> {
    match status {
        StatusCode::NOT_FOUND => Some(("help-missing-title", "missing-page")),
        StatusCode::FORBIDDEN if screen => Some(("refused-page-title", "refused-page")),
        _ => None,
    }
}

pub(crate) async fn layer(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let headers = wants_page(request.headers()).then(|| request.headers().clone());
    let read = matches!(*request.method(), Method::GET | Method::HEAD);
    let screen = read && !request.uri().path().starts_with("/w/");
    let res = next.run(request).await;
    let status = res.status();
    let bare = res.body().size_hint().exact() == Some(0);
    let Some(headers) = headers.filter(|_| bare) else { return res };
    let Some((title, message)) = words(status, screen) else { return res };
    let mut page = no_store(render(&MissingPage { tr: state.i18n.negotiate(&headers), title, message }));
    if page.status().is_success() {
        *page.status_mut() = status;
    }
    page
}

#[cfg(test)]
mod tests {
    use super::{StatusCode, words};

    #[test]
    fn ac_p1_t22_refusal_page_only_on_a_team_screen() {
        assert_eq!(words(StatusCode::FORBIDDEN, true), Some(("refused-page-title", "refused-page")));
        assert_eq!(words(StatusCode::FORBIDDEN, false), None);
        assert_eq!(words(StatusCode::NOT_FOUND, false), Some(("help-missing-title", "missing-page")));
        assert_eq!(words(StatusCode::OK, true), None);
    }
}
