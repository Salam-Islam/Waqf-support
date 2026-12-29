//! Traductions d'un article (P4-T1f3a, SPEC F-KB-4) : les autres langues sur la page d'un article, l'original en lecture à
//! côté de la saisie, et `/kb/{id}/translate`, qui crée une traduction de l'original `{id}`. Une personne traduit la dernière
//! version publiée, celle qu'elle voit : le `store` la contrôle sous verrou. L'original n'est montré qu'en texte échappé ;
//! rien n'est traduit par une machine.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use domain::article::{ArticleSlug, ArticleState, ArticleVersion};
use domain::locale::Locale;
use domain::{ArticleId, limits};
use store::articles::{self, Article, ArticlesError, Freshness, Link, NewArticle, Place, Published};

use crate::conversation_page::{LANGUAGES, known_language};
use crate::help_article::{Draft, Refusal, direction, failed, field, invalid, redirect, refusal, text, with_status};
use crate::help_center::{Editor, PageRow, page_row};
use crate::help_history::parameter;
use crate::inbox::Nav;
use crate::response_list::language_name;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

/// (code, nom).
type Language = (&'static str, String);

/// Les autres langues d'un article, et celles où le traduire.
pub(crate) struct Languages {
    pub(crate) others: Vec<PageRow>,
    /// Vide : rien à proposer (original archivé ou jamais publié, ou toutes les langues sont là).
    pub(crate) missing: Vec<Language>,
    /// L'original, d'où part toute traduction.
    pub(crate) original: String,
    /// L'original n'a jamais été publié : le dire (clé de traduction), au lieu de proposer de le traduire.
    pub(crate) publish_first: Option<&'static str>,
}

/// La dernière version publiée de l'original, montrée à côté de la saisie.
pub(crate) struct Original {
    pub(crate) id: String,
    pub(crate) lang: String,
    pub(crate) dir: &'static str,
    pub(crate) language: String,
    pub(crate) number: i32,
    pub(crate) title: String,
    pub(crate) body: String,
    /// La version que suit la traduction, si le texte a changé depuis.
    pub(crate) follows: Option<i32>,
    /// « Traduction à jour » est offert, avec cette aide (clé de traduction).
    pub(crate) help: Option<&'static str>,
}

/// Ce que la page d'un article montre de ses autres langues.
pub(crate) struct Beside {
    /// `None` : une langue ne se lit pas ; l'article reste ouvert.
    pub(crate) languages: Option<Languages>,
    /// `None` : l'article est l'original, ou l'original ne se lit pas.
    pub(crate) original: Option<Original>,
    pub(crate) unreadable: bool,
}

/// Ce qui est lu en base pour `Beside`. `None` : illisible.
pub(crate) struct Family {
    group: Option<Vec<Article>>,
    original: Option<Article>,
    /// Dernière version publiée de l'original.
    latest: Option<ArticleVersion>,
    /// Son texte, pour une traduction.
    published: Option<Published>,
}

fn readable<T>(read: Result<T, ArticlesError>) -> Result<Option<T>, ArticlesError> {
    match read {
        Ok(read) => Ok(Some(read)),
        Err(ArticlesError::Corrupt) => Ok(None),
        Err(error) => Err(error),
    }
}

pub(crate) async fn family(state: &AppState, article: &Article) -> Result<Family, ArticlesError> {
    let mut conn = state.pool.acquire().await?;
    let group = readable(articles::group(&mut conn, article.id).await)?;
    let (Link::Translation { of, .. } | Link::Pending { of }) = article.link else {
        let latest = articles::latest(&mut conn, article.id).await?;
        return Ok(Family { group, original: Some(article.clone()), latest, published: None });
    };
    let original = readable(articles::get(&mut conn, of).await)?;
    let latest = articles::latest(&mut conn, of).await?;
    let published = match latest {
        Some(latest) => readable(articles::version(&mut conn, of, latest).await)?.flatten(),
        None => None,
    };
    Ok(Family { group, original, latest, published })
}

/// Les langues où traduire encore, `present` étant celles de l'article ; aucune à `ARTICLE_LANGUAGES_MAX`.
fn missing(tr: &i18n::Tr<'_>, present: &[&str]) -> Vec<Language> {
    if present.len() >= limits::ARTICLE_LANGUAGES_MAX {
        return Vec::new();
    }
    let absent = LANGUAGES.into_iter().filter(|(code, _)| !present.contains(code));
    absent.map(|(code, _)| (code, language_name(tr, code))).collect()
}

fn id_text(id: ArticleId) -> String {
    id.as_uuid().hyphenated().to_string()
}

fn reading(
    tr: &i18n::Tr<'_>,
    original: &Article,
    (number, published): (ArticleVersion, &Published),
    follows: Option<ArticleVersion>,
) -> Original {
    let lang = original.locale.as_str();
    Original {
        id: id_text(original.id),
        lang: lang.to_owned(),
        dir: direction(lang),
        language: language_name(tr, lang),
        number: number.get(),
        title: published.text.title.as_str().to_owned(),
        body: published.text.body.as_str().to_owned(),
        follows: follows.map(ArticleVersion::get),
        help: None,
    }
}

pub(crate) fn beside(tr: &i18n::Tr<'_>, article: &Article, family: &Family) -> Beside {
    let Family { group, original, latest, published } = family;
    let languages = group.as_ref().zip(original.as_ref()).map(|(group, original)| {
        let present: Vec<&str> = group.iter().map(|a| a.locale.as_str()).collect();
        let others = group.iter().filter(|a| a.id != article.id);
        let open = original.state != ArticleState::Archived;
        Languages {
            others: others.map(|a| page_row(tr, a.id, a.locale.as_str(), a.state, a.link)).collect(),
            missing: if open && latest.is_some() { missing(tr, &present) } else { Vec::new() },
            original: id_text(original.id),
            publish_first: (open && latest.is_none()).then_some(match article.link {
                Link::Pending { .. } => "kb-pending-first",
                _ => "kb-translate-first",
            }),
        }
    });
    let follows = match article.link {
        Link::Translation { source, freshness: Freshness::Late | Freshness::LateAndWithdrawn, .. } => Some(source),
        _ => None,
    };
    let shown = original.as_ref().zip(latest.zip(published.as_ref()));
    let pending = matches!(article.link, Link::Pending { .. });
    // Reprise d'un ancien outil : son original peut n'avoir encore aucune version publiée.
    let lost = shown.is_none() && article.link != Link::Original && !(pending && latest.is_none());
    let help = if pending { Some("kb-pending-help") } else { follows.map(|_| "kb-up-to-date-help") };
    let original = shown.map(|(original, shown)| Original { help, ..reading(tr, original, shown, follows) });
    Beside { unreadable: languages.is_none() || lost, languages, original }
}

/// Saisie d'une nouvelle traduction, à côté de l'original.
#[derive(Template)]
#[template(path = "help_translate.html")]
struct TranslatePage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    writer: String,
    error: Option<Refusal>,
    /// La traduction qui existe déjà dans cette langue.
    there: Option<String>,
    /// La version de l'original que la traduction suivra.
    source: i32,
    /// Nom de la langue où l'on traduit.
    language: String,
    o: Original,
    draft: Draft,
    dir: &'static str,
}

