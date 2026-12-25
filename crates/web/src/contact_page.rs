//! Page du formulaire du site (P3-T2a, SPEC F-WIDGET-2, 3 et 7, ADR 0024) : `GET /w/v1/form`, montrée dans un cadre par les
//! sites de `widget_origins`, ou ouverte seule. Ni cookie, ni jeton : la même page pour tous, avec les produits du
//! catalogue (P3-T3c2). Le script
//! `waqf-formulaire.js` calcule la preuve et envoie ; `contact_form` décide de tout. Sans script, la page dit où écrire.

use askama::Template;
use axum::extract::State;
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, REFERRER_POLICY};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{Html, IntoResponse, Response};
use domain::catalogue::CatalogueKind;
use domain::inbox::neutralize_bidi;
use domain::limits;
use store::catalogue;

use crate::conversation_page::label_in;
use crate::frame::OwnPolicy;
use crate::help_media::failed;
use crate::help_public::{Tagged, language};
use crate::help_shelf::{List, Shown, for_widget, fresh, keep};
use crate::{AppState, assets, i18n, no_store, render};

/// CSP de la page, suivie des sites qui peuvent la montrer. Rien ne s'envoie sans le script (`form-action 'none'`).
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; img-src data:; connect-src 'self'; \
     base-uri 'none'; form-action 'none'; upgrade-insecure-requests; require-trusted-types-for 'script'; trusted-types 'none'; \
     frame-ancestors 'self'";

/// La CSP complète. `sites` : des origines relues par `ContactForm::origins`, sans joker ni séparateur.
pub(crate) fn policy<'a>(sites: impl Iterator<Item = &'a str>) -> Option<HeaderValue> {
    with_sites(POLICY, sites)
}

fn with_sites<'a>(base: &str, sites: impl Iterator<Item = &'a str>) -> Option<HeaderValue> {
    let policy = sites.fold(base.to_owned(), |policy, site| policy + " " + site);
    HeaderValue::from_str(&policy).ok()
}

#[derive(Template)]
#[template(path = "formulaire.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    contact: &'a str,
    privacy: String,
    /// Produits en service : (code, libellé). Vide : pas de champ.
    products: Vec<(String, String)>,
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

/// La page gardée `HELP_LISTS_KEPT`. Base muette ou serveur occupé : la page sans le champ produit, jamais une erreur.
/// `?lang=` (le site qui montre la page, ou le choix de la personne), sinon la langue du navigateur.
pub(crate) async fn page(State(state): State<AppState>, uri: Uri, headers: HeaderMap) -> Response {
    let Some(desk) = &state.contact_form else { return StatusCode::NOT_FOUND.into_response() };
    let tr = asked_language(&state, &uri, &headers);
    // La lecture abandonnée finit dans sa propre tâche, et rend sa place alors.
    let kept = tokio::time::timeout(limits::WIDGET_HOME_WAIT, kept_form(&state, tr.lang())).await;
    let page = match kept.unwrap_or(Err(StatusCode::SERVICE_UNAVAILABLE)) {
        Ok(page) => Html(page.body).into_response(),
        Err(status) => {
            tracing::warn!(%status, "formulaire servi sans la base");
            let privacy = desk.privacy(tr.lang());
            render(&Page { tr, contact: desk.contact(), privacy, products: Vec::new() })
        }
    };
    let mut response = no_store(page);
    let own = response.headers_mut();
    own.insert(CONTENT_SECURITY_POLICY, desk.frame_policy());
    own.insert(REFERRER_POLICY, HeaderValue::from_static("strict-origin-when-cross-origin"));
    response.extensions_mut().insert(OwnPolicy);
    response
}

async fn kept_form(state: &AppState, lang: &str) -> Result<Tagged, StatusCode> {
    let locale = language(lang)?;
    let list = List::Form(locale);
    if let Some(page) = fresh(state, &list) {
        return Ok(page);
    }
    let now = state.clock.now();
    let items = state.help.read(&state.pool, |conn| Box::pin(catalogue::list(conn))).await?;
    let shown = items.into_iter().filter(|item| item.kind == CatalogueKind::Product && !item.retired);
    let products = shown
        .map(|item| (item.code.as_str().to_owned(), neutralize_bidi(label_in(&item.labels, locale.as_str()))))
        .collect();
    let render = move |state: &AppState| {
        let desk = state.contact_form.as_ref().ok_or(StatusCode::NOT_FOUND)?;
        let (tr, privacy) = (state.i18n.of_address(locale.as_str()), desk.privacy(locale.as_str()));
        let page = Page { tr, contact: desk.contact(), privacy, products };
        page.render().map_err(|error| failed(&error))
    };
    keep(state, list, now, render).await
}

