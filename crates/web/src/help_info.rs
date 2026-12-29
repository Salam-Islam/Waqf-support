//! Métadonnées et adresse d'un article (P4-T1f2b, SPEC F-KB-3) : `POST /kb/{id}/info` et `POST /kb/{id}/place`, depuis le
//! panneau de sa page. L'article redevient un brouillon, à relire ; la version en ligne garde les siennes. La réponse ne
//! touche pas au texte en cours d'écriture. Le panneau a sa révision lue (`info_expected`), à part de celle du texte.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::article::ArticleSlug;
use domain::article_info::{AppRange, ArticleInfo, Authority, Codes, InfoError, Validity};
use domain::{ArticleId, CollectionId, Timestamp, Version};
use store::article_shelf::{self, Collection};
use store::articles::{Article, ArticlesError, Link};

use crate::admin_team::day;
use crate::help_article::{
    Opened, Refusal, expected_in, failed, field, invalid, open, opened, revision_in, with_status,
};
use crate::help_center::{Editor, Titled, collection_title};
use crate::help_steps;
use crate::{AppState, i18n, no_store, render};

/// Le panneau, tel qu'enregistré.
pub(crate) struct InfoForm {
    pub(crate) official: bool,
    pub(crate) products: String,
    pub(crate) platforms: String,
    pub(crate) app_from: String,
    pub(crate) app_before: String,
    pub(crate) valid_from: String,
    pub(crate) valid_to: String,
    /// Seulement tant que l'article n'a jamais été publié.
    pub(crate) place: Option<PlaceForm>,
    pub(crate) seal: Seal,
}

/// Les informations que la page montre : leur révision, et leur valeur.
pub(crate) struct Seal {
    pub(crate) expected: u64,
    pub(crate) read: String,
}

pub(crate) struct PlaceForm {
    pub(crate) slug: String,
    pub(crate) collection: String,
    /// (identifiant, titre) ; vide pour une traduction, qui reste dans la collection de son original.
    pub(crate) collections: Vec<(String, Titled)>,
}

/// Les informations et l'adresse en un seul texte, comme le panneau les montre (la période en jours).
fn digest(info: &ArticleInfo, collection: CollectionId, slug: &ArticleSlug) -> String {
    let day_of = |at: Option<Timestamp>| at.map(day).unwrap_or_default();
    [
        info.authority.as_str(),
        &info.products.as_slice().join(" "),
        &info.platforms.as_slice().join(" "),
        &info.app_range.map(|range| range.to_string()).unwrap_or_default(),
        &day_of(info.validity.from()),
        &day_of(info.validity.last()),
        &collection.as_uuid().to_string(),
        slug.as_str(),
    ]
    .join("|")
}

/// `at` : la révision que la page connaît désormais. L'article relu a déjà changé de nouveau : sa valeur n'est pas celle que
/// la page montre, on ne la dit pas lue.
pub(crate) fn seal(article: &Article, at: Version) -> Seal {
    let read =
        if article.revision == at { digest(&article.info, article.collection, &article.slug) } else { String::new() };
    Seal { expected: at.get(), read }
}

/// Publier date toujours la relecture : sans date, l'article n'a jamais été public et son adresse se change.
fn movable(article: &Article) -> bool {
    article.last_reviewed_at.is_none()
}

/// Les informations envoyées par un geste sont celles qui sont enregistrées.
pub(crate) fn shown(form: &[u8], article: &Article) -> bool {
    let sent = || {
        let info = parse(form).ok()?;
        let (collection, slug) = if movable(article) {
            (CollectionId::parse(&field(form, "collection")).ok()?, ArticleSlug::parse(&field(form, "slug")).ok()?)
        } else {
            (article.collection, article.slug.clone())
        };
        Some(digest(&info, collection, &slug))
    };
    sent().is_some_and(|sent| sent == digest(&article.info, article.collection, &article.slug))
}

