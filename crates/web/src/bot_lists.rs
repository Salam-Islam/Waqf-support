//! Listes sans demande (P5-T16c, F-BOT-17, BOT §17) : `GET /bot/lists` montre les entrées de toutes les listes ou d'une seule, par
//! état ou par mots, pour qui traite les demandes (`CanHandleLists`, D2) ; 404 pour les autres. Créer, renommer et archiver une
//! liste demande de pouvoir modifier le bot (`CanEditBot`, D10).

use askama::Template;
use axum::body::Bytes;
use axum::extract::{FromRequestParts, Path, RawQuery, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{CanEditBot, CanHandleLists, Principal, can_edit_bot, can_handle_lists};
use domain::bot::list::{EntryStatus, ListName};
use domain::search::SearchText;
use domain::{BotListId, limits};
use store::bot_entries::{self, Asked, Place};
use store::bot_lists::{self, BotList, ExportKey, ListError};
use store::conversation::RepoError;
use store::sessions::ReauthPurpose;

use crate::admin_tags::field;
use crate::bot_entries::{Row, row};
use crate::help_history::parameter;
use crate::inbox::Nav;
use crate::login::refused;
use crate::rate_limit::Verdict;
use crate::reauth::presented;
use crate::reports::{csv_file, quoted};
use crate::response_list::language_name;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

/// Qui lit et traite les listes, et peut-être les crée ; extrait après la session.
pub(crate) struct Team {
    pub(crate) handle: CanHandleLists,
    pub(crate) edit: Option<CanEditBot>,
    pub(crate) principal: Principal,
}

impl FromRequestParts<AppState> for Team {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let Signed { principal, .. } = Signed::from_request_parts(parts, state).await?;
        let handle = can_handle_lists(&principal).map_err(|_| StatusCode::NOT_FOUND.into_response())?;
        Ok(Self { handle, edit: can_edit_bot(&principal).ok(), principal })
    }
}

/// Ce que l'adresse demande.
#[derive(Default)]
struct Filter {
    asked: Asked,
    /// Les mots tels que tapés, montrés à nouveau.
    typed: String,
    too_long: bool,
}

impl Filter {
    /// `None` : une adresse que l'écran n'écrit pas.
    fn read(query: Option<&str>) -> Option<Self> {
        let given = |name: &str| parameter(query, name).filter(|value| !value.is_empty());
        let list = given("list").map(|id| BotListId::parse(&id)).transpose().ok()?;
        let status = given("status").map(|code| EntryStatus::parse(&code).ok_or(())).transpose().ok()?;
        let after = given("after").map(|place| Place::parse(&place).ok_or(())).transpose().ok()?;
        let typed: String =
            given("q").unwrap_or_default().chars().take(limits::SEARCH_TEXT_MAX_CHARS.saturating_mul(4)).collect();
        let (words, too_long) = SearchText::parse(&typed).map_or((None, true), |words| (words, false));
        Some(Self { asked: Asked { list, status, words, after, beside: None }, typed, too_long })
    }

    /// La même recherche, dans cette liste et à partir de là.
    fn address(&self, list: Option<BotListId>, after: Option<Place>) -> String {
        format!("/bot/lists?{}", self.query(list, after))
    }

    fn query(&self, list: Option<BotListId>, after: Option<Place>) -> String {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        let list = list.map(|id| id.as_uuid().to_string());
        let after = after.map(|place| place.code());
        let status = self.asked.status.map(EntryStatus::as_str);
        let typed = Some(self.typed.as_str()).filter(|typed| !typed.is_empty());
        for (name, value) in [("list", list.as_deref()), ("status", status), ("q", typed), ("after", after.as_deref())]
        {
            if let Some(value) = value {
                query.append_pair(name, value);
            }
        }
        query.finish()
    }
}

/// Une liste, dans la navigation et dans « Gérer les listes ».
struct Line {
    id: String,
    name: String,
    archived: bool,
    unread: i64,
    /// Nombre d'entrées, si elle est bientôt pleine.
    nearly_full: Option<i64>,
    online: bool,
    here: bool,
    href: String,
}

/// Pourquoi un geste sur une liste est refusé.
#[derive(Default)]
struct Refused {
    why: Option<&'static str>,
    /// Nom tapé, s'il y en avait un.
    name: Option<String>,
    /// La liste visée ; `None` : la nouvelle.
    list: Option<String>,
}

