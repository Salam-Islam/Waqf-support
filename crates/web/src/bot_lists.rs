//! Listes sans demande (P5-T16c1, F-BOT-17, BOT §17) : `GET /bot/lists` montre les entrées de toutes les listes ou d'une seule, par
//! état ou par mots, pour qui traite les demandes (`CanHandleLists`, D2) ; 404 pour les autres.

use askama::Template;
use axum::extract::{FromRequestParts, RawQuery, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{CanHandleLists, Principal, can_handle_lists};
use domain::bot::list::EntryStatus;
use domain::search::SearchText;
use domain::{BotListId, limits};
use store::bot_entries::{self, Asked, Place};
use store::bot_lists::{self, BotList};
use store::conversation::RepoError;

use crate::bot_entries::{Row, row};
use crate::help_history::parameter;
use crate::inbox::Nav;
use crate::session::Signed;
use crate::{AppState, assets, i18n, render, with_nav};

/// Qui lit les listes ; extrait après la session.
pub(crate) struct Team {
    pub(crate) handle: CanHandleLists,
    pub(crate) principal: Principal,
}

impl FromRequestParts<AppState> for Team {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let Signed { principal, .. } = Signed::from_request_parts(parts, state).await?;
        let handle = can_handle_lists(&principal).map_err(|_| StatusCode::NOT_FOUND.into_response())?;
        Ok(Self { handle, principal })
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
        format!("/bot/lists?{}", query.finish())
    }
}

/// Une liste, dans la navigation.
struct Line {
    name: String,
    archived: bool,
    unread: i64,
    here: bool,
    href: String,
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
        name: list.name.as_str().to_owned(),
        archived: list.archived,
        unread: list.unread,
        here: filter.asked.list == Some(list.id),
        href: filter.address(Some(list.id), None),
    }
}

pub(crate) fn internal(error: &dyn std::fmt::Display) -> Response {
    tracing::error!(%error, "listes sans demande : erreur");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

pub(crate) async fn page(
    State(state): State<AppState>,
    team: Team,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let Some(filter) = Filter::read(query.as_deref()) else { return StatusCode::NOT_FOUND.into_response() };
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
    with_nav(&state, &headers, &team.principal, "/bot", |tr, csrf_token, nav| {
        let last = page.entries.last().filter(|_| page.more).map(|entry| entry.place);
        render(&ListsPage {
            lines: lists.into_iter().map(|list| line(list, &filter)).collect(),
            all: filter.address(None, None),
            here: here.map(|id| id.as_uuid().to_string()),
            statuses: EntryStatus::ALL.map(|status| (status, status_key(status), filter.asked.status == Some(status))),
            any_status: filter.asked.status.is_none(),
            too_long: filter.too_long,
            rows: page.entries.into_iter().map(|entry| row(&tr, entry, here.is_none())).collect(),
            newest: filter.asked.after.map(|_| filter.address(here, None)),
            older: last.map(|place| filter.address(here, Some(place))),
            typed: filter.typed,
            tr,
            nav,
            csrf_token,
        })
    })
    .await
}
