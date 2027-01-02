//! Coquille des pages « Réponses types » (P1-T22d, DIRECTION §2) : la navigation commune, puis la liste des réponses, qui
//! reste à côté de la réponse ouverte ou de la création. Chaque ligne dit son état en mots, dans la langue de l'agent.

use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::response::ResponseScope;
use domain::{Locale, ResponseId};
use store::responses::{self, ResponseState, ResponsesError, Summary};

use crate::conversation_page::known_language;
use crate::inbox::Nav;
use crate::responses_page::{Rights, internal};
use crate::{AppState, i18n, no_store};

/// `?done=` d'une réponse qui vient d'être mise en service.
const IN_SERVICE: &str = "service";

/// Ce que l'adresse demande : la langue à montrer, et l'onglet « À revoir » de la liste.
#[derive(Default)]
pub(crate) struct Asked {
    pub(crate) lang: Option<Locale>,
    pub(crate) late: bool,
    /// La réponse vient d'être mise en service.
    pub(crate) in_service: bool,
}

impl Asked {
    /// Lecture indulgente (la liste seule refuse une vue inconnue) ; seules des formes canoniques sont réécrites.
    pub(crate) fn of(query: &str) -> Self {
        let mut asked = Self::default();
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            match key.as_ref() {
                "lang" => asked.lang = Locale::parse(&value).ok(),
                "view" => asked.late = value == "late",
                "done" => asked.in_service = value == IN_SERVICE,
                _ => {}
            }
        }
        asked
    }

    /// Page d'où part un geste (`HX-Current-URL`, envoyé par htmx).
    pub(crate) fn current(headers: &HeaderMap) -> Self {
        let url = headers.get("HX-Current-URL").and_then(|v| v.to_str().ok()).and_then(|v| url::Url::parse(v).ok());
        url.as_ref().and_then(url::Url::query).map(Self::of).unwrap_or_default()
    }
}

/// Geste accepté : la réponse rouverte sur `lang` (sinon la langue affichée), l'onglet de la liste gardé.
pub(crate) fn reopened(headers: &HeaderMap, id: ResponseId, lang: Option<Locale>) -> Response {
    reopen(headers, id, lang, false)
}

/// Comme `reopened`, et la page dit que la réponse est en service.
pub(crate) fn in_service(headers: &HeaderMap, id: ResponseId) -> Response {
    reopen(headers, id, None, true)
}

fn reopen(headers: &HeaderMap, id: ResponseId, lang: Option<Locale>, in_service: bool) -> Response {
    let asked = Asked::current(headers);
    let lang = lang.or(asked.lang).map(|lang| format!("lang={}", lang.as_str()));
    let kept = lang.into_iter().chain(asked.late.then(|| "view=late".to_owned()));
    let kept: Vec<String> = kept.chain(in_service.then(|| format!("done={IN_SERVICE}"))).collect();
    let query = if kept.is_empty() { String::new() } else { format!("?{}", kept.join("&")) };
    match HeaderValue::from_str(&format!("/responses/{}{query}", id.as_uuid().hyphenated())) {
        Ok(to) => no_store([("HX-Redirect", to)].into_response()),
        Err(error) => internal(&error),
    }
}

pub(crate) struct Row {
    pub(crate) id: String,
    pub(crate) title: String,
    /// Langue du titre.
    pub(crate) lang: String,
    /// En mots : (variante de style de `.mark`, texte).
    pub(crate) marks: Vec<(&'static str, String)>,
    pub(crate) current: bool,
}

/// Ce qui est ouvert à côté de la liste.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Beside {
    Nothing,
    Creation,
    Response(ResponseId),
}

pub(crate) struct Library {
    pub(crate) nav: Nav,
    /// Raccourcis de la page, pour l'aide : (touche, clé de traduction).
    pub(crate) shortcuts: Vec<(&'static str, &'static str)>,
    /// Onglet « À revoir » choisi.
    pub(crate) late: bool,
    /// Comptes des onglets ; suivis de « + » quand la liste est coupée.
    pub(crate) all_count: String,
    pub(crate) late_count: String,
    pub(crate) rows: Vec<Row>,
    pub(crate) truncated: bool,
}

