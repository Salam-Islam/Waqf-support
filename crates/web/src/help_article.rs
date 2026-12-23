//! Écriture d'un article du centre d'aide (P4-T1f, SPEC F-KB-1 et F-KB-2) : `/kb/new` crée un brouillon, `/kb/{id}` montre
//! et enregistre la copie de travail d'une langue. Un enregistrement part de la révision lue : si quelqu'un a écrit
//! entre-temps, il est refusé, la saisie reste dans le champ, à côté du texte en vigueur. Un refus d'une autre nature
//! garde la révision lue, pour que le conflit soit encore vu au renvoi.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::article::{ArticleBody, ArticleError, ArticleSlug, ArticleState, ArticleText, ArticleTitle};
use domain::locale::Locale;
use domain::{ArticleId, CollectionId, Version};
use store::article_shelf;
use store::articles::{self, ArticlesError, Link, NewArticle, Place};

use crate::admin_tags::field;
use crate::conversation_page::{LANGUAGES, known_language};
use crate::help_center::{Editor, Titled, collection_title, internal, note_key, state_key};
use crate::inbox::Nav;
use crate::response_list::language_name;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

/// Statut, champ en cause (vide : toute la page) et message, en clés de traduction.
type Refusal = (StatusCode, &'static str, &'static str);

/// Saisie de `/kb/new`, réaffichée après un refus ; `shelf_*` : le formulaire de la première collection.
#[derive(Default)]
struct Draft {
    collection: String,
    lang: String,
    slug: String,
    title: String,
    body: String,
    shelf_title: String,
    shelf_slug: String,
}

#[derive(Template)]
#[template(path = "help_new.html")]
struct NewPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    /// Agent connecté : ses textes commencés, gardés dans l'onglet, ne reviennent que pour lui.
    writer: String,
    /// (identifiant, titre).
    collections: Vec<(String, Titled)>,
    /// (code, nom, sens d'écriture).
    languages: Vec<(&'static str, &'static str, &'static str)>,
    /// Peut créer la première collection (D14).
    may_collect: bool,
    error: Option<Refusal>,
    draft: Draft,
    dir: &'static str,
}

#[derive(Template)]
#[template(path = "help_article.html")]
struct ArticlePage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    writer: String,
    id: String,
    heading: String,
    collection: Option<Titled>,
    slug: String,
    language: String,
    state: &'static str,
    note: Option<&'static str>,
    archived: bool,
    draft: Saved,
    dir: &'static str,
    expected: u64,
    /// Texte en vigueur, face à une saisie refusée pour conflit, ou d'un article archivé.
    current: Option<Saved>,
    /// Enregistrer ramène l'article au brouillon.
    leaves_state: bool,
    saved: bool,
    error: Option<Refusal>,
}

/// Titre et texte d'un article, et sa langue.
struct Saved {
    lang: String,
    title: String,
    body: String,
}

/// Ce que la page d'un article dit de plus.
enum Shown {
    Plain,
    Saved,
    Refused { title: String, body: String, expected: Version, why: Refusal },
}

/// Sens d'écriture d'une langue ; `auto` tant qu'elle n'est pas choisie.
fn direction(lang: &str) -> &'static str {
    match Locale::parse(lang) {
        Ok(locale) if locale.is_rtl() => "rtl",
        Ok(_) => "ltr",
        Err(_) => "auto",
    }
}

fn invalid(field: &'static str, key: &'static str) -> Refusal {
    (StatusCode::UNPROCESSABLE_ENTITY, field, key)
}

/// Clé du message d'un texte refusé.
pub(crate) fn body_error(error: ArticleError) -> &'static str {
    match error {
        ArticleError::EmptyBody => "kb-error-empty",
        ArticleError::TooLong => "kb-error-long",
        _ => "kb-error-chars",
    }
}

fn text(title: &str, body: &str) -> Result<ArticleText, Refusal> {
    let title = ArticleTitle::parse(title).map_err(|_| invalid("kb-field-title", "kb-error-title"))?;
    let body = ArticleBody::parse(body).map_err(|error| invalid("kb-field-body", body_error(error)))?;
    Ok(ArticleText { title, body })
}

/// Ce qu'un refus de la base dit à la personne ; `None` : une panne.
fn refusal(error: &ArticlesError) -> Option<Refusal> {
    Some(match error {
        ArticlesError::UnknownCollection => invalid("kb-field-collection", "kb-error-collection"),
        ArticlesError::SlugTaken => (StatusCode::CONFLICT, "kb-field-slug", "kb-error-slug-taken"),
        ArticlesError::Conflict => (StatusCode::CONFLICT, "", "kb-error-conflict"),
        ArticlesError::Refused(ArticleError::State) => (StatusCode::CONFLICT, "", "kb-error-archived"),
        ArticlesError::Busy => (StatusCode::CONFLICT, "", "kb-error-busy"),
        ArticlesError::TooMany => (StatusCode::CONFLICT, "", "kb-error-full"),
        ArticlesError::Denied => (StatusCode::FORBIDDEN, "", "kb-error-denied"),
        _ => return None,
    })
}

