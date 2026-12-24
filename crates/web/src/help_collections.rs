//! Page `/kb/collections` (P4-T1f2c, SPEC F-KB-2) : créer, renommer par langue et ranger les collections du centre d'aide.
//! Réservée à qui peut publier (D14) : un titre de collection est public sans relecture. 403 sans ce droit.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::article::{ArticleError, ArticleSlug, ArticleTitle};
use domain::authz::CanPublishHelpCenter;
use domain::locale::Locale;
use domain::{CollectionId, Version, limits};
use store::article_shelf::{self, Collection};
use store::articles::{self, ArticlesError};

use crate::admin_tags::field;
use crate::conversation_page::{LANGUAGES, known_language};
use crate::help_article::{Refusal, direction, expected_in, invalid, with_status};
use crate::help_center::{Editor, Titled, collection_title, internal};
use crate::inbox::Nav;
use crate::response_list::language_name;
use crate::{AppState, assets, i18n, render, with_nav};

/// Le titre d'une collection dans une langue, vide s'il n'y en a pas.
struct Name {
    code: &'static str,
    dir: &'static str,
    language: String,
    title: String,
    /// Le titre refusé.
    wrong: bool,
}

struct Row {
    id: String,
    name: Titled,
    slug: String,
    revision: u64,
    names: Vec<Name>,
    /// Titres refusés : le formulaire reste ouvert sur la saisie.
    open: bool,
    /// Titres en vigueur (langue, code, titre), face à une saisie refusée parce qu'ils ont changé.
    current: Vec<(String, String, String)>,
    /// Bouton qui reprend le focus après un déplacement.
    focus: Option<Way>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Up,
    Down,
}