/// L'original `id` et sa dernière version publiée ; `None` : une traduction, ou un article jamais publié.
async fn published_original(
    state: &AppState,
    id: ArticleId,
) -> Result<Option<(Article, ArticleVersion, Published)>, ArticlesError> {
    let mut conn = state.pool.acquire().await?;
    let article = articles::get(&mut conn, id).await?;
    if article.link != Link::Original {
        return Ok(None);
    }
    let Some(latest) = articles::latest(&mut conn, id).await? else { return Ok(None) };
    let published = articles::version(&mut conn, id, latest).await?;
    Ok(published.map(|published| (article, latest, published)))
}

/// Un refus, avec les versions de l'original que la personne a lues.
struct Stopped {
    why: Refusal,
    /// Celle que la page envoyait.
    source: ArticleVersion,
    /// La plus ancienne lue pendant l'écriture : les différences partent d'elle.
    since: ArticleVersion,
    there: Option<ArticleId>,
}

async fn show(
    state: &AppState,
    headers: &HeaderMap,
    editor: &Editor,
    (original, number, published): (Article, ArticleVersion, Published),
    (stopped, draft): (Option<Stopped>, Draft),
) -> Response {
    let error = stopped.as_ref().map(|s| s.why);
    let since = stopped.as_ref().map(|s| s.since).filter(|since| *since < number);
    // Seul le refus qui dit « l'original a changé » passe à la nouvelle version ; un autre garde celle qui a été lue.
    let source = stopped.as_ref().filter(|s| s.why.2 != CHANGED).map_or(number, |s| s.source);
    let page = with_nav(state, headers, &editor.principal, "/kb", |tr, csrf_token, nav| {
        render(&TranslatePage {
            nav,
            csrf_token,
            writer: editor.edit.agent().to_string(),
            error,
            there: stopped.and_then(|s| s.there).map(id_text),
            source: source.get(),
            language: language_name(&tr, &draft.lang),
            o: reading(&tr, &original, (number, &published), since),
            dir: direction(&draft.lang),
            draft,
            tr,
        })
    });
    with_status(page.await, error)
}

