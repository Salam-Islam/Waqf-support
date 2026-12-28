//! « À faire » du bot (P5-T5d, F-BOT-8, BOT §13). `/bot/todo` montre les signalements qui attendent une réponse à qui suit le bot (D8),
//! et les réponses données à ceux de la personne ; un rédacteur y dit ce qu'il en a fait (D10). Puis ce que `bot_due` relève dans le
//! bot en préparation.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{CanFollowBot, Principal, can_edit_bot, can_follow_bot};
use domain::bot::graph::Graph;
use domain::bot::report::{ReportOutcome, ReportReason};
use domain::bot::review::{Late, Standing};
use domain::{BotReportId, ResponseId, Timestamp};
use store::bot_reports::{self, Report, ReportError};
use store::bot_reviews;

use crate::admin_tags::field;
use crate::bot_canvas::Reader;
use crate::bot_due::{self, Due, Places, due};
use crate::bot_figures::Recent;
use crate::bot_history::{failed, not_found};
use crate::bot_names::{Cited, ReadError};
use crate::help_history::parameter;
use crate::inbox::{Nav, iso_minute};
use crate::reports::date;
use crate::response_list::language_name;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

pub(crate) fn outcome_key(outcome: &ReportOutcome) -> &'static str {
    match outcome {
        ReportOutcome::Fixed => "bot-report-outcome-fixed",
        ReportOutcome::UpToDate => "bot-report-outcome-up-to-date",
        ReportOutcome::Duplicate => "bot-report-outcome-duplicate",
        ReportOutcome::Intended => "bot-report-outcome-intended",
    }
}

pub(crate) fn reason_text(tr: &i18n::Tr<'_>, reason: ReportReason) -> String {
    match reason {
        ReportReason::Outdated => tr.msg("bot-report-outdated"),
        ReportReason::NoAnswer => tr.msg("bot-report-no-answer"),
        ReportReason::Translation(locale) => tr.with("bot-report-translation", language_name(tr, locale.as_str())),
    }
}

/// Heure pour `datetime`, puis telle qu'écrite (UTC).
type At = (Option<String>, String);

fn when(at: String) -> At {
    (iso_minute(&at), at)
}

/// Un signalement prêt pour l'affichage.
pub(crate) struct Line {
    id: String,
    pub(crate) block: u32,
    /// Parcours et nom du bloc aujourd'hui ; `None` : il n'est plus dans les changements en attente.
    place: Option<(u32, String)>,
    pub(crate) reason: String,
    pub(crate) comment: Option<String>,
    pub(crate) author: String,
    pub(crate) at: At,
    pub(crate) version: Option<u64>,
    settled: Option<(&'static str, String, At)>,
}

pub(crate) fn line(tr: &i18n::Tr<'_>, places: &Places, report: Report) -> Line {
    Line {
        id: report.id.as_uuid().to_string(),
        block: report.block.get(),
        place: places.get(&report.block).cloned(),
        reason: reason_text(tr, report.reason),
        comment: report.comment,
        author: report.author,
        at: when(report.at),
        version: report.version,
        settled: report.settled.map(|s| (outcome_key(&s.outcome), s.by, when(s.at))),
    }
}

pub(crate) async fn pending(conn: &mut sqlx::PgConnection, graph: &Graph) -> Result<Cited, ReadError> {
    let ids: Vec<ResponseId> =
        graph.flows().iter().flat_map(|flow| &flow.blocks).filter_map(|block| block.kind.response()).collect();
    Cited::read(conn, &ids, &[graph]).await
}

/// L'erreur ne porte aucun commentaire.
pub(crate) fn internal(error: &ReportError) -> Response {
    tracing::error!(%error, "signalement du bot : erreur");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

/// Un écran que beaucoup quittent sans suite, ou une réponse qui mène souvent à l'équipe (P5-T8b3).
struct Look {
    block: u32,
    place: Option<(u32, String)>,
    why: String,
}

/// Où en est la revue du bot (P5-T8b3b) : ce qu'on en dit, le retard, la dernière (jour et auteur).
struct Review {
    says: String,
    late: Option<&'static str>,
    last: Option<(String, String)>,
}

/// `None` : l'organisation n'en veut pas.
fn review(tr: &i18n::Tr<'_>, standing: Standing, last: Option<(Timestamp, String)>) -> Option<Review> {
    let day = |at: Timestamp| tr.day(&date(at.as_unix_micros()));
    let says = match standing {
        Standing::Off => return None,
        Standing::First => String::new(),
        Standing::Next(at) => tr.with("bot-review-next", day(at)),
        Standing::Due(since, _) => tr.with("bot-review-due", day(since)),
    };
    Some(Review { says, late: late(standing), last: last.map(|(at, by)| (day(at), by)) })
}

/// Rappel d'une revue en retard.
fn late(standing: Standing) -> Option<&'static str> {
    match standing {
        Standing::Due(_, Late::Week) => Some("bot-review-late-7"),
        Standing::Due(_, Late::Fortnight) => Some("bot-review-late-14"),
        _ => None,
    }
}

#[derive(Template)]
#[template(path = "bot_todo.html")]
struct TodoPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    edits: bool,
    due: Due,
    look: Vec<Look>,
    /// Pourquoi on ne sait pas quels écrans regarder.
    unread: Option<&'static str>,
    review: Option<Review>,
    open: Vec<Line>,
    answered: Vec<Line>,
    error: Option<&'static str>,
    /// Ce qui vient d'être fait.
    done: Option<&'static str>,
}

