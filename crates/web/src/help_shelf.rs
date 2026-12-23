//! Accueil et collections du centre d'aide public (P4-T2a2, SPEC F-HC-1) : `/{lang}` et `/{lang}/{collection}`, avec les
//! articles en ligne dans cette langue. Sans aucun article en ligne, la page n'existe pas : même 404 que l'inconnu.

use askama::Template;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use domain::Locale;
use domain::article::ArticleSlug;
use store::help_public as shelf;

use crate::help_media::{Peer, failed};
use crate::help_public::{Other, answer, dir, language, segment};
use crate::{AppState, HelpCenter, assets, i18n};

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

async fn list(state: &AppState, lang: &str, collection: Option<&str>) -> Result<String, StatusCode> {
    let locale = language(lang)?;
    let collection = collection.map(segment).transpose()?;
    let mut conn = state.pool.acquire().await.map_err(|error| failed(&error))?;
    let read = shelf::list(&mut conn, locale, collection.as_ref(), state.clock.now()).await;
    drop(conn);
    let found = read.map_err(|error| failed(&error))?;
    if found.shelves.is_empty() {
        return Err(StatusCode::NOT_FOUND);
    }
    let path = |locale: Locale| match &collection {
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
        tr: state.i18n.of_address(lang),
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

fn shelf_path(locale: Locale, collection: &ArticleSlug) -> String {
    format!("/{locale}/{}", collection.as_str())
}

fn title_text(title: &domain::article::ArticleTitle) -> String {
    title.as_str().to_owned()
}
