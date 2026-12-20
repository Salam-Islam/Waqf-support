//! Page « Demandes » (P1-T21e1, SPEC F-SEARCH-2, CIBLE écran 09) : chercher des demandes et les regrouper d'une seule
//! façon à la fois. Lecture seule, pour tout rôle connecté (droit D1). `?q=` les mots, `?by=` le regroupement,
//! `?period=` la période ; une valeur inconnue ou répétée est refusée (400). Des mots trop longs ne cherchent rien : la
//! page le dit et les garde dans le champ. Aucun script n'est nécessaire : l'aperçu montre d'abord la première demande,
//! `waqf-search.js` le fait suivre la ligne choisie au clavier ou à la souris.

use askama::Template;
use axum::extract::State;
use axum::http::header::LOCATION;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use domain::inbox::neutralize_bidi;
use domain::search::{self, GroupBy, Period, SearchText};
use domain::{ConversationNumber, limits};
use store::search::SearchRow;
use store::tags::CatalogueTag;

use crate::conversation_page::{known_language, tag_label};
use crate::inbox::status_key;
use crate::session::signed_in;
use crate::{AppState, assets, i18n, render, with_csrf};

/// Une demande trouvée, prête pour l'affichage.
#[derive(Clone)]
struct Hit {
    number: String,
    contact: String,
    subject: String,
    /// Colonne d'état : `(clé de traduction, nom)` ; le nom d'un collègue n'a pas de clé.
    state_key: Option<&'static str>,
    state_name: String,
    when_count: Option<u32>,
    when_key: Option<&'static str>,
    when_date: String,
    preview: Option<String>,
    messages: i64,
    /// Encore à traiter (ouverte, en attente ou en pause).
    open: bool,
}

/// Un groupe : titre (et sa langue, si c'est un nom de langue), demandes en cours, montrées puis repliées.
struct Group {
    title: String,
    title_lang: Option<&'static str>,
    open: usize,
    shown: Vec<Hit>,
    rest: Vec<Hit>,
}

#[derive(Template)]
#[template(path = "search.html")]
struct SearchPage<'a> {
    tr: i18n::Tr<'a>,
    csrf_token: String,
    /// Mots tels qu'affichés dans le champ (déjà nettoyés, ou tels que reçus s'ils sont trop longs).
    text: String,
    /// Suite d'adresse des mots (`q=…&`), vide sans mots.
    text_query: String,
    too_long: bool,
    by: &'static str,
    period: &'static str,
    /// Regroupements offerts : (nom dans l'URL, clé de traduction).
    ways: Vec<(&'static str, String)>,
    hits: Vec<Hit>,
    groups: Vec<Group>,
    /// Première ligne affichée : l'aperçu la montre d'abord.
    first: Option<Hit>,
    more: bool,
}

/// Paramètres de la page ; `None` : une valeur inconnue ou répétée.
fn parameters(uri: &Uri) -> Option<(String, GroupBy, Period)> {
    let (mut text, mut by, mut period) = (None, None, None);
    for (key, value) in url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()) {
        let slot_was_empty = match key.as_ref() {
            // Borné avant tout nettoyage : au-delà, ce ne sont plus des mots à chercher.
            "q" => text.replace(value.chars().take(limits::SEARCH_TEXT_MAX_CHARS * 4).collect()).is_none(),
            "by" => by.replace(GroupBy::parse(&value)?).is_none(),
            "period" => period.replace(Period::parse(&value)?).is_none(),
            _ => true,
        };
        if !slot_was_empty {
            return None;
        }
    }
    Some((text.unwrap_or_default(), by.unwrap_or(GroupBy::Tag), period.unwrap_or(Period::Recent)))
}

fn hit(row: &SearchRow, me: &str, prefix: &domain::ConversationPrefix, now: i64) -> Option<Hit> {
    let number = ConversationNumber::new(u64::try_from(row.number).ok()?).ok()?.to_text(prefix);
    let status = status_key(&row.status)?;
    let open = matches!(row.status.as_str(), "open" | "pending" | "snoozed");
    let (state_key, state_name) = match (open, row.assignee_id.as_deref()) {
        (false, _) => (Some(status), String::new()),
        (true, Some(id)) if id == me => (Some("search-mine"), String::new()),
        (true, Some(_)) => (None, neutralize_bidi(row.assignee.as_deref().unwrap_or_default())),
        (true, None) => (Some("search-free"), String::new()),
    };
    let name = neutralize_bidi(row.contact_name.as_deref().unwrap_or_default());
    let contact =
        if name.trim().is_empty() { neutralize_bidi(row.contact_email.as_deref().unwrap_or_default()) } else { name };
    let (when_count, when_key) = crate::inbox::when(row.updated_us, now);
    let (year, month, day) = domain::inbox::utc_date(row.updated_us);
    Some(Hit {
        number,
        contact,
        subject: neutralize_bidi(&row.subject),
        state_key,
        state_name,
        when_count,
        when_key,
        when_date: format!("{year:04}-{month:02}-{day:02}"),
        preview: row.preview.as_deref().and_then(crate::inbox::preview_text),
        messages: row.messages,
        open,
    })
}

