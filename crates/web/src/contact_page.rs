//! Page du formulaire du site (P3-T2a, SPEC F-WIDGET-2, 3 et 7, ADR 0024) : `GET /w/v1/form`, montrée dans un cadre par les
//! sites de `widget_origins`, ou ouverte seule. Ni cookie, ni jeton : la même page pour tous, avec les produits du
//! catalogue (P3-T3c2). Le script
//! `waqf-formulaire.js` calcule la preuve et envoie ; `contact_form` décide de tout. Sans script, la page dit où écrire.

use std::borrow::Cow;
use std::sync::Arc;

use askama::Template;
use axum::extract::State;
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, REFERRER_POLICY};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use domain::accent::Accent;
use domain::catalogue::CatalogueKind;
use domain::inbox::neutralize_bidi;
use domain::languages::Languages;
use domain::limits;
use store::catalogue;

use crate::bot_page::{Asked, Source, with_images};
use crate::contact_form::Desk;
use crate::conversation_page::label_in;
use crate::frame::OwnPolicy;
use crate::help_public::language;
use crate::help_shelf::{Shown, for_widget};
use crate::{AppState, assets, i18n, no_store, render};

/// CSP de la page, suivie des sites qui peuvent la montrer. Rien ne s'envoie sans le script (`form-action 'none'`).
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; img-src data:; connect-src 'self'; \
     base-uri 'none'; form-action 'none'; upgrade-insecure-requests; require-trusted-types-for 'script'; trusted-types 'none'; \
     frame-ancestors 'self'";

/// La CSP complète. `sites` : des origines relues par `ContactForm::origins`, sans joker ni séparateur.
pub(crate) fn policy<'a>(sites: impl Iterator<Item = &'a str>) -> Option<HeaderValue> {
    with_sites(POLICY, sites)
}

/// Avec un logo (P2-T35b), la page lit aussi les images de l'outil.
fn opened(tr: &i18n::Tr<'_>, policy: HeaderValue) -> HeaderValue {
    if tr.logo().is_some() { with_images(&policy) } else { policy }
}

fn with_sites<'a>(base: &str, sites: impl Iterator<Item = &'a str>) -> Option<HeaderValue> {
    let policy = sites.fold(base.to_owned(), |policy, site| policy + " " + site);
    HeaderValue::from_str(&policy).ok()
}

#[derive(Template)]
#[template(path = "formulaire.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    form: Form<'a>,
}

/// Produits en service : (code, libellé).
pub(crate) type Products = Arc<[(String, String)]>;

/// Ce que montre le formulaire (`formulaire_champs.html`), sur sa page ou en dernier écran du bot.
pub(crate) struct Form<'a> {
    pub(crate) contact: &'a str,
    pub(crate) privacy: String,
    /// Quand l'équipe répond (P2-T32c) ; `None` : elle ne le dit pas.
    pub(crate) hours: Option<String>,
    /// Vide : pas de champ.
    pub(crate) products: Products,
    /// Où écrire une autre demande.
    pub(crate) again: String,
    /// Avertissement avant de quitter la page.
    pub(crate) leaving: &'static str,
    /// Dernier écran du bot : les réponses du visiteur se montrent avant l'envoi.
    pub(crate) after_bot: bool,
}

impl<'a> Form<'a> {
    /// Base muette ou serveur occupé : sans le champ produit, jamais une erreur.
    async fn new(state: &AppState, desk: &'a Desk, lang: &str) -> Self {
        // La lecture abandonnée finit dans sa propre tâche, et rend sa place alors.
        let kept = tokio::time::timeout(limits::WIDGET_HOME_WAIT, products(state, lang)).await;
        let products = kept.unwrap_or(Err(StatusCode::SERVICE_UNAVAILABLE)).unwrap_or_else(|status| {
            tracing::warn!(%status, "formulaire servi sans la base");
            Arc::default()
        });
        Self {
            contact: desk.contact(),
            privacy: desk.privacy(lang),
            hours: state.service.hours_said(lang),
            products,
            again: format!("?lang={lang}"),
            leaving: "form-leaving",
            after_bot: false,
        }
    }

    /// Le même, en dernier écran du parcours ; `again` : l'adresse de ce parcours.
    pub(crate) async fn after_bot(state: &AppState, desk: &'a Desk, lang: &str, again: String) -> Self {
        Self { again, leaving: "bot-leaving", after_bot: true, ..Self::new(state, desk, lang).await }
    }

    /// Attente d'une réponse par le script, en millisecondes : un peu plus que ce que le serveur s'accorde.
    pub(crate) fn timeout(&self) -> u128 {
        (limits::WIDGET_UPLOAD_MAX + 3 * limits::WIDGET_REQUEST_TIMEOUT).as_millis()
    }

    /// La même, pour un défi : une connexion figée se dit vite.
    pub(crate) fn challenge_timeout(&self) -> u128 {
        (2 * limits::WIDGET_REQUEST_TIMEOUT).as_millis()
    }
}