#[derive(Template)]
#[template(path = "bot_lists.html")]
struct ListsPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    lines: Vec<Line>,
    all: String,
    /// La liste montrée ; `None` : toutes.
    here: Option<String>,
    statuses: [(EntryStatus, &'static str, bool); 4],
    any_status: bool,
    typed: String,
    too_long: bool,
    rows: Vec<Row>,
    newest: Option<String>,
    older: Option<String>,
    /// La page qui exporte cette recherche ; `None` : rien à exporter.
    export: Option<String>,
    manages: bool,
    /// Une entrée vient d'être supprimée.
    gone: bool,
    refused: Refused,
}

#[derive(Template)]
#[template(path = "bot_lists_export.html")]
struct ExportPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    back: String,
    /// La liste exportée ; `None` : toutes.
    list: Option<String>,
    status: Option<&'static str>,
    typed: String,
}

pub(crate) fn status_key(status: EntryStatus) -> &'static str {
    match status {
        EntryStatus::New => "lists-new",
        EntryStatus::Selected => "lists-selected",
        EntryStatus::Done => "lists-done",
        EntryStatus::Discarded => "lists-discarded",
    }
}

fn line(list: BotList, filter: &Filter) -> Line {
    Line {
        id: list.id.as_uuid().to_string(),
        name: list.name.as_str().to_owned(),
        archived: list.archived,
        unread: list.unread,
        nearly_full: list.nearly_full().then_some(list.entries),
        online: list.online,
        here: filter.asked.list == Some(list.id),
        href: filter.address(Some(list.id), None),
    }
}

