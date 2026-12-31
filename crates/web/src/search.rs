//! Page « Demandes » (P1-T21e1, SPEC F-SEARCH-2, CIBLE écran 09) : chercher des demandes et les regrouper d'une seule
//! façon à la fois. Lecture seule, pour tout rôle connecté (droit D1). `?q=` les mots, `?by=` le regroupement,
//! `?period=` la période ; une valeur inconnue ou répétée est refusée (400). Des mots trop longs ne cherchent rien : la
//! page le dit et les garde dans le champ. Aucun script n'est nécessaire : l'aperçu montre d'abord la première demande,
//! `waqf-search.js` le fait suivre la ligne choisie au clavier ou à la souris. Pour qui peut traiter les demandes, chaque
//! ligne a une case et la page porte les gestes en lot (P1-T21e2, `search_bulk`) ; `?did=&changed=&same=` est leur
//! compte rendu.

use askama::Template;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use domain::authz::{can_assign, can_bulk_reply};
use domain::inbox::neutralize_bidi;
use domain::search::{self, Filter, GroupBy, Period, Query, QueryError, SearchText};
use domain::{ConversationNumber, limits};
use store::search::SearchRow;
use store::tags::{CatalogueTag, TagState};

use crate::bulletins_page::{choices, title as bulletin_title};
use crate::conversation_page::{known_language, tag_label};
use crate::inbox::Nav;
use crate::inbox::status_key;
use crate::search_articles::{self, Article};
use crate::session::Signed;
use crate::{AppState, assets, i18n, render, with_nav};

/// Touches de la page, pour l'aide : (touche, clé de traduction).
const SHORTCUTS: [(&str, &str); 7] = [
    ("j", "shortcut-next"),
    ("k", "shortcut-previous"),
    ("x", "search-bulk-key"),
    ("/", "search-label"),
    ("Esc", "search-back"),
    ("Ctrl K", "shortcut-palette"),
    ("?", "shortcut-help"),
];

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
    /// Version montrée : la case d'un geste en lot la renvoie (`WS-12:3`).
    version: i64,
    /// Copie d'une ligne déjà montrée dans un groupe précédent : sa case n'est pas envoyée, le script la synchronise.
    twin: bool,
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
    nav: Nav,
    csrf_token: String,
    /// Mots tels qu'affichés dans le champ (déjà nettoyés, ou tels que reçus s'ils sont trop longs).
    text: String,
    /// Suite d'adresse des mots (`q=…&`), vide sans mots.
    text_query: String,
    /// Recherche refusée (trop longue, filtre mal formé ou répété) : clé du message, rien n'est cherché.
    error: Option<&'static str>,
    by: &'static str,
    period: &'static str,
    /// Regroupements offerts : (nom dans l'URL, clé de traduction).
    ways: Vec<(&'static str, String)>,
    hits: Vec<Hit>,
    groups: Vec<Group>,
    /// Articles d'aide qui contiennent les mots, à part des demandes (`search_articles`).
    articles: Vec<Article>,
    /// Première ligne affichée : l'aperçu la montre d'abord.
    first: Option<Hit>,
    more: bool,
    /// Cases et gestes en lot : seulement pour qui peut traiter les demandes.
    can_bulk: bool,
    /// Touches de la page ; cocher seulement pour qui a des cases.
    shortcuts: Vec<(&'static str, &'static str)>,
    /// Étiquettes actives et personnes qui peuvent recevoir des demandes : (identifiant, nom).
    bulk_tags: Vec<(String, String)>,
    bulk_people: Vec<(String, String)>,
    /// Bulletins publiés, et ceux qui sont clos avec des demandes qui attendent la réponse groupée (D24, P4-T4c).
    bulk_bulletins: Vec<(String, String)>,
    to_answer: Vec<(String, String)>,
    /// Compte rendu d'un geste en lot : (clé de traduction, demandes changées, restées telles quelles).
    report: Option<Done>,
}

/// Compte rendu affiché : (clé de traduction, demandes changées, restées telles quelles).
type Done = (&'static str, usize, usize);

/// Compte rendu d'un geste en lot lu dans l'adresse : les trois champs ensemble, ou aucun.
#[derive(Default)]
struct Report {
    did: Option<&'static str>,
    changed: Option<usize>,
    same: Option<usize>,
}

impl Report {
    fn count(value: &str) -> Option<usize> {
        // Vide : `parse` le refuse ; un signe `+` qu'il accepterait est refusé ici.
        let digits = value.bytes().all(|b| b.is_ascii_digit());
        digits.then(|| value.parse().ok()).flatten().filter(|n| *n <= limits::BULK_PICKS_MAX)
    }

    fn done(self) -> Option<Option<Done>> {
        match (self.did, self.changed, self.same) {
            (None, None, None) => Some(None),
            (Some(did), Some(changed), Some(same)) => Some(Some((did, changed, same))),
            _ => None,
        }
    }
}

/// Paramètres de la page ; `None` : une valeur inconnue ou répétée.
fn parameters(uri: &Uri) -> Option<(String, GroupBy, Period, Option<Done>)> {
    let (mut text, mut by, mut period) = (None, None, None);
    let mut report = Report::default();
    for (key, value) in url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()) {
        let slot_was_empty = match key.as_ref() {
            // Borné avant tout nettoyage : au-delà, ce ne sont plus des mots à chercher.
            "q" => text.replace(value.chars().take(limits::SEARCH_TEXT_MAX_CHARS * 4).collect()).is_none(),
            "by" => by.replace(GroupBy::parse(&value)?).is_none(),
            "period" => period.replace(Period::parse(&value)?).is_none(),
            "did" => {
                let key = match value.as_ref() {
                    "tag" => "search-bulk-tagged",
                    "assign" => "search-bulk-assigned",
                    "bulletin" => "search-bulk-linked",
                    "bulletin-none" => "search-bulk-unlinked",
                    _ => return None,
                };
                report.did.replace(key).is_none()
            }
            "changed" => report.changed.replace(Report::count(&value)?).is_none(),
            "same" => report.same.replace(Report::count(&value)?).is_none(),
            _ => true,
        };
        if !slot_was_empty {
            return None;
        }
    }
    Some((text.unwrap_or_default(), by.unwrap_or(GroupBy::Tag), period.unwrap_or(Period::Recent), report.done()?))
}