/// Nom d'une langue dans celle de l'agent ; une langue hors de la liste de l'outil garde son code.
pub(crate) fn language_name(tr: &i18n::Tr<'_>, code: &str) -> String {
    known_language(code).map_or_else(|| code.to_uppercase(), |(code, _)| tr.msg(&format!("lang-{code}")))
}

/// Reprise d'un ancien outil et pas encore en service, ou traduction en retard ; une réponse archivée n'attend plus rien.
fn to_review(row: &Summary) -> bool {
    row.state == ResponseState::ToReview || (row.state == ResponseState::Active && !row.late.is_empty())
}

fn marks(tr: &i18n::Tr<'_>, row: &Summary) -> Vec<(&'static str, String)> {
    match row.state {
        ResponseState::Archived => return vec![("status", tr.msg("responses-archived"))],
        ResponseState::ToReview => return vec![("warn", tr.msg("responses-to-review"))],
        ResponseState::Active => {}
    }
    let state = match (row.late.as_slice(), row.languages.len()) {
        ([one], _) => Some(("warn", tr.with("responses-late-one", language_name(tr, one.as_str())))),
        // Toutes les langues de l'outil y sont, et rien en retard : rien à dire (P1-T30).
        ([], _) if tr.languages().iter().all(|l| row.languages.iter().any(|have| have.as_str() == l.code)) => None,
        ([], 0 | 1) => Some(("plain", tr.with("responses-only", language_name(tr, row.source_lang.as_str())))),
        ([], all) => Some(("plain", tr.with("responses-up-to-date", all))),
        (late, _) => Some(("warn", tr.with("responses-late-many", late.len()))),
    };
    let official = row.official.then(|| ("status", tr.msg("responses-official")));
    let public = (row.scope == ResponseScope::Public).then(|| ("plain", tr.msg("responses-scope-public")));
    let after = row.after_action.then(|| ("status", tr.msg("responses-after-action")));
    state.into_iter().chain(official).chain(after).chain(public).collect()
}

/// La navigation et la liste, à côté de `beside`. L'erreur est déjà journalisée.
pub(crate) async fn load(
    state: &AppState,
    headers: &HeaderMap,
    rights: &Rights,
    late: bool,
    beside: Beside,
) -> Result<Library, Box<Response>> {
    let nav = Nav::load(state, &rights.principal, "/responses").await;
    let nav = nav.map_err(|code: StatusCode| Box::new(code.into_response()))?;
    let read = async {
        let mut conn = state.pool.acquire().await.map_err(ResponsesError::from)?;
        responses::list(&mut conn).await
    };
    let listed = read.await.map_err(|error| Box::new(internal(&error)))?;
    let tr = state.i18n.negotiate(headers);
    let count = |n: usize| if listed.truncated { format!("{n}+") } else { n.to_string() };
    let late_count = count(listed.rows.iter().filter(|row| to_review(row)).count());
    let all_count = count(listed.rows.len());
    let shown = listed.rows.iter().filter(|row| !late || to_review(row)).map(|row| {
        let own = row.titles.iter().find(|(lang, _)| lang.as_str() == tr.lang());
        let (lang, title) = own.map_or((&row.source_lang, &row.title), |(lang, title)| (lang, title));
        Row {
            id: row.id.as_uuid().hyphenated().to_string(),
            title: title.as_str().to_owned(),
            lang: lang.as_str().to_owned(),
            marks: marks(&tr, row),
            current: beside == Beside::Response(row.id),
        }
    });
    let mut shortcuts = vec![
        ("j", "shortcut-next"),
        ("k", "shortcut-previous"),
        ("/", "go-search"),
        ("[", "shortcut-volet"),
        ("Ctrl K", "shortcut-palette"),
        ("?", "shortcut-help"),
    ];
    // Sans rien à côté, la liste est la page : elle ne se replie pas.
    shortcuts.retain(|(key, _)| *key != "[" || beside != Beside::Nothing);
    Ok(Library { nav, shortcuts, late, all_count, late_count, rows: shown.collect(), truncated: listed.truncated })
}
