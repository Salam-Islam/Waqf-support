//! Accueil et collections du centre d'aide public (P4-T2a3, SPEC F-HC-1) : `/{lang}` et `/{lang}/{collection}`, avec les
//! articles en ligne dans cette langue. Sans aucun article en ligne, la page n'existe pas : même 404 que l'inconnu.
//! Ces pages, et le plan du site, sont faites hors du fil des requêtes et gardées `HELP_LISTS_KEPT` (P4-T2b).

use askama::Template;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, State};
use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use domain::article::ArticleSlug;
use domain::{Locale, Timestamp, limits};
use sqlx::PgConnection;
use store::bulletins::{self, Bulletin};
use store::help_public as shelf;

use crate::conversation_page::known_language;
use crate::help_media::{Peer, failed, place};
use crate::help_public::{Cache, Other, Tagged, answer, dir, in_order, language, segment, write_to_team};
use crate::{AppState, HelpCenter, assets, i18n};

/// Une liste gardée : une collection ou l'accueil d'une langue, ou le plan du site.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum List {
    Shelves(Locale, Option<ArticleSlug>),
    Sitemap,
}

/// Les listes gardées, avec l'instant de leur lecture en base.
pub(crate) type Lists = Cache<List, (Timestamp, Tagged)>;

/// La liste, si la base a été lue il y a moins de `HELP_LISTS_KEPT`.
pub(crate) fn fresh(state: &AppState, list: &List) -> Option<Tagged> {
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
) -> Result<Tagged, StatusCode> {
    let place = place(&state.help.renders).await?;
    let state = state.clone();
    let done = tokio::task::spawn_blocking(move || {
        let _place = place;
        let page = Tagged::new(render(&state)?);
        state.help.lists.keep(list, (read_at, page.clone()));
        Ok(page)
    });
    done.await.unwrap_or_else(|error| Err(failed(&error)))
}

/// Un bulletin servi : (langue, sens, titre, message, contournement).
pub(crate) type Shown = (Locale, &'static str, String, String, Option<String>);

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
    /// En tête de l'accueil (P4-T4b, F-BULLETIN-2).
    bulletins: Vec<Shown>,
    write: Option<String>,
}

/// `GET /{lang}`.
pub(crate) async fn home(
    State(state): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    path: Result<Path<String>, PathRejection>,
) -> Response {
    let lang = path.map(|Path(lang)| lang).unwrap_or_default();
    let mut res = answer(&state, &headers, peer, &lang, list(&state, &lang, None)).await;
    // Un bulletin se voit en moins de 60 s : mémoire du serveur (`HELP_LISTS_KEPT`) puis celle du navigateur.
    if res.status().is_success() || res.status() == StatusCode::NOT_MODIFIED {
        res.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static("public, max-age=30"));
    }
    res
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

async fn list(state: &AppState, lang: &str, collection: Option<&str>) -> Result<Tagged, StatusCode> {
    let locale = language(lang)?;
    let collection = collection.map(segment).transpose()?;
    let list = List::Shelves(locale, collection.clone());
    if let Some(page) = fresh(state, &list) {
        return Ok(page);
    }
    let (now, only) = (state.clock.now(), collection.clone());
    let found = state.help.read(&state.pool, move |conn| {
        Box::pin(async move {
            let mut shelves = shelf::list(conn, locale, only.as_ref(), now).await.map_err(|e| e.to_string())?;
            let served = match only {
                None => served_or_none(conn, now).await,
                Some(_) => Vec::new(),
            };
            // Un bulletin seul ouvre aussi la page : elle mène aux langues qui ont des articles (P1-T22za). `list` ne les donne que s'il y en a ici.
            if !served.is_empty() {
                shelves.languages = shelf::languages(conn, now).await.map_err(|e| e.to_string())?;
                if !shelves.languages.is_empty() {
                    shelves.languages.insert(locale);
                }
            }
            Ok::<_, String>((shelves, served))
        })
    });
    let (found, served) = found.await?;
    // Sans article, un bulletin n'ouvre que les langues proposées : sinon toute adresse de deux lettres répondrait.
    if found.shelves.is_empty() && (served.is_empty() || known_language(lang).is_none()) {
        return Err(StatusCode::NOT_FOUND);
    }
    keep(state, list, now, move |state| list_page(state, locale, collection.as_ref(), found, served)).await
}

/// Illisibles, les bulletins manquent à la page, qui reste servie.
async fn served_or_none(conn: &mut PgConnection, now: Timestamp) -> Vec<Bulletin> {
    bulletins::served(conn, now).await.unwrap_or_else(|error| {
        tracing::error!(%error, "bulletins illisibles");
        Vec::new()
    })
}

/// Ce que l'accueil du cadre lit en base (P3-T5) : la langue a-t-elle un article en ligne à chercher (jamais si le centre
/// d'aide est éteint), et les bulletins servis, montrés même alors.
pub(crate) async fn for_widget(
    state: &AppState,
    locale: Locale,
    now: Timestamp,
) -> Result<(bool, Vec<Shown>), StatusCode> {
    let help = state.help_center() != HelpCenter::Off;
    let found = state.help.read(&state.pool, move |conn| {
        Box::pin(async move {
            let search =
                help && !shelf::list(conn, locale, None, now).await.map_err(|e| e.to_string())?.shelves.is_empty();
            Ok::<_, String>((search, served_or_none(conn, now).await))
        })
    });
    let (search, served) = found.await?;
    Ok((search, served.iter().filter_map(|b| in_language(b, locale)).collect()))
}

fn list_page(
    state: &AppState,
    locale: Locale,
    collection: Option<&ArticleSlug>,
    found: shelf::Shelves,
    served: Vec<Bulletin>,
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
    let tr = state.i18n.of_address(locale.as_str());
    let page = ListPage {
        write: write_to_team(state, &tr),
        tr,
        lang: locale.to_string(),
        dir: dir(locale),
        noindex: state.help_center() != HelpCenter::Public,
        origin: state.settings.public_origin.as_str(),
        path: path(locale),
        languages: in_order(found.languages.into_iter().map(|locale| Other::new(locale, path(locale))).collect()),
        single: collection.is_some(),
        shelves: shelves.collect(),
        bulletins: served.iter().filter_map(|b| in_language(b, locale)).collect(),
    };
    page.render().map_err(|error| failed(&error))
}

pub(crate) fn shelf_path(locale: Locale, collection: &ArticleSlug) -> String {
    format!("/{locale}/{}", collection.as_str())
}

/// Le texte dans la langue de la page, sinon le français, sinon le premier.
fn in_language(bulletin: &Bulletin, wanted: Locale) -> Option<Shown> {
    let find = |code: &str| bulletin.texts.iter().find(|(lang, _)| lang.as_str() == code);
    let (lang, text) = find(wanted.as_str()).or_else(|| find("fr")).or_else(|| bulletin.texts.first())?;
    let workaround = text.workaround.as_ref().map(|w| w.as_str().to_owned());
    Some((*lang, dir(*lang), title_text(&text.title), text.message.as_str().to_owned(), workaround))
}

fn title_text(title: &domain::article::ArticleTitle) -> String {
    title.as_str().to_owned()
}