/// CSP du site fictif : le bouton et son cadre, rien d'autre ; aucun site ne le montre dans un cadre.
const DEMO_POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; frame-src 'self'; img-src data:; \
     base-uri 'none'; form-action 'none'; upgrade-insecure-requests; require-trusted-types-for 'script'; trusted-types 'none'; frame-ancestors 'none'";

#[derive(Template)]
#[template(path = "demo.html")]
struct Demo<'a> {
    tr: i18n::Tr<'a>,
    asked: Asked,
    /// Ce qui remplace le formulaire dans le cadre, au lieu du site fictif.
    form: bool,
}

/// `GET /demo` (P5-T4d) : 404 sans le formulaire et le bot d'exemple.
pub(crate) async fn demo(State(state): State<AppState>, uri: Uri, headers: HeaderMap) -> Response {
    if state.desk().is_none() || !matches!(state.bot(), Some(Source::Example(_))) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let tr = asked_language(&state, &uri, &headers);
    let mut response = no_store(render(&Demo { tr, asked: Asked::read(&state, &uri), form: false }));
    response.headers_mut().insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static(DEMO_POLICY));
    response.extensions_mut().insert(OwnPolicy);
    response
}

/// `?lang=` proposée par l'organisation (le site qui montre la page, ou le choix de la personne), sinon la langue du navigateur.
pub(crate) async fn page(State(state): State<AppState>, uri: Uri, headers: HeaderMap) -> Response {
    let Some(desk) = state.desk() else { return StatusCode::NOT_FOUND.into_response() };
    let tr = asked_language(&state, &uri, &headers);
    let asked = Asked::read(&state, &uri);
    if asked.demo {
        let mut response = no_store(render(&Demo { tr, asked, form: true }));
        response.headers_mut().insert(CONTENT_SECURITY_POLICY, desk.home_policy());
        response.extensions_mut().insert(OwnPolicy);
        return response;
    }
    let form = Form::new(&state, &desk, tr.lang()).await;
    let policy = opened(&tr, desk.frame_policy());
    let mut response = no_store(render(&Page { tr, form }));
    let own = response.headers_mut();
    own.insert(CONTENT_SECURITY_POLICY, policy);
    own.insert(REFERRER_POLICY, HeaderValue::from_static("strict-origin-when-cross-origin"));
    response.extensions_mut().insert(OwnPolicy);
    response
}

/// Gardés `HELP_LISTS_KEPT`.
async fn products(state: &AppState, lang: &str) -> Result<Products, StatusCode> {
    let locale = language(lang)?;
    let now = state.clock.now();
    if let Some((read_at, products)) = state.help.products.get(&locale)
        // Horloge revenue en arrière (`None`) : relus.
        && now.duration_since(read_at).is_some_and(|age| age < limits::HELP_LISTS_KEPT)
    {
        return Ok(products);
    }
    let items = state.help.read(&state.pool, |conn| Box::pin(catalogue::list(conn))).await?;
    let shown = items.into_iter().filter(|item| item.kind == CatalogueKind::Product && !item.retired);
    let products: Products = shown
        .map(|item| (item.code.as_str().to_owned(), neutralize_bidi(label_in(&item.labels, locale.as_str()))))
        .collect();
    state.help.products.keep(locale, (now, Arc::clone(&products)));
    Ok(products)
}

/// Accueil du cadre (P3-T5, F-WIDGET-1) : son seul script transmet Échap au bouton. La recherche part dans un nouvel onglet, d'où `form-action 'self'`.
const HOME_POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; img-src data:; base-uri 'none'; \
     form-action 'self'; upgrade-insecure-requests; require-trusted-types-for 'script'; trusted-types 'none'; frame-ancestors 'self'";

pub(crate) fn home_policy<'a>(sites: impl Iterator<Item = &'a str>) -> Option<HeaderValue> {
    with_sites(HOME_POLICY, sites)
}

/// Les entrées de l'accueil qui dépendent de la base : une entrée éteinte ne se montre pas.
#[derive(Default)]
pub(crate) struct HomeEntries {
    /// Centre d'aide allumé, avec un article en ligne dans cette langue.
    search: bool,
    bulletins: Vec<Shown>,
    /// Un bot à montrer (P5-T4c). Arrêté depuis moins de `HELP_LISTS_KEPT`, son entrée mène au formulaire.
    bot: bool,
}

#[derive(Template)]
#[template(path = "accueil.html")]
struct Home<'a> {
    tr: i18n::Tr<'a>,
    search: bool,
    bulletins: &'a [Shown],
    bot: bool,
    /// La page et le canal déclarés par le site, gardés d'une page du cadre à l'autre.
    asked: Asked,
}