/// Clé du message d'une recherche refusée.
fn refusal(error: QueryError) -> &'static str {
    match error {
        QueryError::Malformed(Filter::Tag) => "search-tag-malformed",
        QueryError::Malformed(Filter::Lang) => "search-lang-malformed",
        QueryError::Malformed(Filter::From) => "search-from-malformed",
        QueryError::Repeated(Filter::Tag) => "search-tag-repeated",
        QueryError::Repeated(Filter::Lang) => "search-lang-repeated",
        QueryError::Repeated(Filter::From) => "search-from-repeated",
        QueryError::Empty => "search-nothing",
    }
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
        version: row.version,
        twin: false,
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

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let Some((raw, by, period, report)) = parameters(&uri) else { return StatusCode::BAD_REQUEST.into_response() };
    let parsed = SearchText::parse(&raw);
    let too_long = parsed.is_err();
    let text = parsed.clone().ok().flatten();
    let query = match &parsed {
        Err(_) => Err("search-too-long"),
        Ok(Some(text)) => {
            Query::parse(text).map(|query| query.or_number(&state.settings.conversation_prefix)).map_err(refusal)
        }
        Ok(None) => Ok(Query::default()),
    };
    let can_bulk = can_assign(&principal).is_ok();
    let now = state.clock.now();
    let requests = async {
        let mut conn = state.pool.acquire().await?;
        let page = match &query {
            Ok(query) => store::search::find(&mut conn, query, period.since(now)).await?,
            Err(_) => store::search::SearchPage { rows: Vec::new(), more: false },
        };
        let catalogue = if by == GroupBy::Tag || can_bulk {
            store::tags::list(&mut conn).await.map_err(|_| store::conversation::RepoError::Corrupt)?
        } else {
            Vec::new()
        };
        let people = if can_bulk { store::agents::assignable(&mut conn).await? } else { Vec::new() };
        let bulletins = if can_bulk {
            // Un bulletin illisible n'empêche pas de chercher.
            store::bulletins::list(&mut conn, now).await.unwrap_or_else(|error| {
                tracing::error!(%error, "recherche : bulletins illisibles");
                Vec::new()
            })
        } else {
            Vec::new()
        };
        let to_answer = if can_bulk_reply(&principal).is_ok() {
            store::bulletin_reply::to_answer(&mut conn).await?
        } else {
            Vec::new()
        };
        Ok::<_, store::conversation::RepoError>((page, catalogue, people, bulletins, to_answer))
    };
    // En même temps : la lecture des articles ne s'ajoute pas à celle des demandes, et sa panne ne la touche pas.
    let (found, articles) = tokio::join!(requests, search_articles::find(&state, &principal, query.as_ref().ok(), now));
    let (page, catalogue, people, bulletins, to_answer) = match found {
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
    with_nav(&state, &headers, &principal, "", |tr, csrf_token, nav| {
        let mut groups = grouped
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
        // Une seule case envoyée par demande, celle de sa première ligne dans l'ordre de la page.
        let mut seen = std::collections::HashSet::new();
        for g in &mut groups {
            for h in g.shown.iter_mut().chain(g.rest.iter_mut()) {
                h.twin = !seen.insert(h.number.clone());
            }
        }
        let first = groups.first().and_then(|g| g.shown.first()).cloned();
        let bulk_tags = catalogue
            .iter()
            .filter(|t| can_bulk && t.state == TagState::Active)
            .map(|t| (t.id.as_uuid().to_string(), tag_label(t, tr.lang())))
            .collect();
        let bulk_people = people.iter().map(|a| {
            let name = neutralize_bidi(&a.display_name);
            (a.id.clone(), if a.available { name } else { format!("{name} ({})", tr.msg("absent-away")) })
        });
        let bulk_people = bulk_people.collect();
        let bulk_bulletins = choices(&tr, &bulletins, now);
        let to_answer = bulletins.iter().filter(|b| to_answer.contains(&b.id));
        let to_answer = to_answer.map(|b| (b.id.as_uuid().to_string(), bulletin_title(&tr, b))).collect();
        let ways = GroupBy::ALL.iter().map(|w| (w.as_str(), format!("search-by-{}", w.as_str()))).collect();
        render(&SearchPage {
            nav,
            tr,
            csrf_token,
            text: text_shown,
            text_query,
            error: query.err(),
            by: by.as_str(),
            period: period.as_str(),
            ways,
            hits,
            groups,
            first,
            more: page.more,
            articles,
            can_bulk,
            shortcuts: SHORTCUTS.into_iter().filter(|(key, _)| can_bulk || *key != "x").collect(),
            bulk_tags,
            bulk_people,
            bulk_bulletins,
            to_answer,
            report,
        })
    })
    .await
}