pub(crate) fn internal(error: &dyn std::fmt::Display) -> Response {
    tracing::error!(%error, "listes sans demande : erreur");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

/// Le code d'un refus, et la phrase si la page l'explique.
pub(crate) fn explained(error: &ListError) -> (StatusCode, Option<&'static str>) {
    let why = match error {
        ListError::NameTaken => "lists-taken",
        ListError::Full => "lists-full",
        ListError::Stale | ListError::Grouped | ListError::CannotGroup => "lists-stale",
        ListError::CannotAsk => "lists-cannot-ask",
        ListError::Gone => return (StatusCode::NOT_FOUND, None),
        ListError::Reauth => return (StatusCode::UNAUTHORIZED, None),
        ListError::Session(_) | ListError::AuditEntry(_) | ListError::Audit(_) | ListError::Store(_) => {
            tracing::error!(%error, "listes sans demande : erreur");
            return (StatusCode::INTERNAL_SERVER_ERROR, None);
        }
    };
    (StatusCode::CONFLICT, Some(why))
}

/// Après un geste, htmx va à cette page.
pub(crate) fn go(address: &str) -> Response {
    no_store([("HX-Redirect", address)].into_response())
}

async fn show(
    state: &AppState,
    headers: &HeaderMap,
    team: &Team,
    filter: Filter,
    (gone, refused): (bool, Refused),
) -> Response {
    let read = async {
        let mut conn = state.pool.acquire().await?;
        let lists = bot_lists::lists(&mut conn).await?;
        // Des mots trop longs ne se cherchent pas : rien, plutôt que tout.
        let page = match filter.too_long {
            true => bot_entries::Page { entries: Vec::new(), more: false },
            false => bot_entries::page(&mut conn, &team.handle, &filter.asked).await?,
        };
        Ok::<_, RepoError>((lists, page))
    };
    let (lists, page) = match read.await {
        Ok(read) => read,
        Err(error) => return internal(&error),
    };
    let here = filter.asked.list;
    if here.is_some_and(|here| lists.iter().all(|list| list.id != here)) {
        return StatusCode::NOT_FOUND.into_response();
    }
    with_nav(state, headers, &team.principal, "/bot", |tr, csrf_token, nav| {
        let last = page.entries.last().filter(|_| page.more).map(|entry| entry.place);
        render(&ListsPage {
            lines: lists.into_iter().map(|list| line(list, &filter)).collect(),
            all: filter.address(None, None),
            here: here.map(|id| id.as_uuid().to_string()),
            statuses: EntryStatus::ALL.map(|status| (status, status_key(status), filter.asked.status == Some(status))),
            any_status: filter.asked.status.is_none(),
            too_long: filter.too_long,
            export: page.entries.first().map(|_| format!("/bot/lists/export?{}", filter.query(here, None))),
            rows: page
                .entries
                .into_iter()
                .map(|entry| row(&tr, &state.settings.conversation_prefix, entry, here.is_none()))
                .collect(),
            newest: filter.asked.after.map(|_| filter.address(here, None)),
            older: last.map(|place| filter.address(here, Some(place))),
            manages: team.edit.is_some(),
            typed: filter.typed,
            gone,
            refused,
            tr,
            nav,
            csrf_token,
        })
    })
    .await
}

pub(crate) async fn page(
    State(state): State<AppState>,
    team: Team,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let Some(filter) = Filter::read(query.as_deref()) else { return StatusCode::NOT_FOUND.into_response() };
    let gone = parameter(query.as_deref(), "gone").is_some();
    show(&state, &headers, &team, filter, (gone, Refused::default())).await
}

/// Ce que l'export contiendra, et la clé d'accès à donner : le fichier porte les adresses des visiteurs.
pub(crate) async fn export_page(
    State(state): State<AppState>,
    team: Team,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let Some(filter) = Filter::read(query.as_deref()).filter(|filter| !filter.too_long) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let lists = match async { bot_lists::lists(&mut *state.pool.acquire().await?).await }.await {
        Ok(lists) => lists,
        Err(error) => return internal(&error),
    };
    let here = filter.asked.list;
    let list = lists.into_iter().find(|list| here == Some(list.id)).map(|list| list.name.as_str().to_owned());
    if here.is_some() && list.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    with_nav(&state, &headers, &team.principal, "/bot", |tr, csrf_token, nav| {
        render(&ExportPage {
            tr,
            nav,
            csrf_token,
            purpose: "export_lists",
            back: filter.address(here, None),
            list,
            status: filter.asked.status.map(status_key),
            typed: filter.typed,
        })
    })
    .await
}

/// Les entrées de cette recherche, sans pages, pour un tableur. Même droit que l'écran, avec la clé d'accès signée pour ce geste ;
/// limité par compte et noté au journal, comme l'export des chiffres.
pub(crate) async fn export(
    State(state): State<AppState>,
    Signed { session, .. }: Signed,
    team: Team,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let Some(filter) = Filter::read(query.as_deref()).filter(|filter| !filter.too_long) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(token) = presented(&headers, ReauthPurpose::ExportLists) else { return refused(&state, &headers) };
    let (tr, now) = (state.i18n.negotiate(&headers), state.clock.now());
    if state.exports.hit(team.principal.agent(), now) == Verdict::Limited {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    // Chacun son tour : le fichier est fait en mémoire.
    let _turn = state.list_exports.acquire().await;
    let read = async {
        let mut conn = state.pool.acquire().await?;
        let key = ExportKey { session: &session, token: &token };
        bot_lists::export(&mut conn, &team.handle, &filter.asked, key, now).await
    };
    let lines = match read.await {
        Ok(Some(lines)) => lines,
        // Trop d'entrées : la page le dit.
        Ok(None) => return StatusCode::CONFLICT.into_response(),
        Err(ListError::Reauth) => return refused(&state, &headers),
        Err(error) => return internal(&error),
    };
    let titles = ["sent", "list", "status", "language", "text", "email", "note", "times", "grouped"];
    let head = titles.map(|title| quoted(&tr.msg(&format!("lists-csv-{title}")))).to_vec();
    let rows = lines.iter().map(|line| {
        let (status, language) = (tr.msg(status_key(line.status)), language_name(&tr, line.locale.as_str()));
        let note = line.note.as_deref().unwrap_or_default();
        let cells = [&line.at, &line.list_name, &status, &language, &line.text, &line.email, note];
        let grouped = if line.grouped { tr.msg("lists-csv-grouped-yes") } else { String::new() };
        cells.map(quoted).into_iter().chain([(line.duplicates + 1).to_string(), quoted(&grouped)]).collect()
    });
    let headers =
        [(CONTENT_TYPE, "text/csv; charset=utf-8"), (CONTENT_DISPOSITION, "attachment; filename=\"waqf-lists.csv\"")];
    no_store((headers, csv_file(std::iter::once(head).chain(rows), &tr)).into_response())
}

/// La réponse à un geste sur une liste : la page de la liste, ou le refus au-dessus du nom tapé.
async fn answer(
    (state, headers, team): (&AppState, &HeaderMap, &Team),
    done: Result<BotListId, ListError>,
    typed: (Option<String>, Option<String>),
) -> Response {
    let (status, why) = match done {
        Ok(id) => return go(&Filter::default().address(Some(id), None)),
        Err(error) => match explained(&error) {
            (status, Some(why)) => (status, why),
            (status, None) => return status.into_response(),
        },
    };
    refuse((state, headers, team), status, why, typed).await
}

async fn refuse(
    (state, headers, team): (&AppState, &HeaderMap, &Team),
    status: StatusCode,
    why: &'static str,
    (name, list): (Option<String>, Option<String>),
) -> Response {
    let refused = Refused { why: Some(why), name, list };
    // La page d'où part le geste, avec sa recherche.
    let current = headers.get("HX-Current-URL").and_then(|value| value.to_str().ok());
    let query = current.and_then(|address| address.split_once('?')).map(|(_, query)| query);
    let mut page = show(state, headers, team, Filter::read(query).unwrap_or_default(), (false, refused)).await;
    if page.status().is_success() {
        *page.status_mut() = status;
    }
    page
}

pub(crate) async fn create(State(state): State<AppState>, team: Team, headers: HeaderMap, form: Bytes) -> Response {
    let Some(cap) = &team.edit else { return StatusCode::FORBIDDEN.into_response() };
    let typed = field(&form, "name");
    let on = (&state, &headers, &team);
    let Ok(name) = ListName::parse(&typed) else {
        return refuse(on, StatusCode::UNPROCESSABLE_ENTITY, "lists-name-invalid", (Some(typed), None)).await;
    };
    let done = async { bot_lists::create(&mut *state.pool.acquire().await?, cap, &name, state.clock.now()).await };
    answer(on, done.await, (Some(typed), None)).await
}

/// `rename`, `archive` ou `restore`.
pub(crate) async fn gesture(
    State(state): State<AppState>,
    team: Team,
    Path((id, gesture)): Path<(String, String)>,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Some(cap) = &team.edit else { return StatusCode::FORBIDDEN.into_response() };
    let Ok(id) = BotListId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let on = (&state, &headers, &team);
    let mut typed = (None, Some(id.as_uuid().to_string()));
    let archived = match gesture.as_str() {
        "rename" => None,
        "archive" => Some(true),
        "restore" => Some(false),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let done = match archived {
        Some(archived) => {
            let now = state.clock.now();
            async { bot_lists::archive(&mut *state.pool.acquire().await?, cap, id, archived, now).await }.await
        }
        None => {
            let name = field(&form, "name");
            typed.0 = Some(name.clone());
            let Ok(name) = ListName::parse(&name) else {
                return refuse(on, StatusCode::UNPROCESSABLE_ENTITY, "lists-name-invalid", typed).await;
            };
            async { bot_lists::rename(&mut *state.pool.acquire().await?, cap, id, &name).await }.await
        }
    };
    answer(on, done.map(|()| id), typed).await
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use store::bot_lists::ListError;
    use store::conversation::RepoError;

    use super::explained;

    #[test]
    fn ac_p5_t16_each_refusal_has_its_answer() {
        let conflict = StatusCode::CONFLICT;
        for (error, said) in [
            (ListError::NameTaken, (conflict, Some("lists-taken"))),
            (ListError::Full, (conflict, Some("lists-full"))),
            (ListError::Stale, (conflict, Some("lists-stale"))),
            (ListError::Grouped, (conflict, Some("lists-stale"))),
            (ListError::CannotGroup, (conflict, Some("lists-stale"))),
            (ListError::CannotAsk, (conflict, Some("lists-cannot-ask"))),
            (ListError::Reauth, (StatusCode::UNAUTHORIZED, None)),
            (ListError::Gone, (StatusCode::NOT_FOUND, None)),
            (ListError::Store(RepoError::Corrupt), (StatusCode::INTERNAL_SERVER_ERROR, None)),
        ] {
            assert_eq!(explained(&error), said, "{error}");
        }
    }
}