fn redirect(to: &str) -> Response {
    match HeaderValue::from_str(to) {
        Ok(to) => no_store([("HX-Redirect", to)].into_response()),
        Err(error) => internal(&error),
    }
}

/// La page rendue, avec le statut du refus s'il y en a un.
fn with_status(mut res: Response, error: Option<Refusal>) -> Response {
    if let Some((status, ..)) = error.filter(|_| res.status().is_success()) {
        *res.status_mut() = status;
    }
    res
}

async fn show_new(
    state: &AppState,
    headers: &HeaderMap,
    editor: &Editor,
    error: Option<Refusal>,
    draft: Draft,
) -> Response {
    let read = async {
        let mut conn = state.pool.acquire().await.map_err(ArticlesError::from)?;
        article_shelf::collections(&mut conn).await
    };
    let collections = match read.await {
        Ok(read) => read,
        Err(error) => return internal(&error),
    };
    let page = with_nav(state, headers, &editor.principal, "/kb", |tr, csrf_token, nav| {
        let choice = |c: &article_shelf::Collection| Some((c.id.as_uuid().to_string(), collection_title(&tr, c)?));
        let collections = collections.iter().filter_map(choice).collect();
        render(&NewPage {
            nav,
            csrf_token,
            writer: editor.edit.agent().to_string(),
            collections,
            languages: LANGUAGES.into_iter().map(|(code, name)| (code, name, direction(code))).collect(),
            may_collect: editor.publish.is_some(),
            error,
            dir: direction(&draft.lang),
            draft,
            tr,
        })
    });
    with_status(page.await, error)
}

pub(crate) async fn new(State(state): State<AppState>, editor: Editor, headers: HeaderMap) -> Response {
    show_new(&state, &headers, &editor, None, Draft::default()).await
}

fn parse(draft: &Draft) -> Result<NewArticle, Refusal> {
    let collection =
        CollectionId::parse(&draft.collection).map_err(|_| invalid("kb-field-collection", "kb-error-collection"))?;
    let locale = known_language(&draft.lang).and_then(|(code, _)| Locale::parse(code).ok());
    Ok(NewArticle {
        place: Place::Original(collection),
        locale: locale.ok_or(invalid("kb-field-lang", "kb-error-lang"))?,
        slug: ArticleSlug::parse(&draft.slug).map_err(|_| invalid("kb-field-slug", "kb-error-slug"))?,
        text: text(&draft.title, &draft.body)?,
    })
}

pub(crate) async fn create(State(state): State<AppState>, editor: Editor, headers: HeaderMap, form: Bytes) -> Response {
    let mut draft = Draft {
        collection: field(&form, "collection"),
        lang: field(&form, "lang"),
        slug: field(&form, "slug"),
        title: field(&form, "title"),
        body: field(&form, "body"),
        ..Draft::default()
    };
    if known_language(&draft.lang).is_none() {
        draft.lang.clear();
    }
    let new = match parse(&draft) {
        Ok(new) => new,
        Err(refused) => return show_new(&state, &headers, &editor, Some(refused), draft).await,
    };
    let created = async {
        let mut conn = state.pool.acquire().await.map_err(ArticlesError::from)?;
        articles::create(&mut conn, &editor.edit, &new, state.clock.now()).await
    };
    match created.await {
        Ok(id) => redirect(&format!("/kb/{}", id.as_uuid().hyphenated())),
        Err(error) => match refusal(&error) {
            Some(refused) => show_new(&state, &headers, &editor, Some(refused), draft).await,
            None => internal(&error),
        },
    }
}

/// Crée une collection au titre français (D14, 403 sinon), puis revient à l'article.
pub(crate) async fn collect(
    State(state): State<AppState>,
    editor: Editor,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Some(publish) = &editor.publish else { return StatusCode::FORBIDDEN.into_response() };
    let draft = Draft { shelf_title: field(&form, "title"), shelf_slug: field(&form, "slug"), ..Draft::default() };
    let parsed = || {
        let title = ArticleTitle::parse(&draft.shelf_title);
        let title = title.map_err(|_| invalid("kb-collection-title", "kb-error-title"))?;
        let slug = ArticleSlug::parse(&draft.shelf_slug);
        let french = Locale::parse("fr").map_err(|_| invalid("", "kb-error-lang"))?;
        Ok((slug.map_err(|_| invalid("kb-collection-slug", "kb-error-slug"))?, [(french, title)]))
    };
    let (slug, titles) = match parsed() {
        Ok(parsed) => parsed,
        Err(refused) => return show_new(&state, &headers, &editor, Some(refused), draft).await,
    };
    let created = async {
        let mut conn = state.pool.acquire().await.map_err(ArticlesError::from)?;
        articles::create_collection(&mut conn, publish, &slug, &titles, state.clock.now()).await
    };
    match created.await {
        Ok(_) => redirect("/kb/new"),
        Err(error) => match refusal(&error) {
            Some(refused) => show_new(&state, &headers, &editor, Some(refused), draft).await,
            None => internal(&error),
        },
    }
}

