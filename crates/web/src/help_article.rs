//! Écriture d'un article du centre d'aide (P4-T1f, SPEC F-KB-1 et F-KB-2) : `/kb/new` crée un brouillon, `/kb/{id}` montre
//! et enregistre la copie de travail d'une langue. Un enregistrement part de la révision lue : si quelqu'un a écrit
//! entre-temps, il est refusé, et le texte en vigueur est montré. Un refus d'une autre nature garde la révision lue, pour que
//! le conflit soit encore vu au renvoi. La réponse ne remplace jamais le champ : curseur, annulation et aperçu restent.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::article::{ArticleBody, ArticleError, ArticleSlug, ArticleState, ArticleText, ArticleTitle};
use domain::locale::Locale;
use domain::{ArticleId, CollectionId, Version};
use store::article_shelf;
use store::articles::{self, Article, ArticlesError, Link, NewArticle, Place};

use crate::admin_tags::field;
use crate::conversation_page::{LANGUAGES, known_language};
use crate::help_center::{Editor, Titled, collection_title, internal, note_key, state_key};
use crate::help_info::{self, InfoForm};
use crate::help_steps::{Steps, offered};
use crate::inbox::Nav;
use crate::response_list::language_name;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

/// Statut, champ en cause (vide : toute la page) et message, en clés de traduction.
pub(crate) type Refusal = (StatusCode, &'static str, &'static str);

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
    /// Le geste qui vient d'être fait, en clé de traduction.
    said: Option<&'static str>,
    a: Opened,
    info: InfoForm,
    draft: Saved,
    dir: &'static str,
}

/// Réponse à un enregistrement : le message, et ce qui change autour du champ (`hx-swap-oob`), jamais le champ.
#[derive(Template)]
#[template(path = "help_saved.html")]
struct SavedFragment<'a> {
    tr: i18n::Tr<'a>,
    a: Opened,
    dir: &'static str,
    error: Option<Refusal>,
    /// Texte en vigueur, face à une saisie refusée pour conflit.
    current: Option<Saved>,
}

/// Un article ouvert, hors de son texte.
pub(crate) struct Opened {
    pub(crate) id: String,
    pub(crate) lang: String,
    pub(crate) heading: String,
    pub(crate) collection: Option<Titled>,
    pub(crate) slug: String,
    pub(crate) language: String,
    pub(crate) state: &'static str,
    pub(crate) note: Option<&'static str>,
    pub(crate) archived: bool,
    pub(crate) expected: u64,
    /// Enregistrer ramène l'article au brouillon.
    pub(crate) leaves_state: bool,
    pub(crate) steps: Steps,
}

/// Titre et texte d'un article, et sa langue.
struct Saved {
    lang: String,
    title: String,
    body: String,
}

/// Sens d'écriture d'une langue ; `auto` tant qu'elle n'est pas choisie.
fn direction(lang: &str) -> &'static str {
    match Locale::parse(lang) {
        Ok(locale) if locale.is_rtl() => "rtl",
        Ok(_) => "ltr",
        Err(_) => "auto",
    }
}

pub(crate) fn invalid(field: &'static str, key: &'static str) -> Refusal {
    (StatusCode::UNPROCESSABLE_ENTITY, field, key)
}

/// Clé du message d'un texte refusé.
pub(crate) fn body_error(error: ArticleError) -> Refusal {
    let key = match error {
        ArticleError::EmptyBody => "kb-error-empty",
        ArticleError::TooLong => "kb-error-long",
        _ => "kb-error-chars",
    };
    invalid("kb-field-body", key)
}

pub(crate) fn text(title: &str, body: &str) -> Result<ArticleText, Refusal> {
    let title = ArticleTitle::parse(title).map_err(|_| invalid("kb-field-title", "kb-error-title"))?;
    let body = ArticleBody::parse(body).map_err(body_error)?;
    Ok(ArticleText { title, body })
}

/// Le geste refusé : il dit quelle adresse est prise, et quel droit manque.
#[derive(Clone, Copy)]
enum Gesture {
    Write,
    Collect,
}