pub(crate) fn form(tr: &i18n::Tr<'_>, article: &Article, collections: &[Collection]) -> InfoForm {
    let info = &article.info;
    let (app_from, app_before) = match info.app_range {
        None => (String::new(), String::new()),
        Some(AppRange::From(low)) => (low.to_string(), String::new()),
        Some(AppRange::Before(high)) => (String::new(), high.to_string()),
        Some(AppRange::Between(low, high)) => (low.to_string(), high.to_string()),
    };
    let choice = |c: &Collection| Some((c.id.as_uuid().to_string(), collection_title(tr, c)?));
    let place = movable(article).then(|| PlaceForm {
        slug: article.slug.as_str().to_owned(),
        collection: article.collection.as_uuid().to_string(),
        collections: match article.link {
            Link::Original => collections.iter().filter_map(choice).collect(),
            Link::Translation { .. } | Link::Pending { .. } => Vec::new(),
        },
    });
    InfoForm {
        official: info.authority == Authority::Official,
        products: info.products.as_slice().join(", "),
        platforms: info.platforms.as_slice().join(", "),
        app_from,
        app_before,
        valid_from: info.validity.from().map(day).unwrap_or_default(),
        valid_to: info.validity.last().map(day).unwrap_or_default(),
        place,
        seal: seal(article, article.revision),
    }
}

/// Codes séparés par des virgules (latines ou arabes) ou des espaces.
fn codes(input: &str) -> Result<Codes, InfoError> {
    let found: Vec<&str> = input.split([',', '،', ' ']).filter(|code| !code.is_empty()).collect();
    Codes::parse(&found)
}

fn app_range(from: &str, before: &str) -> Result<Option<AppRange>, InfoError> {
    let range = match (from.trim(), before.trim()) {
        ("", "") => return Ok(None),
        (low, "") => format!(">={low}"),
        ("", high) => format!("<{high}"),
        (low, high) => format!(">={low},<{high}"),
    };
    AppRange::parse(&range).map(Some)
}

fn parse(form: &[u8]) -> Result<ArticleInfo, Refusal> {
    let get = |name| field(form, name);
    Ok(ArticleInfo {
        authority: Authority::parse(&get("authority"))
            .map_err(|_| invalid("kb-field-authority", "kb-error-authority"))?,
        products: codes(&get("products")).map_err(|_| invalid("kb-field-products", "kb-error-codes"))?,
        platforms: codes(&get("platforms")).map_err(|_| invalid("kb-field-platforms", "kb-error-codes"))?,
        app_range: app_range(&get("app_from"), &get("app_before"))
            .map_err(|_| invalid("kb-field-app", "kb-error-app"))?,
        validity: Validity::from_days(&get("valid_from"), &get("valid_to"))
            .map_err(|_| invalid("kb-field-validity", "kb-error-validity"))?,
    })
}

/// Ce qu'un refus dit à la personne ; `None` : une panne, ou un article disparu.
fn refusal(error: &ArticlesError) -> Option<Refusal> {
    match error {
        ArticlesError::SlugTaken => Some((StatusCode::CONFLICT, "kb-field-slug", "kb-error-slug-taken")),
        ArticlesError::AddressFixed => Some((StatusCode::CONFLICT, "kb-field-slug", "kb-error-slug-fixed")),
        ArticlesError::UnknownCollection => Some(invalid("kb-field-collection", "kb-error-collection")),
        error => help_steps::refusal(error),
    }
}

/// Le message du panneau, et ce qui change ailleurs dans la page (`hx-swap-oob`) : état, révision, gestes.
#[derive(Template)]
#[template(path = "help_info_saved.html")]
struct InfoSaved<'a> {
    tr: i18n::Tr<'a>,
    id: String,
    saved: Result<(Opened, Seal), Refusal>,
}

/// Les révisions lues que porte un enregistrement du panneau : celle des informations, celle du texte.
#[derive(Clone, Copy)]
struct Read {
    info: Version,
    text: Version,
}

fn read(form: &[u8]) -> Option<Read> {
    Some(Read { info: revision_in(form, "info_expected")?, text: expected_in(form)? })
}

