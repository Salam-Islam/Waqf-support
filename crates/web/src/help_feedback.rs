//! « Cette page vous a-t-elle aidé ? » (P4-T2c, SPEC F-HC-3) : l'envoi public de la question posée sous un article, et le
//! remerciement. Ni cookie, ni session, ni jeton : la même origine est exigée. L'IP ne sert qu'à la limite, en mémoire ;
//! rien du visiteur n'est rangé avec l'avis, et le commentaire n'entre dans aucun journal.

use askama::Template;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, PathRejection};
use axum::extract::{Path, State};
use axum::http::header::{LOCATION, RETRY_AFTER};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::article::ArticleSlug;
use domain::article_feedback::{Answer, Feedback, FeedbackComment, FeedbackError};
use domain::{Locale, limits};
use store::article_feedback;

use crate::help_article::field;
use crate::help_media::{Peer, noindex};
use crate::help_public::{gone, guarded, language, refused, segment, write_to_team};
use crate::{AppState, HelpCenter, assets, csrf, i18n, no_store};

#[derive(Template)]
#[template(path = "aide_avis.html")]
struct FeedbackPage<'a> {
    tr: i18n::Tr<'a>,
    lang: String,
    dir: &'static str,
    noindex: bool,
    title: &'static str,
    body: &'static str,
    /// L'article d'où vient l'avis.
    back: String,
    write: Option<String>,
}

type Address = Result<Path<(String, String, String)>, PathRejection>;

/// L'adresse de l'article, en types du domaine.
fn article(lang: &str, collection: &str, slug: &str) -> Result<(Locale, ArticleSlug, ArticleSlug), StatusCode> {
    Ok((language(lang)?, segment(collection)?, segment(slug)?))
}

fn said(state: &AppState, lang: &str, (title, body): (&'static str, &'static str), back: String) -> Response {
    let tr = state.i18n.of_address(lang);
    let (lang, dir) = (tr.lang().to_owned(), tr.dir());
    let write = write_to_team(state, &tr);
    crate::render(&FeedbackPage { tr, lang, dir, noindex: true, title, body, back, write })
}

/// `GET /{lang}/{collection}/{slug}/avis` : le remerciement, sans lecture de la base.
pub(crate) async fn thanks(State(state): State<AppState>, headers: HeaderMap, peer: Peer, path: Address) -> Response {
    let (lang, collection, slug) = path.map(|Path(parts)| parts).unwrap_or_default();
    let found = async {
        let (locale, collection, slug) = article(&lang, &collection, &slug)?;
        Ok(format!("/{locale}/{}/{}", collection.as_str(), slug.as_str()))
    };
    let shown = |back| {
        let words = ("help-feedback-thanks-title", "help-feedback-thanks");
        noindex(no_store(said(&state, &lang, words, back)))
    };
    guarded(&state, &headers, peer, &lang, found, shown).await
}

/// `POST /{lang}/{collection}/{slug}/avis`.
pub(crate) async fn send(
    State(state): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    path: Address,
    form: Result<Bytes, BytesRejection>,
) -> Response {
    // Avant de juger le corps : éteint, la réponse ne dit rien de la borne.
    if state.help_center() == HelpCenter::Off {
        return no_store(StatusCode::NOT_FOUND.into_response());
    }
    if let Some(reason) = csrf::foreign(&state, &headers) {
        tracing::warn!(reason, "avis refusé : autre origine");
        return no_store(StatusCode::FORBIDDEN.into_response());
    }
    let form = match form {
        Ok(form) => form,
        Err(rejection) => return no_store(rejection.into_response()),
    };
    let (lang, collection, slug) = path.map(|Path(parts)| parts).unwrap_or_default();
    match kept(&state, &headers, peer, (&lang, &collection, &slug), &form).await {
        Ok(to) => no_store((StatusCode::SEE_OTHER, [(LOCATION, to)]).into_response()),
        Err(status) => noindex(refusal(&state, &lang, &collection, &slug, status)),
    }
}

/// Range l'avis et rend l'adresse du remerciement.
async fn kept(
    state: &AppState,
    headers: &HeaderMap,
    peer: Peer,
    (lang, collection, slug): (&str, &str, &str),
    form: &[u8],
) -> Result<String, StatusCode> {
    state.help.feedback.hit(state, headers, peer)?;
    let (locale, collection, slug) = article(lang, collection, slug)?;
    let to = format!("/{locale}/{}/{}/avis", collection.as_str(), slug.as_str());
    let feedback = parse(form).map_err(|_| StatusCode::BAD_REQUEST)?;
    let now = state.clock.now();
    let written = state.help.write(&state.pool, move |conn| {
        Box::pin(async move { article_feedback::record(conn, locale, (&collection, &slug), &feedback, now).await })
    });
    if written.await? { Ok(to) } else { Err(StatusCode::NOT_FOUND) }
}

fn parse(form: &[u8]) -> Result<Feedback, FeedbackError> {
    Ok(Feedback {
        answer: Answer::parse(&field(form, "utile"))?,
        comment: FeedbackComment::parse(&field(form, "commentaire"))?,
    })
}

/// La page d'un envoi non rangé : avis illisible, trop d'avis, article absent ou panne.
fn refusal(state: &AppState, lang: &str, collection: &str, slug: &str, status: StatusCode) -> Response {
    let words = match status {
        StatusCode::BAD_REQUEST => ("help-feedback-invalid-title", "help-feedback-invalid"),
        StatusCode::TOO_MANY_REQUESTS => ("help-feedback-limit-title", "help-feedback-limit"),
        StatusCode::NOT_FOUND => return gone(state, state.i18n.of_address(lang)),
        _ => return refused(state.i18n.of_address(lang), status),
    };
    // Sans adresse d'article lisible, le retour mène à l'accueil.
    let back = article(lang, collection, slug).map_or_else(
        |_| "/".to_owned(),
        |(locale, collection, slug)| format!("/{locale}/{}/{}", collection.as_str(), slug.as_str()),
    );
    let mut res = no_store(said(state, lang, words, back));
    *res.status_mut() = status;
    if status == StatusCode::TOO_MANY_REQUESTS {
        res.headers_mut().insert(RETRY_AFTER, HeaderValue::from(limits::ARTICLE_FEEDBACK_WINDOW.as_secs()));
    }
    res
}
