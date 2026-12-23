//! Coquille des pages « Réponses types » (P1-T22d, DIRECTION §2) : la navigation commune, puis la liste des réponses, qui
//! reste à côté de la création. Chaque ligne dit son état en mots, dans la langue de l'agent.

use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::response::ResponseScope;
use store::responses::{self, ResponseState, ResponsesError, Summary};

use crate::conversation_page::known_language;
use crate::inbox::Nav;
use crate::responses_page::{Rights, internal};
use crate::{AppState, i18n};

pub(crate) struct Row {
    pub(crate) id: String,
    pub(crate) title: String,
    /// Langue du titre.
    pub(crate) lang: String,
    /// En mots : (variante de style de `.mark`, texte).
    pub(crate) marks: Vec<(&'static str, String)>,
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

/// Une réponse archivée n'attend plus de traduction.
fn to_review(row: &Summary) -> bool {
    row.state == ResponseState::Active && !row.late.is_empty()
}

fn marks(tr: &i18n::Tr<'_>, row: &Summary) -> Vec<(&'static str, String)> {
    if row.state == ResponseState::Archived {
        return vec![("status", tr.msg("responses-archived"))];
    }
    let state = match (row.late.as_slice(), row.languages.len()) {
        ([one], _) => ("warn", tr.with("responses-late-one", language_name(tr, one.as_str()))),
        ([], 0 | 1) => ("plain", tr.with("responses-only", language_name(tr, row.source_lang.as_str()))),
        ([], all) => ("plain", tr.with("responses-up-to-date", all)),
        (late, _) => ("warn", tr.with("responses-late-many", late.len())),
    };
    let official = row.official.then(|| ("status", tr.msg("responses-official")));
    let public = (row.scope == ResponseScope::Public).then(|| ("status", tr.msg("responses-scope-public")));
    std::iter::once(state).chain(official).chain(public).collect()
}

/// La navigation et la liste ; `beside` : la création est ouverte à côté. L'erreur est déjà journalisée.
pub(crate) async fn load(
    state: &AppState,
    headers: &HeaderMap,
    rights: &Rights,
    late: bool,
    beside: bool,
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
    shortcuts.retain(|(key, _)| *key != "[" || beside);
    Ok(Library { nav, shortcuts, late, all_count, late_count, rows: shown.collect(), truncated: listed.truncated })
}