/// Accueil du cadre (P3-T5, F-WIDGET-1) : son seul script transmet Échap au bouton. La recherche part dans un nouvel onglet, d'où `form-action 'self'`.
const HOME_POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; img-src data:; base-uri 'none'; \
     form-action 'self'; upgrade-insecure-requests; require-trusted-types-for 'script'; trusted-types 'none'; frame-ancestors 'self'";

pub(crate) fn home_policy<'a>(sites: impl Iterator<Item = &'a str>) -> Option<HeaderValue> {
    with_sites(HOME_POLICY, sites)
}

#[derive(Template)]
#[template(path = "accueil.html")]
struct Home<'a> {
    tr: i18n::Tr<'a>,
    /// Centre d'aide allumé, avec un article en ligne dans cette langue : une entrée éteinte ne se montre pas.
    search: bool,
    bulletins: Vec<Shown>,
}

/// `GET /w/v1/home` : la même page pour tous, gardée `HELP_LISTS_KEPT`. Base muette ou serveur occupé : la page sans recherche
/// ni bulletin, jamais une erreur, car elle mène au formulaire.
pub(crate) async fn home(State(state): State<AppState>, uri: Uri, headers: HeaderMap) -> Response {
    let Some(desk) = &state.contact_form else { return StatusCode::NOT_FOUND.into_response() };
    let tr = asked_language(&state, &uri, &headers);
    // La lecture abandonnée finit dans sa propre tâche, et rend sa place alors.
    let kept = tokio::time::timeout(limits::WIDGET_HOME_WAIT, kept_home(&state, tr.lang())).await;
    let page = match kept.unwrap_or(Err(StatusCode::SERVICE_UNAVAILABLE)) {
        Ok(page) => Html(page.body).into_response(),
        Err(status) => {
            tracing::warn!(%status, "accueil du cadre servi sans la base");
            render(&Home { tr, search: false, bulletins: Vec::new() })
        }
    };
    let mut response = no_store(page);
    let own = response.headers_mut();
    own.insert(CONTENT_SECURITY_POLICY, desk.home_policy());
    own.insert(REFERRER_POLICY, HeaderValue::from_static("strict-origin-when-cross-origin"));
    response.extensions_mut().insert(OwnPolicy);
    response
}

async fn kept_home(state: &AppState, lang: &str) -> Result<Tagged, StatusCode> {
    let locale = language(lang)?;
    let list = List::Widget(locale);
    if let Some(page) = fresh(state, &list) {
        return Ok(page);
    }
    let now = state.clock.now();
    let (search, bulletins) = for_widget(state, locale, now).await?;
    let render = move |state: &AppState| {
        let page = Home { tr: state.i18n.of_address(locale.as_str()), search, bulletins };
        page.render().map_err(|error| failed(&error))
    };
    keep(state, list, now, render).await
}

pub(crate) fn asked_language<'a>(state: &'a AppState, uri: &Uri, headers: &HeaderMap) -> i18n::Tr<'a> {
    let query = url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes());
    let asked = query.filter(|(name, _)| name == "lang").find_map(|(_, code)| i18n::shipped(&code));
    asked.map_or_else(|| state.i18n.negotiate_browser(headers), |code| state.i18n.of_address(code))
}

/// Script du bouton à poser sur un site (P3-T2b).
const BUTTON: &str = include_str!("../static/waqf-bouton.js");

/// Marque la seule réponse qu'un autre site peut charger : `security_headers` y ouvre `Cross-Origin-Resource-Policy`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ForOtherSites;

/// 404 quand le formulaire est éteint : le site hôte ne montre alors aucun bouton. Gardé 5 min, sans empreinte chez l'hôte,
/// pour qu'une correction arrive sans toucher aux sites.
pub(crate) async fn button(State(state): State<AppState>) -> Response {
    if state.contact_form.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let headers = [(CONTENT_TYPE, "text/javascript; charset=utf-8"), (CACHE_CONTROL, "public, max-age=300")];
    let mut response = (headers, BUTTON).into_response();
    response.extensions_mut().insert(ForOtherSites);
    response
}