async fn list(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    refused: Option<(StatusCode, &'static str)>,
    done: Option<&'static str>,
) -> Response {
    let Ok(cap) = can_follow_bot(principal) else { return not_found() };
    let read = async {
        let mut conn = state.pool.acquire().await?;
        let open = bot_reports::open(&mut conn, &cap).await?;
        let answered = bot_reports::answered(&mut conn, &cap, state.clock.now()).await?;
        let due = bot_due::read(state, &mut conn, &cap).await?;
        let review = standing(state, &mut conn, &cap).await?;
        Ok::<_, ReadError>((open, answered, due, review))
    };
    let (open, answered, read, (standing, last)) = match read.await {
        Ok(read) => read,
        Err(error) => return failed(&error),
    };
    let recent = if read.is_some() { Some(Recent::read(state, principal, true).await) } else { None };
    let edits = can_edit_bot(principal).is_ok();
    let mut res = with_nav(state, headers, principal, "/bot", |tr, csrf_token, nav| {
        let names = read.as_ref().map(|read| read.cited.clone().names(&tr)).unwrap_or_default();
        let readers: Vec<Reader<'_>> = read
            .iter()
            .flat_map(|read| read.graph.flows().iter().map(|flow| (&read.graph, flow.id)))
            .filter_map(|(graph, flow)| Reader::new(graph, flow, &names, &tr))
            .collect();
        let named = |reader: &Reader<'_>| -> Vec<_> {
            let flow = reader.flow;
            flow.blocks.iter().map(|block| (block.id, (flow.id.get(), reader.title(block)))).collect()
        };
        let places: Places = readers.iter().flat_map(named).collect();
        let due =
            read.as_ref().zip(readers.first()).map(|(read, reader)| due(read, reader, &places)).unwrap_or_default();
        let looked = read.as_ref().zip(recent).map(|(read, recent)| recent.to_look_at(&read.graph, &tr));
        let (look, unread) = match looked.unwrap_or_else(|| Ok(Vec::new())) {
            Ok(look) => (look, None),
            Err(why) => (Vec::new(), Some(why)),
        };
        let look = look.into_iter();
        let look = look.map(|(id, why)| Look { block: id.get(), place: places.get(&id).cloned(), why }).collect();
        let lines = |reports: Vec<Report>| reports.into_iter().map(|report| line(&tr, &places, report)).collect();
        let (open, answered) = (lines(open), lines(answered));
        let review = review(&tr, standing, last);
        let error = refused.map(|(_, key)| key);
        render(&TodoPage { tr, nav, csrf_token, edits, due, look, unread, review, open, answered, error, done })
    })
    .await;
    if let Some((status, _)) = refused.filter(|_| res.status().is_success()) {
        *res.status_mut() = status;
    }
    res
}

pub(crate) async fn todo(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let said = [("done", "bot-todo-done"), ("reviewed", "bot-review-saved")];
    let done = said.into_iter().find(|(name, _)| parameter(query.as_deref(), name).is_some());
    list(&state, &headers, &principal, None, done.map(|(_, key)| key)).await
}

/// Où en est la revue, et la dernière.
async fn standing(
    state: &AppState,
    conn: &mut sqlx::PgConnection,
    cap: &CanFollowBot,
) -> Result<(Standing, Option<(Timestamp, String)>), ReadError> {
    let last = bot_reviews::last(conn, cap).await?;
    let at = match &last {
        Some((at, _)) => Some(*at),
        None => bot_reviews::first_online(conn, cap).await?,
    };
    Ok((bot_reviews::every(conn).await?.standing(at, state.clock.now())?, last))
}

/// Le rappel d'une revue en retard, à côté du lien vers « À faire ». Une panne ici ne cache pas l'éditeur.
pub(crate) async fn reminder(state: &AppState, principal: &Principal) -> Option<&'static str> {
    let cap = can_follow_bot(principal).ok()?;
    let read = async {
        let mut conn = state.pool.acquire().await?;
        Ok::<_, ReadError>(standing(state, &mut conn, &cap).await?.0)
    };
    match read.await {
        Ok(standing) => late(standing),
        Err(error) => {
            tracing::error!(%error, "revue du bot : erreur");
            None
        }
    }
}

/// « Revue faite » (P5-T8b3b).
pub(crate) async fn reviewed(State(state): State<AppState>, Signed { principal, .. }: Signed) -> Response {
    let Ok(cap) = can_edit_bot(&principal) else { return not_found() };
    let done = async { bot_reviews::done(&mut *state.pool.acquire().await?, &cap, state.clock.now()).await };
    match done.await {
        Ok(()) => no_store([("HX-Redirect", "/bot/todo?reviewed=1")].into_response()),
        Err(error) => internal(&error),
    }
}

pub(crate) async fn settle(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    Path(id): Path<String>,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_edit_bot(&principal) else { return not_found() };
    let Ok(id) = BotReportId::parse(&id) else { return not_found() };
    let Some(outcome) = ReportOutcome::parse(&field(&form, "outcome")) else {
        let refused = Some((StatusCode::UNPROCESSABLE_ENTITY, "bot-todo-invalid"));
        return list(&state, &headers, &principal, refused, None).await;
    };
    let done =
        async { bot_reports::settle(&mut *state.pool.acquire().await?, &cap, id, outcome, state.clock.now()).await };
    match done.await {
        Ok(()) => no_store([("HX-Redirect", "/bot/todo?done=1")].into_response()),
        Err(ReportError::Gone) => {
            list(&state, &headers, &principal, Some((StatusCode::CONFLICT, "bot-todo-settled")), None).await
        }
        Err(error) => internal(&error),
    }
}
