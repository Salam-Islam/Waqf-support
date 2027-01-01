//! Recherche du centre d'aide public (P4-T2b, SPEC F-HC-2) à `/{lang}/search?q=` : les articles en ligne qui contiennent
//! tous les mots, titres d'abord. Ce qui est cherché n'est ni gardé ni écrit au journal ; la page n'est jamais référencée.

use askama::Template;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{Html, IntoResponse, Response};
use domain::inbox::neutralize_bidi;
use domain::search::{SearchText, Words};
use domain::{Locale, limits};
use store::help_public::{self as shelf, Found};

use crate::help_media::{Peer, failed, noindex, place};
use crate::help_public::{dir, guarded, language, write_to_team};
use crate::help_shelf::shelf_path;
use crate::{AppState, assets, i18n, no_store};

struct Hit {
    path: String,
    title: String,
    excerpt: String,
}

#[derive(Template)]
#[template(path = "aide_recherche.html")]
struct SearchPage<'a> {
    tr: i18n::Tr<'a>,
    lang: String,
    dir: &'static str,
    noindex: bool,
    /// Les mots cherchés, remis dans le champ.
    text: String,
    /// Trop longs, sans réponse, ou plus de réponses que montrées.
    said: Option<String>,
    hits: Vec<Hit>,
    write: Option<String>,
}

/// `GET /{lang}/search?q=`.
pub(crate) async fn page(
    State(state): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    path: Result<Path<String>, PathRejection>,
    uri: Uri,
) -> Response {
    let lang = path.map(|Path(lang)| lang).unwrap_or_default();
    let shown = |html| noindex(no_store(Html(html).into_response()));
    guarded(&state, &headers, peer, &lang, results(&state, &lang, &uri), shown).await
}

async fn results(state: &AppState, lang: &str, uri: &Uri) -> Result<String, StatusCode> {
    let locale = language(lang)?;
    let mut fields = url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes());
    // Borné avant tout nettoyage : au-delà, ce ne sont plus des mots à chercher.
    let typed = fields.find(|(key, _)| key == "q").map(|(_, value)| value);
    let typed: String = typed.unwrap_or_default().chars().take(limits::SEARCH_TEXT_MAX_CHARS * 4).collect();
    let (asked, too_long) = match SearchText::parse(&typed) {
        Ok(asked) => (asked, false),
        Err(_) => (None, true),
    };
    let words = asked.as_ref().and_then(Words::parse);

    let searching = place(&state.help.searches).await?;
    let (now, asked_words) = (state.clock.now(), words.clone());
    let answers = state.help.read(&state.pool, move |conn| {
        Box::pin(async move {
            let _searching = searching;
            shelf::search(conn, locale, asked_words.as_ref(), now).await
        })
    });
    let answers = answers.await?.ok_or(StatusCode::NOT_FOUND)?;

    let tr = state.i18n.of_address(lang);
    let said = if too_long {
        Some(tr.with("help-search-long", limits::SEARCH_TEXT_MAX_CHARS))
    } else if answers.more {
        Some(tr.with("help-search-more", limits::HELP_SEARCH_RESULTS_MAX))
    } else if asked.is_some() && answers.found.is_empty() {
        Some(tr.msg("help-search-none"))
    } else {
        None
    };
    let page = SearchPage {
        lang: locale.to_string(),
        dir: dir(locale),
        noindex: true,
        text: asked.map_or_else(|| neutralize_bidi(typed.trim()), |asked| asked.as_str().to_owned()),
        said,
        hits: hits(state, locale, words, answers.found).await?,
        write: write_to_team(state, &tr),
        tr,
    };
    page.render().map_err(|error| failed(&error))
}

/// Les extraits lisent des textes de `ARTICLE_BODY_MAX_BYTES` : hors du fil des requêtes, comme un rendu.
async fn hits(
    state: &AppState,
    locale: Locale,
    words: Option<Words>,
    found: Vec<Found>,
) -> Result<Vec<Hit>, StatusCode> {
    let Some(words) = words.filter(|_| !found.is_empty()) else { return Ok(Vec::new()) };
    let place = place(&state.help.renders).await?;
    let hit = move |found: Found| Hit {
        path: format!("{}/{}", shelf_path(locale, &found.collection), found.slug.as_str()),
        title: found.text.title.as_str().to_owned(),
        excerpt: kb::summary::excerpt(&found.text.body, &words, limits::HELP_DESCRIPTION_MAX_CHARS),
    };
    let done = tokio::task::spawn_blocking(move || {
        let _place = place;
        found.into_iter().map(hit).collect()
    });
    done.await.map_err(|error| failed(&error))
}
