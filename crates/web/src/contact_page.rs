//! Page du formulaire du site (P3-T2a, SPEC F-WIDGET-2, 3 et 7, ADR 0024) : `GET /w/v1/form`, montrée dans un cadre par les
//! sites de `widget_origins`, ou ouverte seule. Ni cookie, ni jeton, ni lecture de la base : la même page pour tous. Le script
//! `waqf-formulaire.js` calcule la preuve et envoie ; `contact_form` décide de tout. Sans script, la page dit où écrire.

use askama::Template;
use axum::extract::State;
use axum::http::header::{CONTENT_SECURITY_POLICY, REFERRER_POLICY};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use domain::limits;

use crate::frame::OwnPolicy;
use crate::{AppState, assets, i18n, no_store, render};

/// CSP de la page, suivie des sites qui peuvent la montrer. Rien ne s'envoie sans le script (`form-action 'none'`).
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; img-src data:; connect-src 'self'; \
     base-uri 'none'; form-action 'none'; upgrade-insecure-requests; require-trusted-types-for 'script'; trusted-types 'none'; \
     frame-ancestors 'self'";

/// La CSP complète. `sites` : des origines relues par `ContactForm::origins`, sans joker ni séparateur.
pub(crate) fn policy<'a>(sites: impl Iterator<Item = &'a str>) -> Option<HeaderValue> {
    let policy = sites.fold(POLICY.to_owned(), |policy, site| policy + " " + site);
    HeaderValue::from_str(&policy).ok()
}

#[derive(Template)]
#[template(path = "formulaire.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    contact: &'a str,
    privacy: &'a str,
}

impl Page<'_> {
    /// Attente d'une réponse par le script, en millisecondes : un peu plus que ce que le serveur s'accorde.
    fn timeout(&self) -> u128 {
        (limits::WIDGET_UPLOAD_MAX + 3 * limits::WIDGET_REQUEST_TIMEOUT).as_millis()
    }

    /// La même, pour un défi : une connexion figée se dit vite.
    fn challenge_timeout(&self) -> u128 {
        (2 * limits::WIDGET_REQUEST_TIMEOUT).as_millis()
    }
}

/// `?lang=` (le site qui montre la page, ou le choix de la personne), sinon la langue du navigateur.
pub(crate) async fn page(State(state): State<AppState>, uri: Uri, headers: HeaderMap) -> Response {
    let Some(desk) = &state.contact_form else { return StatusCode::NOT_FOUND.into_response() };
    let query = url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes());
    let asked = query.filter(|(name, _)| name == "lang").find_map(|(_, code)| i18n::shipped(&code));
    let tr = asked.map_or_else(|| state.i18n.negotiate_browser(&headers), |code| state.i18n.of_address(code));
    let mut response = no_store(render(&Page { tr, contact: desk.contact(), privacy: desk.privacy() }));
    let own = response.headers_mut();
    own.insert(CONTENT_SECURITY_POLICY, desk.frame_policy());
    own.insert(REFERRER_POLICY, HeaderValue::from_static("strict-origin-when-cross-origin"));
    response.extensions_mut().insert(OwnPolicy);
    response
}