/// L'article de ce groupe dans cette langue, s'il se lit.
async fn translated(state: &AppState, id: ArticleId, lang: &str) -> Result<Option<ArticleId>, ArticlesError> {
    let mut conn = state.pool.acquire().await?;
    let group = readable(articles::group(&mut conn, id).await)?.unwrap_or_default();
    Ok(group.into_iter().find(|a| a.locale.as_str() == lang).map(|a| a.id))
}

pub(crate) async fn new(
    State(state): State<AppState>,
    editor: Editor,
    headers: HeaderMap,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    let not_found = || StatusCode::NOT_FOUND.into_response();
    let lang = parameter(query.as_deref(), "lang");
    let (Ok(id), Some((lang, _))) = (ArticleId::parse(&id), lang.as_deref().and_then(known_language)) else {
        return not_found();
    };
    let read = async {
        let Some(found) = published_original(&state, id).await? else { return Ok(None) };
        Ok::<_, ArticlesError>(Some((found, translated(&state, id, lang).await?)))
    };
    match read.await {
        Ok(Some((_, Some(there)))) => no_store(Redirect::to(&format!("/kb/{}", id_text(there))).into_response()),
        Ok(Some((found, None))) if found.0.state != ArticleState::Archived => {
            // L'adresse de l'original est proposée : elle se tape en lettres latines, quelle que soit la langue.
            let slug = found.0.slug.as_str().to_owned();
            let draft = Draft { lang: lang.to_owned(), slug, ..Draft::default() };
            show(&state, &headers, &editor, found, (None, draft)).await
        }
        Ok(_) => not_found(),
        Err(error) => failed(&error),
    }
}

/// Les deux refus propres à une traduction, en clés de traduction.
const TAKEN: &str = "kb-error-language-taken";
const CHANGED: &str = "kb-error-original";

/// Ce qu'un refus de la base dit à la personne ; `None` : une panne.
fn refused(error: &ArticlesError) -> Option<Refusal> {
    match error {
        ArticlesError::LanguageTaken => Some((StatusCode::CONFLICT, "", TAKEN)),
        // La version lue n'est plus la dernière.
        ArticlesError::Source => Some((StatusCode::CONFLICT, "", CHANGED)),
        error => refusal(error),
    }
}