async fn show(state: &AppState, headers: &HeaderMap, editor: &Editor, id: ArticleId, shown: Shown) -> Response {
    let read = async {
        let mut conn = state.pool.acquire().await.map_err(ArticlesError::from)?;
        Ok::<_, ArticlesError>((articles::get(&mut conn, id).await?, article_shelf::collections(&mut conn).await?))
    };
    let (article, collections) = match read.await {
        Ok(read) => read,
        Err(ArticlesError::UnknownArticle) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return internal(&error),
    };
    let archived = article.state == ArticleState::Archived;
    let lang = article.locale.as_str();
    let stored = || Saved {
        lang: lang.to_owned(),
        title: article.text.title.as_str().to_owned(),
        body: article.text.body.as_str().to_owned(),
    };
    let saved = matches!(shown, Shown::Saved);
    let (draft, expected, error) = match shown {
        Shown::Plain | Shown::Saved => (stored(), article.revision, None),
        Shown::Refused { title, body, expected, why } => {
            // Conflit : le texte en vigueur est montré, un second enregistrement le remplace en connaissance de cause.
            let expected = if why.2 == "kb-error-conflict" { article.revision } else { expected };
            (Saved { lang: lang.to_owned(), title, body }, expected, Some(why))
        }
    };
    let current = (archived || error.is_some_and(|(.., key)| key == "kb-error-conflict")).then(stored);
    let page = with_nav(state, headers, &editor.principal, "/kb", |tr, csrf_token, nav| {
        let collection = collections.iter().find(|c| c.id == article.collection);
        render(&ArticlePage {
            nav,
            csrf_token,
            writer: editor.edit.agent().to_string(),
            id: id.as_uuid().hyphenated().to_string(),
            heading: article.text.title.as_str().to_owned(),
            collection: collection.and_then(|c| collection_title(&tr, c)),
            slug: article.slug.as_str().to_owned(),
            language: language_name(&tr, lang),
            state: state_key(article.state),
            note: note_key(article.state, article.link),
            archived,
            draft,
            dir: direction(lang),
            expected: expected.get(),
            current,
            leaves_state: !matches!(article.state, ArticleState::Draft { .. }),
            saved,
            error,
            tr,
        })
    });
    with_status(page.await, error)
}

pub(crate) async fn page(
    State(state): State<AppState>,
    editor: Editor,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let Ok(id) = ArticleId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    show(&state, &headers, &editor, id, Shown::Plain).await
}

pub(crate) async fn revise(
    State(state): State<AppState>,
    editor: Editor,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: Bytes,
) -> Response {
    let Ok(id) = ArticleId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(expected) = field(&form, "expected").parse().ok().and_then(|n| Version::new(n).ok()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let (title, body) = (field(&form, "title"), field(&form, "body"));
    let parsed = text(&title, &body);
    let refused = |why| show(&state, &headers, &editor, id, Shown::Refused { title, body, expected, why });
    let text = match parsed {
        Ok(text) => text,
        Err(why) => return refused(why).await,
    };
    let done = async {
        let mut conn = state.pool.acquire().await.map_err(ArticlesError::from)?;
        // Une traduction garde la version de l'original qu'elle citait. Lue avant le verrou : si elle change
        // entre-temps, la révision a changé aussi et l'enregistrement est refusé.
        let source = match articles::get(&mut conn, id).await?.link {
            Link::Original => None,
            Link::Translation { source, .. } => Some(source),
        };
        articles::revise(&mut conn, &editor.edit, (id, expected), &text, source, state.clock.now()).await
    };
    match done.await {
        Ok(_) => show(&state, &headers, &editor, id, Shown::Saved).await,
        Err(ArticlesError::UnknownArticle) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => match refusal(&error) {
            Some(why) => refused(why).await,
            None => internal(&error),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Chaque refus de la base a son statut et ses mots ; une panne n'en a pas.
    #[test]
    fn ac_p4_t1f_store_refusals_are_said() {
        for (error, status, key) in [
            (ArticlesError::UnknownCollection, 422, Some("kb-error-collection")),
            (ArticlesError::SlugTaken, 409, Some("kb-error-slug-taken")),
            (ArticlesError::Conflict, 409, Some("kb-error-conflict")),
            (ArticlesError::Refused(ArticleError::State), 409, Some("kb-error-archived")),
            (ArticlesError::Busy, 409, Some("kb-error-busy")),
            (ArticlesError::TooMany, 409, Some("kb-error-full")),
            (ArticlesError::Denied, 403, Some("kb-error-denied")),
            (ArticlesError::Corrupt, 0, None),
            (ArticlesError::Source, 0, None),
            (ArticlesError::Database { code: None }, 0, None),
        ] {
            let said = refusal(&error);
            assert_eq!(said.map(|(status, ..)| status.as_u16()), key.map(|_| status), "{error}");
            assert_eq!(said.map(|(.., key)| key), key, "{error}");
        }
    }
}