async fn answer(
    state: &AppState,
    headers: &HeaderMap,
    editor: &Editor,
    (id, read): (ArticleId, Read),
    done: Result<Version, Refusal>,
) -> Response {
    let tr = state.i18n.negotiate(headers);
    let saved = match done {
        Err(why) => Err(why),
        // La révision que cet enregistrement a donnée, pas la dernière : un collègue a pu écrire depuis.
        Ok(next) => match open(state, id).await {
            Ok((article, collections)) => {
                // Un texte resté sur une révision plus ancienne la garde : son conflit doit encore être dit.
                let text = if read.text == read.info { next } else { read.text };
                Ok((opened(&tr, editor, id, &article, &collections, text), seal(&article, next)))
            }
            Err(error) => return failed(&error),
        },
    };
    let refused = saved.as_ref().err().copied();
    let id = id.as_uuid().hyphenated().to_string();
    let mut res = with_status(no_store(render(&InfoSaved { tr, id, saved })), refused);
    if let Ok(next) = done {
        // Lu par `waqf-compose.js` : le texte gardé dans l'onglet suit cette révision.
        res.headers_mut().insert("X-Waqf-Revision", HeaderValue::from(next.get()));
    }
    res
}

pub(crate) async fn describe(
    State(state): State<AppState>,
    editor: Editor,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: Bytes,
) -> Response {
    let Ok(id) = ArticleId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(read) = read(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    let info = match parse(&form) {
        Ok(info) => info,
        Err(why) => return answer(&state, &headers, &editor, (id, read), Err(why)).await,
    };
    let write = async {
        let mut conn = state.pool.acquire().await?;
        article_shelf::describe(&mut conn, &editor.edit, (id, read.info), &info, state.clock.now()).await
    };
    finish(&state, &headers, &editor, (id, read), write.await).await
}

pub(crate) async fn relocate(
    State(state): State<AppState>,
    editor: Editor,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: Bytes,
) -> Response {
    let Ok(id) = ArticleId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(read) = read(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    let collection = CollectionId::parse(&field(&form, "collection"))
        .map_err(|_| invalid("kb-field-collection", "kb-error-collection"));
    let slug = ArticleSlug::parse(&field(&form, "slug")).map_err(|_| invalid("kb-field-slug", "kb-error-slug"));
    let (collection, slug) = match collection.and_then(|collection| Ok((collection, slug?))) {
        Ok(place) => place,
        Err(why) => return answer(&state, &headers, &editor, (id, read), Err(why)).await,
    };
    let write = async {
        let mut conn = state.pool.acquire().await?;
        let now = state.clock.now();
        article_shelf::relocate(&mut conn, &editor.edit, (id, read.info), (collection, &slug), now).await
    };
    finish(&state, &headers, &editor, (id, read), write.await).await
}

async fn finish(
    state: &AppState,
    headers: &HeaderMap,
    editor: &Editor,
    at: (ArticleId, Read),
    written: Result<Version, ArticlesError>,
) -> Response {
    match written {
        Ok(next) => answer(state, headers, editor, at, Ok(next)).await,
        Err(error) => match refusal(&error) {
            Some(why) => answer(state, headers, editor, at, Err(why)).await,
            None => failed(&error),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Chaque refus de la base a son statut et ses mots.
    #[test]
    fn ac_p4_t1f_info_refusals_are_said() {
        for (error, said) in [
            (ArticlesError::SlugTaken, Some((409, "kb-field-slug", "kb-error-slug-taken"))),
            (ArticlesError::AddressFixed, Some((409, "kb-field-slug", "kb-error-slug-fixed"))),
            (ArticlesError::UnknownCollection, Some((422, "kb-field-collection", "kb-error-collection"))),
            (ArticlesError::Conflict, Some((409, "", "kb-step-conflict"))),
            (ArticlesError::Corrupt, None),
        ] {
            let got = refusal(&error).map(|(status, field, key)| (status.as_u16(), field, key));
            assert_eq!(got, said, "{error}");
        }
    }
}