/// La version de l'original que la personne a sous les yeux.
pub(crate) fn version_in(form: &[u8], name: &str) -> Option<ArticleVersion> {
    ArticleVersion::new(field(form, name).parse().ok()?).ok()
}

pub(crate) async fn create(
    State(state): State<AppState>,
    editor: Editor,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: Bytes,
) -> Response {
    let known = known_language(&field(&form, "lang")).and_then(|(code, _)| Locale::parse(code).ok());
    let (Ok(id), Some(locale)) = (ArticleId::parse(&id), known) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(source) = version_in(&form, "source") else { return StatusCode::BAD_REQUEST.into_response() };
    let draft = Draft {
        collection: String::new(),
        lang: locale.as_str().to_owned(),
        slug: field(&form, "slug"),
        title: field(&form, "title"),
        body: field(&form, "body"),
    };
    let parsed = ArticleSlug::parse(&draft.slug)
        .map_err(|_| invalid("kb-field-slug", "kb-error-slug"))
        .and_then(|slug| Ok((slug, text(&draft.title, &draft.body)?)));
    let why = match parsed {
        Err(why) => why,
        Ok((slug, text)) => {
            let new = NewArticle { place: Place::Translation { of: id, source }, locale, slug, text };
            let created = async {
                let mut conn = state.pool.acquire().await.map_err(ArticlesError::from)?;
                articles::create(&mut conn, &editor.edit, &new, state.clock.now()).await
            };
            match created.await {
                Ok(id) => return redirect(&format!("/kb/{}", id_text(id))),
                Err(error) => match refused(&error) {
                    Some(why) => why,
                    None => return failed(&error),
                },
            }
        }
    };
    // L'original est relu : après un conflit, sa nouvelle version est montrée et c'est elle que suit l'envoi suivant.
    let since = version_in(&form, "since").map_or(source, |since| since.min(source));
    let read = async {
        let there = if why.2 == TAKEN { translated(&state, id, &draft.lang).await? } else { None };
        Ok::<_, ArticlesError>((published_original(&state, id).await?, there))
    };
    match read.await {
        Ok((Some(found), there)) => {
            show(&state, &headers, &editor, found, (Some(Stopped { why, source, since, there }), draft)).await
        }
        Ok((None, _)) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => failed(&error),
    }
}

#[cfg(test)]
mod tests {
    use domain::article::ArticleError;

    use super::*;

    /// Les langues déjà là ne sont plus proposées ; à la borne, aucune ne l'est.
    #[test]
    fn ac_p4_t1f_missing_languages_bounded() -> Result<(), Box<dyn std::error::Error>> {
        let i18n = i18n::I18n::load()?;
        let tr = i18n.negotiate(&HeaderMap::new());
        let codes = |present: &[&str]| missing(&tr, present).into_iter().map(|(code, _)| code).collect::<Vec<_>>();
        assert_eq!(codes(&["fr", "ar", "en", "de", "es", "it"]), ["nl", "pt", "tr"]);
        let mut many = vec!["fa"; limits::ARTICLE_LANGUAGES_MAX - 1];
        assert_eq!(codes(&many).len(), LANGUAGES.len());
        many.push("ur");
        assert!(codes(&many).is_empty());
        Ok(())
    }

    /// Les refus propres à une traduction ont leurs mots, les autres ceux d'un article.
    #[test]
    fn ac_p4_t1f_translation_refusals_are_said() {
        for (error, said) in [
            (ArticlesError::LanguageTaken, Some((409, "kb-error-language-taken"))),
            (ArticlesError::Source, Some((409, "kb-error-original"))),
            (ArticlesError::Refused(ArticleError::State), Some((409, "kb-error-archived"))),
            (ArticlesError::Corrupt, None),
        ] {
            let got = refused(&error).map(|(status, _, key)| (status.as_u16(), key));
            assert_eq!(got, said, "{error}");
        }
    }
}
