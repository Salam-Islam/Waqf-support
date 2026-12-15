//! Choix de la langue de l'interface par l'agent (P1-T20d) : `POST /preferences/language`, valeur `fr`, `ar` ou `en`.
//! Le choix vit dans un cookie du navigateur (`__Host-waqf-lang`, un an), lu avant `Accept-Language` ; aucune donnée
//! personnelle, rien en base. Le retour se fait sur la page de l'application d'où vient la demande.

use axum::body::Bytes;
use axum::http::header::SET_COOKIE;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};

use crate::i18n::{LANGUAGE_COOKIE, shipped};

/// Un an, en secondes.
const LANGUAGE_COOKIE_MAX_AGE: u32 = 31_536_000;

/// Page de l'application à recharger : chemin et requête de `HX-Current-URL` s'il commence par `/c/`, `/inbox` ou
/// `/admin/`, sinon la boîte de réception. Jamais une autre origine ni une adresse sans schéma (`//…`).
fn back(headers: &HeaderMap) -> String {
    let current = headers.get("HX-Current-URL").and_then(|v| v.to_str().ok()).and_then(|t| url::Url::parse(t).ok());
    let path = current.as_ref().map(url::Url::path).unwrap_or_default();
    let inside = ["/c/", "/admin/"].iter().any(|start| path.starts_with(start)) || path == "/inbox";
    match (inside, current.as_ref().and_then(url::Url::query)) {
        (false, _) => "/inbox".to_owned(),
        (true, Some(query)) => format!("{path}?{query}"),
        (true, None) => path.to_owned(),
    }
}

pub(crate) async fn language(headers: HeaderMap, form: Bytes) -> Response {
    // Un seul champ attendu : deux suffisent pour refuser un formulaire qui en a plus.
    let pairs: Vec<_> = url::form_urlencoded::parse(&form).take(2).collect();
    let code = match pairs.as_slice() {
        [(key, value)] if key == "value" => shipped(value),
        _ => None,
    };
    let Some(code) = code else { return StatusCode::BAD_REQUEST.into_response() };
    let cookie =
        format!("{LANGUAGE_COOKIE}={code}; Path=/; Max-Age={LANGUAGE_COOKIE_MAX_AGE}; Secure; HttpOnly; SameSite=Lax");
    let Ok(to) = axum::http::HeaderValue::from_str(&back(&headers)) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Ok(cookie) = axum::http::HeaderValue::from_str(&cookie) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    (StatusCode::OK, [(axum::http::HeaderName::from_static("hx-redirect"), to), (SET_COOKIE, cookie)]).into_response()
}