/// Ce qu'un refus de la base dit à la personne ; `None` : une panne.
fn refusal(gesture: Gesture, error: &ArticlesError) -> Option<Refusal> {
    let (slug, denied) = match gesture {
        Gesture::Write => ("kb-field-slug", "kb-error-denied-write"),
        Gesture::Collect => ("kb-collection-slug", "kb-error-denied-publish"),
    };
    Some(match error {
        ArticlesError::UnknownCollection => invalid("kb-field-collection", "kb-error-collection"),
        ArticlesError::SlugTaken => (StatusCode::CONFLICT, slug, "kb-error-slug-taken"),
        ArticlesError::Conflict => (StatusCode::CONFLICT, "", "kb-error-conflict"),
        ArticlesError::Refused(ArticleError::State) => (StatusCode::CONFLICT, "", "kb-error-archived"),
        ArticlesError::Busy => (StatusCode::CONFLICT, "", "kb-error-busy"),
        ArticlesError::TooMany => (StatusCode::CONFLICT, "", "kb-error-full"),
        ArticlesError::Denied => (StatusCode::FORBIDDEN, "", denied),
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
pub(crate) fn with_status(mut res: Response, error: Option<Refusal>) -> Response {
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
        Err(error) => match refusal(Gesture::Write, &error) {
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
        Err(error) => match refusal(Gesture::Collect, &error) {
            Some(refused) => show_new(&state, &headers, &editor, Some(refused), draft).await,
            None => internal(&error),
        },
    }
}

/// L'article, et les collections pour nommer la sienne.
pub(crate) async fn open(
    state: &AppState,
    id: ArticleId,
) -> Result<(Article, Vec<article_shelf::Collection>), ArticlesError> {
    let mut conn = state.pool.acquire().await?;
    let article = articles::get(&mut conn, id).await?;
    Ok((article, article_shelf::readable_collections(&mut conn).await?))
}

pub(crate) fn failed(error: &ArticlesError) -> Response {
    match error {
        ArticlesError::UnknownArticle => StatusCode::NOT_FOUND.into_response(),
        error => internal(error),
    }
}

pub(crate) fn opened(
    tr: &i18n::Tr<'_>,
    editor: &Editor,
    id: ArticleId,
    article: &Article,
    collections: &[article_shelf::Collection],
    expected: Version,
) -> Opened {
    let lang = article.locale.as_str();
    let collection = collections.iter().find(|c| c.id == article.collection);
    Opened {
        id: id.as_uuid().hyphenated().to_string(),
        lang: lang.to_owned(),
        heading: article.text.title.as_str().to_owned(),
        collection: collection.and_then(|c| collection_title(tr, c)),
        slug: article.slug.as_str().to_owned(),
        language: language_name(tr, lang),
        state: state_key(article.state),
        note: note_key(article.state, article.link),
        archived: article.state == ArticleState::Archived,
        expected: expected.get(),
        leaves_state: !matches!(article.state, ArticleState::Draft { .. }),
        steps: offered(article.state, editor.publish.is_some()),
    }
}

fn stored(article: &Article) -> Saved {
    Saved {
        lang: article.locale.as_str().to_owned(),
        title: article.text.title.as_str().to_owned(),
        body: article.text.body.as_str().to_owned(),
    }
}

pub(crate) async fn page(
    State(state): State<AppState>,
    editor: Editor,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let Ok(id) = ArticleId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    show(&state, &headers, &editor, id, None).await
}

pub(crate) async fn show(
    state: &AppState,
    headers: &HeaderMap,
    editor: &Editor,
    id: ArticleId,
    said: Option<&'static str>,
) -> Response {
    let (article, collections) = match open(state, id).await {
        Ok(read) => read,
        Err(error) => return failed(&error),
    };
    with_nav(state, headers, &editor.principal, "/kb", |tr, csrf_token, nav| {
        let a = opened(&tr, editor, id, &article, &collections, article.revision);
        let info = help_info::form(&tr, &article, &collections);
        let draft = stored(&article);
        let dir = direction(&draft.lang);
        render(&ArticlePage { nav, csrf_token, writer: editor.edit.agent().to_string(), said, a, info, draft, dir, tr })
    })
    .await
}

/// Ce que l'enregistrement a donné ; `expected` : la révision que portait la saisie.
async fn answer(
    state: &AppState,
    headers: &HeaderMap,
    editor: &Editor,
    id: ArticleId,
    expected: Version,
    error: Option<Refusal>,
) -> Response {
    let (article, collections) = match open(state, id).await {
        Ok(read) => read,
        Err(error) => return failed(&error),
    };
    let conflict = error.is_some_and(|(.., key)| key == "kb-error-conflict");
    // Conflit : le texte en vigueur est montré, un second enregistrement le remplace en connaissance de cause.
    let expected = if conflict || error.is_none() { article.revision } else { expected };
    let tr = state.i18n.negotiate(headers);
    let a = opened(&tr, editor, id, &article, &collections, expected);
    let current = conflict.then(|| stored(&article));
    let dir = direction(&a.lang);
    with_status(no_store(render(&SavedFragment { a, dir, error, current, tr })), error)
}

/// La révision lue, que porte chaque geste.
pub(crate) fn expected_in(form: &[u8]) -> Option<Version> {
    Version::new(field(form, "expected").parse().ok()?).ok()
}

pub(crate) async fn revise(
    State(state): State<AppState>,
    editor: Editor,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: Bytes,
) -> Response {
    let Ok(id) = ArticleId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(expected) = expected_in(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    let text = match text(&field(&form, "title"), &field(&form, "body")) {
        Ok(text) => text,
        Err(why) => return answer(&state, &headers, &editor, id, expected, Some(why)).await,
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
        Ok(_) => answer(&state, &headers, &editor, id, expected, None).await,
        Err(error) => match refusal(Gesture::Write, &error) {
            Some(why) => answer(&state, &headers, &editor, id, expected, Some(why)).await,
            None => failed(&error),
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
            (ArticlesError::Denied, 403, Some("kb-error-denied-write")),
            (ArticlesError::Corrupt, 0, None),
            (ArticlesError::Source, 0, None),
            (ArticlesError::Database { code: None }, 0, None),
        ] {
            let said = refusal(Gesture::Write, &error);
            assert_eq!(said.map(|(status, ..)| status.as_u16()), key.map(|_| status), "{error}");
            assert_eq!(said.map(|(.., key)| key), key, "{error}");
        }
        // Le même refus, dit pour une collection.
        let (slug, denied) = (ArticlesError::SlugTaken, ArticlesError::Denied);
        assert_eq!(refusal(Gesture::Write, &slug).map(|(_, field, _)| field), Some("kb-field-slug"));
        assert_eq!(refusal(Gesture::Collect, &slug).map(|(_, field, _)| field), Some("kb-collection-slug"));
        assert_eq!(refusal(Gesture::Collect, &denied).map(|(.., key)| key), Some("kb-error-denied-publish"));
    }
}
