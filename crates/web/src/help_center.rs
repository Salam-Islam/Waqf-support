//! Page `/kb` (P4-T1f, SPEC F-KB-2 et F-KB-4) : les articles du centre d'aide, par collection, une ligne par article et
//! chaque langue avec son état en mots. Réservée à qui peut écrire le centre d'aide (D13) ; 404 sans ce droit.

use askama::Template;
use axum::extract::{FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::ArticleId;
use domain::article::{ArticleState, ArticleTitle, review_due};
use domain::authz::{
    CanEditHelpCenter, CanPublishHelpCenter, Principal, can_edit_help_center, can_publish_help_center,
};
use domain::locale::Locale;
use domain::timestamp::Timestamp;
use store::article_shelf::{self, Collection, Listed, Listing};
use store::articles::{ArticlesError, Freshness, Link};

use crate::inbox::Nav;
use crate::response_list::language_name;
use crate::session::{Background, Signed};
use crate::{AppState, assets, i18n, render, with_nav};

/// Droit d'écrire le centre d'aide (D13), et peut-être de le publier (D14) ; extrait après la session (`Signed`).
pub(crate) struct Editor {
    pub(crate) edit: CanEditHelpCenter,
    pub(crate) publish: Option<CanPublishHelpCenter>,
    pub(crate) principal: Principal,
}

impl FromRequestParts<AppState> for Editor {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let Signed { principal, .. } = Signed::from_request_parts(parts, state).await?;
        let edit = can_edit_help_center(&principal).map_err(|_| StatusCode::NOT_FOUND.into_response())?;
        Ok(Self { edit, publish: can_publish_help_center(&principal).ok(), principal })
    }
}

/// Droit d'écrire le centre d'aide (D13), pour une lecture que la page fait seule : elle ne repousse pas la fin de session.
pub(crate) struct BackgroundEditor(pub(crate) CanEditHelpCenter);

impl FromRequestParts<AppState> for BackgroundEditor {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let Background(Signed { principal, .. }) = Background::from_request_parts(parts, state).await?;
        can_edit_help_center(&principal).map(Self).map_err(|_| StatusCode::NOT_FOUND.into_response())
    }
}

/// Un titre et sa langue.
pub(crate) struct Titled {
    pub(crate) lang: String,
    pub(crate) title: String,
}

/// Une langue d'un article ; `state` et `note` : clés de traduction.
pub(crate) struct PageRow {
    pub(crate) id: String,
    pub(crate) language: String,
    pub(crate) state: &'static str,
    pub(crate) note: Option<&'static str>,
    /// En ligne et à relire (P4-T5) : marqué sur la liste seulement.
    pub(crate) review: bool,
}

struct Line {
    name: Titled,
    pages: Vec<PageRow>,
}

struct Shelf {
    name: Titled,
    lines: Vec<Line>,
}

#[derive(Template)]
#[template(path = "help_center.html")]
struct ListPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    shelves: Vec<Shelf>,
    may_collect: bool,
    /// Pages à relire et traductions à mettre à jour parmi celles montrées.
    to_review: usize,
    late: usize,
    /// Lignes que la base ne rend pas lisibles, à dire.
    unreadable: usize,
}

pub(crate) fn internal(error: &dyn std::fmt::Display) -> Response {
    tracing::error!(%error, "centre d'aide : erreur");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

/// Le titre dans la langue de l'agent, sinon le premier.
pub(crate) fn title_in<'t>(
    tr: &i18n::Tr<'_>,
    titles: impl Iterator<Item = (&'t Locale, &'t ArticleTitle)> + Clone,
) -> Option<Titled> {
    let own = titles.clone().find(|(lang, _)| lang.as_str() == tr.lang());
    let (lang, title) = own.or_else(|| titles.clone().next())?;
    Some(Titled { lang: lang.as_str().to_owned(), title: title.as_str().to_owned() })
}

pub(crate) fn collection_title(tr: &i18n::Tr<'_>, collection: &Collection) -> Option<Titled> {
    title_in(tr, collection.titles.iter().map(|(lang, title)| (lang, title)))
}