/// Ce que la page dit de la dernière demande.
#[derive(Default)]
struct Said {
    done: Option<&'static str>,
    error: Option<Refusal>,
    /// Saisie d'une création refusée : titre, adresse.
    draft: (String, String),
    /// Saisie d'un renommage refusé.
    typed: Option<(CollectionId, Vec<(&'static str, String)>)>,
    /// Langue du titre refusé.
    language: Option<&'static str>,
    moved: Option<(CollectionId, Way)>,
}

impl Said {
    /// Ce champ est celui qui est refusé.
    fn wrong(&self, field: &str) -> bool {
        self.error.is_some_and(|(_, wrong, _)| wrong == field)
    }
}

#[derive(Template)]
#[template(path = "help_collections.html")]
struct CollectionsPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    rows: Vec<Row>,
    /// L'ordre affiché, que chaque déplacement renvoie.
    order: String,
    said: Said,
}

fn refusal(error: &ArticlesError) -> Option<Refusal> {
    Some(match error {
        ArticlesError::SlugTaken => (StatusCode::CONFLICT, "kb-collection-slug", "kb-error-slug-taken"),
        ArticlesError::Conflict => (StatusCode::CONFLICT, "", "kb-collections-conflict"),
        ArticlesError::Busy => (StatusCode::CONFLICT, "", "kb-error-busy"),
        ArticlesError::TooMany => (StatusCode::CONFLICT, "", "kb-error-full"),
        ArticlesError::Denied => (StatusCode::FORBIDDEN, "", "kb-error-denied-publish"),
        ArticlesError::Refused(ArticleError::Title) => invalid("kb-field-title", "kb-error-title"),
        _ => return None,
    })
}

/// Après un déplacement, le même bouton garde le focus ; arrivé au bout, l'autre.
fn focus(way: Way, at: usize, count: usize) -> Way {
    match way {
        Way::Up if at == 0 => Way::Down,
        Way::Down if at + 1 >= count => Way::Up,
        way => way,
    }
}

fn row(tr: &i18n::Tr<'_>, said: &Said, collection: &Collection, at: usize, count: usize) -> Option<Row> {
    let typed = said.typed.as_ref().filter(|(id, _)| *id == collection.id).map(|(_, titles)| titles);
    let title = |code: &str| match typed {
        Some(typed) => typed.iter().find(|(lang, _)| *lang == code).map(|(_, title)| title.clone()),
        None => collection.titles.iter().find(|(lang, _)| lang.as_str() == code).map(|(_, t)| t.as_str().to_owned()),
    };
    let name = |(code, _): (&'static str, &'static str)| Name {
        code,
        dir: direction(code),
        language: language_name(tr, code),
        title: title(code).unwrap_or_default(),
        wrong: typed.is_some() && said.language == Some(code),
    };
    let changed = typed.is_some() && said.error.is_some_and(|(.., key)| key == "kb-titles-conflict");
    let stored = |(lang, title): &(Locale, ArticleTitle)| {
        (language_name(tr, lang.as_str()), lang.as_str().to_owned(), title.as_str().to_owned())
    };
    Some(Row {
        id: collection.id.as_uuid().to_string(),
        name: collection_title(tr, collection)?,
        slug: collection.slug.as_str().to_owned(),
        revision: collection.revision.get(),
        names: LANGUAGES.into_iter().map(name).collect(),
        open: typed.is_some(),
        current: if changed { collection.titles.iter().map(stored).collect() } else { Vec::new() },
        focus: said.moved.filter(|(id, _)| *id == collection.id).map(|(_, way)| focus(way, at, count)),
    })
}

async fn read(state: &AppState) -> Result<Vec<Collection>, ArticlesError> {
    let mut conn = state.pool.acquire().await?;
    article_shelf::collections(&mut conn).await
}

async fn show(state: &AppState, headers: &HeaderMap, editor: &Editor, said: Said) -> Response {
    let collections = match read(state).await {
        Ok(read) => read,
        Err(error) => return internal(&error),
    };
    let refused = said.error;
    let page = with_nav(state, headers, &editor.principal, "/kb", |tr, csrf_token, nav| {
        let count = collections.len();
        let rows = collections.iter().enumerate().filter_map(|(at, c)| row(&tr, &said, c, at, count)).collect();
        let ids: Vec<String> = collections.iter().map(|c| c.id.as_uuid().to_string()).collect();
        render(&CollectionsPage { tr, nav, csrf_token, rows, order: ids.join(" "), said })
    });
    with_status(page.await, refused)
}

/// La page après une écriture ; un refus garde `said` (la saisie), une panne n'a pas de page.
async fn after<T>(
    state: &AppState,
    headers: &HeaderMap,
    editor: &Editor,
    done: Result<T, ArticlesError>,
    (good, bad): (Said, Said),
) -> Response {
    let said = match done {
        Ok(_) => good,
        Err(error) => match refusal(&error) {
            // Des titres saisis ici : ce sont ceux de cette collection qui ont changé, et la saisie reste.
            Some((status, field, "kb-collections-conflict")) if bad.typed.is_some() => {
                Said { error: Some((status, field, "kb-titles-conflict")), ..bad }
            }
            Some(why) => Said { error: Some(why), ..bad },
            None => return internal(&error),
        },
    };
    show(state, headers, editor, said).await
}

pub(crate) async fn page(State(state): State<AppState>, editor: Editor, headers: HeaderMap) -> Response {
    if editor.publish.is_none() {
        return StatusCode::FORBIDDEN.into_response();
    }
    show(&state, &headers, &editor, Said::default()).await
}

/// Crée une collection au titre français ; les autres langues s'ajoutent ensuite.
pub(crate) async fn create(State(state): State<AppState>, editor: Editor, headers: HeaderMap, form: Bytes) -> Response {
    let Some(publish) = &editor.publish else { return StatusCode::FORBIDDEN.into_response() };
    let draft = (field(&form, "title"), field(&form, "slug"));
    let parse = || {
        let title = ArticleTitle::parse(&draft.0).map_err(|_| invalid("kb-collection-title", "kb-error-title"))?;
        let slug = ArticleSlug::parse(&draft.1).map_err(|_| invalid("kb-collection-slug", "kb-error-slug"))?;
        let french = Locale::parse("fr").map_err(|_| invalid("", "kb-error-lang"))?;
        Ok((slug, [(french, title)]))
    };
    let (slug, titles) = match parse() {
        Ok(parsed) => parsed,
        Err(why) => {
            return show(&state, &headers, &editor, Said { error: Some(why), draft, ..Said::default() }).await;
        }
    };
    let write = async {
        let mut conn = state.pool.acquire().await?;
        articles::create_collection(&mut conn, publish, &slug, &titles, state.clock.now()).await
    };
    let good = Said { done: Some("kb-collection-created"), ..Said::default() };
    after(&state, &headers, &editor, write.await, (good, Said { draft, ..Said::default() })).await
}

/// Les titres saisis, un champ par langue ; un titre vide retire la langue. Refus : la langue en cause, ou aucune s'il n'en
/// reste pas une seule.
fn titles(typed: &[(&'static str, String)]) -> Result<Vec<(Locale, ArticleTitle)>, Option<&'static str>> {
    let mut titles = Vec::new();
    for (code, title) in typed.iter().filter(|(_, title)| !title.trim().is_empty()) {
        titles.push(Locale::parse(code).ok().zip(ArticleTitle::parse(title).ok()).ok_or(Some(*code))?);
    }
    if titles.is_empty() { Err(None) } else { Ok(titles) }
}

async fn renamed(
    state: &AppState,
    publish: &CanPublishHelpCenter,
    (id, expected): (CollectionId, Version),
    mut titles: Vec<(Locale, ArticleTitle)>,
) -> Result<Version, ArticlesError> {
    let known = read(state).await?.into_iter().find(|c| c.id == id).ok_or(ArticlesError::Conflict)?;
    // Une langue que cet écran ne propose pas garde son titre.
    titles.extend(known.titles.into_iter().filter(|(lang, _)| known_language(lang.as_str()).is_none()));
    let mut conn = state.pool.acquire().await?;
    article_shelf::rename_collection(&mut conn, publish, (id, expected), &titles, state.clock.now()).await
}

pub(crate) async fn rename(
    State(state): State<AppState>,
    editor: Editor,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: Bytes,
) -> Response {
    let Some(publish) = &editor.publish else { return StatusCode::FORBIDDEN.into_response() };
    let Ok(id) = CollectionId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(expected) = expected_in(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    let fields = url::form_urlencoded::parse(&form).take(limits::ARTICLE_LANGUAGES_MAX);
    let typed: Vec<(&'static str, String)> = fields
        .filter_map(|(name, title)| {
            let (code, _) = known_language(name.strip_prefix("title-")?)?;
            Some((code, title.into_owned()))
        })
        .collect();
    let titles = match titles(&typed) {
        Ok(titles) => titles,
        Err(language) => {
            let error = Some(invalid("kb-field-title", "kb-error-title"));
            let said = Said { error, language, typed: Some((id, typed)), ..Said::default() };
            return show(&state, &headers, &editor, said).await;
        }
    };
    let done = renamed(&state, publish, (id, expected), titles).await;
    let good = Said { done: Some("kb-collection-renamed"), ..Said::default() };
    let bad = Said { typed: Some((id, typed)), ..Said::default() };
    after(&state, &headers, &editor, done, (good, bad)).await
}

/// L'ordre une fois `id` monté ou descendu d'une place ; au bout, l'ordre ne change pas ; `None` si `id` n'y est pas.
fn shifted(order: &[CollectionId], id: CollectionId, way: Way) -> Option<Vec<CollectionId>> {
    let at = order.iter().position(|known| *known == id)?;
    let to = match way {
        Way::Up => at.saturating_sub(1),
        Way::Down => (at + 1).min(order.len() - 1),
    };
    let mut order = order.to_vec();
    order.swap(at, to);
    Some(order)
}

pub(crate) async fn shift(
    State(state): State<AppState>,
    editor: Editor,
    headers: HeaderMap,
    Path((id, way)): Path<(String, String)>,
    form: Bytes,
) -> Response {
    let Some(publish) = &editor.publish else { return StatusCode::FORBIDDEN.into_response() };
    let way = match way.as_str() {
        "up" => Way::Up,
        "down" => Way::Down,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let Ok(id) = CollectionId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    // L'ordre que la page montre : la base le compare au sien.
    let Ok(seen) = field(&form, "order").split_whitespace().map(CollectionId::parse).collect::<Result<Vec<_>, _>>()
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let write = async {
        let order = shifted(&seen, id, way).ok_or(ArticlesError::Conflict)?;
        let mut conn = state.pool.acquire().await?;
        article_shelf::order_collections(&mut conn, publish, (&seen, &order), state.clock.now()).await
    };
    let good = Said { moved: Some((id, way)), ..Said::default() };
    after(&state, &headers, &editor, write.await, (good, Said::default())).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ac_p4_t1f_collection_moves_one_place() -> Result<(), domain::IdError> {
        let id = |n: u8| CollectionId::parse(&format!("01900000-0000-7000-8000-00000000000{n}"));
        let (a, b, c) = (id(1)?, id(2)?, id(3)?);
        for (moved, way, expected) in [
            (a, Way::Up, [a, b, c]),
            (b, Way::Up, [b, a, c]),
            (c, Way::Up, [a, c, b]),
            (a, Way::Down, [b, a, c]),
            (b, Way::Down, [a, c, b]),
            (c, Way::Down, [a, b, c]),
        ] {
            assert_eq!(shifted(&[a, b, c], moved, way).as_deref(), Some(&expected[..]));
        }
        assert_eq!(shifted(&[a, b], c, Way::Up), None);
        for (way, at, kept) in [
            (Way::Up, 0, false),
            (Way::Up, 1, true),
            (Way::Up, 2, true),
            (Way::Down, 0, true),
            (Way::Down, 1, true),
            (Way::Down, 2, false),
        ] {
            assert_eq!(focus(way, at, 3) == way, kept, "place {at}");
        }
        Ok(())
    }

    /// Chaque refus de la base a son statut et ses mots ; une panne n'en a pas.
    #[test]
    fn ac_p4_t1f_collection_refusals_are_said() {
        for (error, said) in [
            (ArticlesError::SlugTaken, Some((409, "kb-error-slug-taken"))),
            (ArticlesError::Conflict, Some((409, "kb-collections-conflict"))),
            (ArticlesError::Busy, Some((409, "kb-error-busy"))),
            (ArticlesError::TooMany, Some((409, "kb-error-full"))),
            (ArticlesError::Denied, Some((403, "kb-error-denied-publish"))),
            (ArticlesError::Refused(ArticleError::Title), Some((422, "kb-error-title"))),
            (ArticlesError::Refused(ArticleError::State), None),
            (ArticlesError::Corrupt, None),
        ] {
            assert_eq!(refusal(&error).map(|(status, _, key)| (status.as_u16(), key)), said, "{error}");
        }
    }
}