/// `GET /w/v1/home` : ses entrées, les mêmes pour tous, sont gardées `HELP_LISTS_KEPT`. Base muette ou serveur occupé : la page sans
/// recherche, ni bulletin, ni bot, jamais une erreur, car elle mène au formulaire.
pub(crate) async fn home(State(state): State<AppState>, uri: Uri, headers: HeaderMap) -> Response {
    let Some(desk) = state.desk() else { return StatusCode::NOT_FOUND.into_response() };
    let tr = asked_language(&state, &uri, &headers);
    // La lecture abandonnée finit dans sa propre tâche, et rend sa place alors.
    let kept = tokio::time::timeout(limits::WIDGET_HOME_WAIT, home_entries(&state, tr.lang())).await;
    let entries = kept.unwrap_or(Err(StatusCode::SERVICE_UNAVAILABLE)).unwrap_or_else(|status| {
        tracing::warn!(%status, "accueil du cadre servi sans la base");
        Arc::default()
    });
    let policy = opened(&tr, desk.home_policy());
    let mut response = no_store(render(&Home {
        tr,
        search: entries.search,
        bulletins: &entries.bulletins,
        bot: entries.bot,
        asked: Asked::read(&state, &uri),
    }));
    let own = response.headers_mut();
    own.insert(CONTENT_SECURITY_POLICY, policy);
    own.insert(REFERRER_POLICY, HeaderValue::from_static("strict-origin-when-cross-origin"));
    response.extensions_mut().insert(OwnPolicy);
    response
}

async fn home_entries(state: &AppState, lang: &str) -> Result<Arc<HomeEntries>, StatusCode> {
    let locale = language(lang)?;
    let now = state.clock.now();
    if let Some((read_at, entries)) = state.help.homes.get(&locale)
        // Horloge revenue en arrière (`None`) : relu.
        && now.duration_since(read_at).is_some_and(|age| age < limits::HELP_LISTS_KEPT)
    {
        return Ok(entries);
    }
    let bot = async {
        match state.bot() {
            Some(source) => {
                matches!(tokio::time::timeout(limits::WIDGET_HOME_BOT_WAIT, source.bot(state)).await, Ok(Some(_)))
            }
            None => false,
        }
    };
    // Ensemble : un bot qui traîne ne fait perdre ni les bulletins ni la recherche.
    let (lists, bot) = tokio::join!(for_widget(state, locale, now), bot);
    let (search, bulletins) = lists?;
    let entries = Arc::new(HomeEntries { search, bulletins, bot });
    state.help.homes.keep(locale, (now, Arc::clone(&entries)));
    Ok(entries)
}

pub(crate) fn asked_language<'a>(state: &'a AppState, uri: &Uri, headers: &HeaderMap) -> i18n::Tr<'a> {
    let asked = language_codes(uri).find_map(|code| state.i18n.offered(&code));
    asked.unwrap_or_else(|| state.i18n.negotiate_browser(headers))
}

/// Les langues demandées par `?lang=`, dans l'ordre.
pub(crate) fn language_codes(uri: &Uri) -> impl Iterator<Item = Cow<'_, str>> {
    let query = url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes());
    query.filter(|(name, _)| name == "lang").map(|(_, code)| code)
}

/// Script du bouton à poser sur un site (P3-T2b).
const BUTTON: &str = include_str!("../static/waqf-bouton.js");

/// Ses couleurs d'origine : l'action, la même au survol, l'action en sombre.
const BUTTON_COLOURS: [&str; 3] = ["#2743B8", "#1B308C", "#A9B8FF"];

/// Le bouton ne dit la page visitée que si un bot peut s'en servir pour choisir son parcours (P5-T4c), et ne parle que les
/// langues proposées (P2-T41), celle par défaut en premier. Il prend la couleur de l'organisation (P2-T35b).
fn button_script(says_page: bool, languages: &Languages, accent: Option<Accent>) -> String {
    let default = languages.default_code();
    let others = languages.codes().into_iter().filter(|code| *code != default);
    let offered: Vec<_> = std::iter::once(default).chain(others).map(|code| format!("\"{code}\"")).collect();
    let script = BUTTON.replacen(
        r#"const offered = ["fr", "ar", "en"];"#,
        &format!("const offered = [{}];", offered.join(", ")),
        1,
    );
    let script = accent.map_or(script.clone(), |accent| {
        let (light, dark) = (accent.light(), accent.dark());
        BUTTON_COLOURS
            .into_iter()
            .zip([light.action, light.strong, dark.action])
            .fold(script, |script, (original, chosen)| script.replace(original, &chosen.hex()))
    });
    if says_page { script.replacen("const saysPage = false;", "const saysPage = true;", 1) } else { script }
}

/// Marque la seule réponse qu'un autre site peut charger : `security_headers` y ouvre `Cross-Origin-Resource-Policy`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ForOtherSites;

/// 404 quand le formulaire est éteint : le site hôte ne montre alors aucun bouton. Gardé 5 min, sans empreinte chez l'hôte,
/// pour qu'une correction arrive sans toucher aux sites.
pub(crate) async fn button(State(state): State<AppState>) -> Response {
    if state.desk().is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let headers = [(CONTENT_TYPE, "text/javascript; charset=utf-8"), (CACHE_CONTROL, "public, max-age=300")];
    let mut response =
        (headers, button_script(state.bot().is_some(), &state.service.languages(), state.service.accent()))
            .into_response();
    response.extensions_mut().insert(ForOtherSites);
    response
}