/// Clé de traduction de l'état.
pub(crate) fn state_key(state: ArticleState) -> &'static str {
    match state {
        ArticleState::Draft { live: None } => "kb-state-draft",
        ArticleState::Draft { live: Some(_) } => "kb-state-live-draft",
        ArticleState::Review { live: None } => "kb-state-review",
        ArticleState::Review { live: Some(_) } => "kb-state-live-review",
        ArticleState::Published { .. } => "kb-state-live",
        ArticleState::Archived => "kb-state-archived",
    }
}

/// Ce qu'une traduction demande, en clé de traduction ; archivée, elle ne demande rien.
pub(crate) fn note_key(state: ArticleState, link: Link) -> Option<&'static str> {
    match link {
        _ if state == ArticleState::Archived => None,
        Link::Translation { freshness: Freshness::Late, .. } => Some("kb-late"),
        // Changé aussi : la page de l'article le dit, avec les différences.
        Link::Translation { freshness: Freshness::OriginalWithdrawn | Freshness::LateAndWithdrawn, .. } => {
            Some("kb-withdrawn")
        }
        Link::Translation { freshness: Freshness::UpToDate, .. } | Link::Original => None,
    }
}

/// L'original du groupe.
fn original(article: &Listed) -> ArticleId {
    match article.link {
        Link::Original => article.id,
        Link::Translation { of, .. } => of,
    }
}

pub(crate) fn page_row(tr: &i18n::Tr<'_>, id: ArticleId, lang: &str, state: ArticleState, link: Link) -> PageRow {
    PageRow {
        id: id.as_uuid().hyphenated().to_string(),
        language: language_name(tr, lang),
        state: state_key(state),
        note: note_key(state, link),
        review: false,
    }
}

fn line(tr: &i18n::Tr<'_>, pages: &[&Listed], now: Timestamp) -> Option<Line> {
    let row = |page: &&Listed| PageRow {
        review: review_due(page.state, page.last_reviewed_at, now),
        ..page_row(tr, page.id, page.locale.as_str(), page.state, page.link)
    };
    let name = title_in(tr, pages.iter().map(|page| (&page.locale, &page.title)))?;
    Some(Line { name, pages: pages.iter().map(row).collect() })
}

/// Les collections qui ont un article lisible, dans leur ordre ; `articles` arrive groupé par article.
fn shelves(tr: &i18n::Tr<'_>, collections: &[Collection], articles: &[Listed], now: Timestamp) -> Vec<Shelf> {
    let shelf = |collection: &Collection| {
        let own: Vec<&Listed> = articles.iter().filter(|a| a.collection == collection.id).collect();
        let lines: Vec<Line> =
            own.chunk_by(|a, b| original(a) == original(b)).filter_map(|pages| line(tr, pages, now)).collect();
        Some(Shelf { name: collection_title(tr, collection)?, lines }).filter(|shelf| !shelf.lines.is_empty())
    };
    collections.iter().filter_map(shelf).collect()
}

pub(crate) async fn page(State(state): State<AppState>, editor: Editor, headers: HeaderMap) -> Response {
    let read = async {
        let mut conn = state.pool.acquire().await.map_err(ArticlesError::from)?;
        // Les articles d'abord : une collection créée entre les deux lectures ne manque alors à aucun d'eux.
        let listing = article_shelf::list(&mut conn).await?;
        Ok::<_, ArticlesError>((listing, article_shelf::readable_collections(&mut conn).await?))
    };
    let (Listing { articles, unreadable }, collections) = match read.await {
        Ok(read) => read,
        Err(error) => return internal(&error),
    };
    with_nav(&state, &headers, &editor.principal, "/kb", |tr, csrf_token, nav| {
        let shelves = shelves(&tr, &collections, &articles, state.clock.now());
        let pages = || shelves.iter().flat_map(|shelf| &shelf.lines).flat_map(|line| &line.pages);
        let to_review = pages().filter(|page| page.review).count();
        let late = pages().filter(|page| page.note == Some("kb-late")).count();
        // Un article dont la collection manque ou ne se lit pas n'a pas de place : il est compté, jamais tu.
        let placed: usize = shelves.iter().flat_map(|shelf| &shelf.lines).map(|line| line.pages.len()).sum();
        let unreadable = unreadable + articles.len().saturating_sub(placed);
        let may_collect = editor.publish.is_some();
        render(&ListPage { tr, nav, csrf_token, shelves, may_collect, to_review, late, unreadable })
    })
    .await
}