/// Clés de regroupement d'une demande.
fn keys(row: &SearchRow, by: GroupBy) -> Vec<String> {
    let one = |value: Option<&str>| value.map(str::to_owned).into_iter().collect();
    match by {
        GroupBy::Tag => row.tags.clone(),
        GroupBy::Person if matches!(row.status.as_str(), "open" | "pending" | "snoozed") => {
            one(row.assignee_id.as_deref())
        }
        GroupBy::Person => vec!["~closed".to_owned()],
        GroupBy::Language => one(row.language.as_deref()),
        GroupBy::Status => vec![row.status.clone()],
        GroupBy::Nothing => Vec::new(),
    }
}

/// Titre d'un groupe, et la langue du titre quand c'est le nom d'une langue.
fn title(
    key: &str,
    by: GroupBy,
    assignee: Option<&str>,
    me: &str,
    tags: &[CatalogueTag],
    tr: &i18n::Tr<'_>,
) -> (String, Option<&'static str>) {
    let key_text = match (by, key) {
        (GroupBy::Nothing, _) => return (String::new(), None),
        (GroupBy::Tag, "") => "search-no-tag",
        (GroupBy::Tag, id) => {
            let tag = tags.iter().find(|t| t.id.as_uuid().to_string() == id);
            return (tag.map(|t| tag_label(t, tr.lang())).unwrap_or_default(), None);
        }
        (GroupBy::Person, "") => "search-free-group",
        (GroupBy::Person, "~closed") => "search-closed-group",
        (GroupBy::Person, id) if id == me => "search-mine",
        (GroupBy::Person, _) => return (neutralize_bidi(assignee.unwrap_or_default()), None),
        (GroupBy::Language, "") => "search-no-language",
        (GroupBy::Language, code) => {
            return known_language(code).map_or((code.to_owned(), None), |(code, name)| (name.to_owned(), Some(code)));
        }
        (GroupBy::Status, status) => status_key(status).unwrap_or_default(),
    };
    (tr.msg(key_text), None)
}

pub(crate) async fn page(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    let Some((raw, by, period)) = parameters(&uri) else { return StatusCode::BAD_REQUEST.into_response() };
    let principal = match signed_in(&state, &headers).await {
        Ok(Some((_, principal))) => principal,
        Ok(None) => return (StatusCode::SEE_OTHER, [(LOCATION, HeaderValue::from_static("/login"))]).into_response(),
        Err(error) => {
            tracing::error!(%error, "recherche : session illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let parsed = SearchText::parse(&raw);
    let too_long = parsed.is_err();
    let text = parsed.clone().ok().flatten();
    let now = state.clock.now();
    let found = async {
        let mut conn = state.pool.acquire().await?;
        let page = if too_long {
            store::search::SearchPage { rows: Vec::new(), more: false }
        } else {
            store::search::find(&mut conn, text.as_ref(), period.since(now)).await?
        };
        let catalogue = if by == GroupBy::Tag {
            store::tags::list(&mut conn).await.map_err(|_| store::conversation::RepoError::Corrupt)?
        } else {
            Vec::new()
        };
        Ok::<_, store::conversation::RepoError>((page, catalogue))
    };
    let (page, catalogue) = match found.await {
        Ok(found) => found,
        Err(error) => {
            tracing::error!(%error, "recherche illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let me = principal.agent().to_string();
    let prefix = &state.settings.conversation_prefix;
    let hits = page.rows.iter().map(|r| hit(r, &me, prefix, now.as_unix_micros())).collect::<Option<Vec<_>>>();
    let Some(hits) = hits else {
        tracing::error!("recherche : demande incohérente en base");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let grouped = search::group(&page.rows.iter().map(|r| keys(r, by)).collect::<Vec<_>>());
    let shown =
        if by == GroupBy::Nothing { usize::from(limits::SEARCH_RESULTS_MAX) } else { limits::SEARCH_GROUP_SHOWN };
    let text_shown = match &text {
        Some(text) => text.as_str().to_owned(),
        None if too_long => neutralize_bidi(&raw),
        None => String::new(),
    };
    let text_query = text.as_ref().map_or_else(String::new, |t| {
        format!("q={}&", url::form_urlencoded::byte_serialize(t.as_str().as_bytes()).collect::<String>())
    });
    with_csrf(&state, &headers, |tr, csrf_token| {
        let groups = grouped
            .into_iter()
            .map(|g| {
                let assignee = g.members.first().and_then(|i| page.rows.get(*i)).and_then(|r| r.assignee.as_deref());
                let (title, title_lang) = title(&g.key, by, assignee, &me, &catalogue, &tr);
                let open = g.members.iter().filter(|i| hits.get(**i).is_some_and(|h| h.open)).count();
                let pick = |list: &[usize]| list.iter().filter_map(|i| hits.get(*i).cloned()).collect::<Vec<_>>();
                let rest = pick(g.members.get(shown..).unwrap_or_default());
                let members = pick(g.members.get(..shown).unwrap_or(&g.members));
                Group { title, title_lang, open, shown: members, rest }
            })
            .collect::<Vec<_>>();
        let first = groups.first().and_then(|g| g.shown.first()).cloned();
        let ways = GroupBy::ALL.iter().map(|w| (w.as_str(), format!("search-by-{}", w.as_str()))).collect();
        render(&SearchPage {
            tr,
            csrf_token,
            text: text_shown,
            text_query,
            too_long,
            by: by.as_str(),
            period: period.as_str(),
            ways,
            hits,
            groups,
            first,
            more: page.more,
        })
    })
}
