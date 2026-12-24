//! Accueil et collections du centre d'aide public (P4-T2a3, SPEC F-HC-1) : `/{lang}` et `/{lang}/{collection}`, avec les
//! articles en ligne dans cette langue. Sans aucun article en ligne, la page n'existe pas : même 404 que l'inconnu.
//! Ces pages, et le plan du site, sont faites hors du fil des requêtes et gardées `HELP_LISTS_KEPT` (P4-T2b).

use askama::Template;
use axum::body::Bytes;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use domain::article::ArticleSlug;
use domain::{Locale, Timestamp, limits};
use store::help_public as shelf;

use crate::help_media::{Peer, failed, place};
use crate::help_public::{Cache, Other, answer, dir, language, segment};
use crate::{AppState, HelpCenter, assets, i18n};

/// Une liste gardée : une collection ou l'accueil d'une langue, ou le plan du site.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum List {
    Shelves(Locale, Option<ArticleSlug>),
    Sitemap,
}

/// Les listes gardées, avec l'instant de leur lecture en base.
pub(crate) type Lists = Cache<List, (Timestamp, Bytes)>;

/// La liste, si la base a été lue il y a moins de `HELP_LISTS_KEPT`.
pub(crate) fn fresh(state: &AppState, list: &List) -> Option<Bytes> {
    let (read_at, page) = state.help.lists.get(list)?;
    // Horloge revenue en arrière (`None`) : relue.
    let age = state.clock.now().duration_since(read_at)?;
    (age < limits::HELP_LISTS_KEPT).then_some(page)
}

/// Fait la liste lue à `read_at` hors du fil des requêtes, `HELP_RENDERS_MAX` rendus à la fois, et la garde.
pub(crate) async fn keep(
    state: &AppState,
    list: List,
    read_at: Timestamp,
    render: impl FnOnce(&AppState) -> Result<String, StatusCode> + Send + 'static,
) -> Result<Bytes, StatusCode> {
    let place = place(&state.help.renders).await?;
    let state = state.clone();
    let done = tokio::task::spawn_blocking(move || {
        let _place = place;
        let page = Bytes::from(render(&state)?);
        state.help.lists.keep(list, (read_at, page.clone()));
        Ok(page)
    });
    done.await.unwrap_or_else(|error| Err(failed(&error)))
}

/// Une collection et ses articles : (adresse, titre).
struct Shelf {
    path: String,
    lang: Locale,
    title: String,
    articles: Vec<(String, String)>,
}

#[derive(Template)]
#[template(path = "aide_liste.html")]
struct ListPage<'a> {
    tr: i18n::Tr<'a>,
    lang: String,
    dir: &'static str,
    noindex: bool,
    origin: &'a str,
    path: String,
    languages: Vec<Other>,
    /// La page d'une seule collection, et non l'accueil.
    single: bool,
    shelves: Vec<Shelf>,
}

/// `GET /{lang}`.
pub(crate) async fn home(
    State(state): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    path: Result<Path<String>, PathRejection>,
) -> Response {
    let lang = path.map(|Path(lang)| lang).unwrap_or_default();
    answer(&state, &headers, peer, &lang, list(&state, &lang, None)).await
}

/// `GET /{lang}/{collection}`.
pub(crate) async fn collection(
    State(state): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    path: Result<Path<(String, String)>, PathRejection>,
) -> Response {
    let (lang, collection) = path.map(|Path(parts)| parts).unwrap_or_default();
    answer(&state, &headers, peer, &lang, list(&state, &lang, Some(&collection))).await
}

async fn list(state: &AppState, lang: &str, collection: Option<&str>) -> Result<Bytes, StatusCode> {
    let locale = language(lang)?;
    let collection = collection.map(segment).transpose()?;
    let list = List::Shelves(locale, collection.clone());
    if let Some(page) = fresh(state, &list) {
        return Ok(page);
    }
    let mut reading = state.help.read(&state.pool).await?;
    let now = state.clock.now();
    let found = shelf::list(&mut reading.conn, locale, collection.as_ref(), now).await;
    drop(reading);
    let found = found.map_err(|error| failed(&error))?;
    if found.shelves.is_empty() {
        return Err(StatusCode::NOT_FOUND);
    }
    keep(state, list, now, move |state| list_page(state, locale, collection.as_ref(), found)).await
}

fn list_page(
    state: &AppState,
    locale: Locale,
    collection: Option<&ArticleSlug>,
    found: shelf::Shelves,
) -> Result<String, StatusCode> {
    let path = |locale: Locale| match collection {
        None => format!("/{locale}"),
        Some(slug) => shelf_path(locale, slug),
    };
    let shelves = found.shelves.into_iter().map(|shelf| {
        let path = shelf_path(locale, &shelf.slug);
        let link = |(slug, title): &(ArticleSlug, _)| (format!("{path}/{}", slug.as_str()), title_text(title));
        let articles = shelf.articles.iter().map(link).collect();
        Shelf { lang: shelf.title.0, title: title_text(&shelf.title.1), articles, path }
    });
    let page = ListPage {
        tr: state.i18n.of_address(locale.as_str()),
        lang: locale.to_string(),
        dir: dir(locale),
        noindex: state.help.mode != HelpCenter::Public,
        origin: state.settings.public_origin.as_str(),
        path: path(locale),
        languages: found.languages.into_iter().map(|locale| Other::new(locale, path(locale))).collect(),
        single: collection.is_some(),
        shelves: shelves.collect(),
    };
    page.render().map_err(|error| failed(&error))
}

pub(crate) fn shelf_path(locale: Locale, collection: &ArticleSlug) -> String {
    format!("/{locale}/{}", collection.as_str())
}

fn title_text(title: &domain::article::ArticleTitle) -> String {
    title.as_str().to_owned()
}
