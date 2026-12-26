//! « À faire » du bot (P5-T5d, F-BOT-8, BOT §13). `/bot/todo` montre les signalements qui attendent une réponse à qui suit le bot (D8),
//! et les réponses données à ceux de la personne ; un rédacteur y dit ce qu'il en a fait (D10).

use std::collections::BTreeMap;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{Principal, can_edit_bot, can_follow_bot};
use domain::bot::graph::{BlockId, Graph};
use domain::bot::report::{ReportOutcome, ReportReason};
use domain::{BotReportId, ResponseId};
use store::bot;
use store::bot_reports::{self, Report, ReportError};

use crate::admin_tags::field;
use crate::bot_canvas::Reader;
use crate::bot_history::{failed, not_found};
use crate::bot_names::{Cited, ReadError};
use crate::help_history::parameter;
use crate::inbox::{Nav, iso_minute};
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

pub(crate) fn line(tr: &i18n::Tr<'_>, places: &BTreeMap<BlockId, (u32, String)>, report: Report) -> Line {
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

#[derive(Template)]
#[template(path = "bot_todo.html")]
struct TodoPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    edits: bool,
    open: Vec<Line>,
    answered: Vec<Line>,
    error: Option<&'static str>,
    done: bool,
}

async fn list(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    refused: Option<(StatusCode, &'static str)>,
    done: bool,
) -> Response {
    let Ok(cap) = can_follow_bot(principal) else { return not_found() };
    let read = async {
        let mut conn = state.pool.acquire().await?;
        let open = bot_reports::open(&mut conn, &cap).await?;
        let answered = bot_reports::answered(&mut conn, &cap, state.clock.now()).await?;
        // Sans signalement, le bot ne se relit pas.
        let graph = match open.is_empty() && answered.is_empty() {
            true => None,
            false => bot::draft(&mut conn).await?.map(|draft| draft.graph().clone()),
        };
        let cited = match &graph {
            Some(graph) => pending(&mut conn, graph).await?,
            None => Cited::default(),
        };
        Ok::<_, ReadError>((open, answered, graph, cited))
    };
    let (open, answered, graph, cited) = match read.await {
        Ok(read) => read,
        Err(error) => return failed(&error),
    };
    let edits = can_edit_bot(principal).is_ok();
    let mut res = with_nav(state, headers, principal, "/bot", |tr, csrf_token, nav| {
        let names = cited.names(&tr);
        let mut places = BTreeMap::new();
        for flow in graph.iter().flat_map(|graph| graph.flows()) {
            let Some(reader) = graph.as_ref().and_then(|graph| Reader::new(graph, flow.id, &names, &tr)) else {
                continue;
            };
            places.extend(flow.blocks.iter().map(|block| (block.id, (flow.id.get(), reader.title(block)))));
        }
        let lines = |reports: Vec<Report>| reports.into_iter().map(|report| line(&tr, &places, report)).collect();
        let (open, answered) = (lines(open), lines(answered));
        render(&TodoPage { tr, nav, csrf_token, edits, open, answered, error: refused.map(|(_, key)| key), done })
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
    list(&state, &headers, &principal, None, parameter(query.as_deref(), "done").is_some()).await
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
        return list(&state, &headers, &principal, refused, false).await;
    };
    let done =
        async { bot_reports::settle(&mut *state.pool.acquire().await?, &cap, id, outcome, state.clock.now()).await };
    match done.await {
        Ok(()) => no_store([("HX-Redirect", "/bot/todo?done=1")].into_response()),
        Err(ReportError::Gone) => {
            list(&state, &headers, &principal, Some((StatusCode::CONFLICT, "bot-todo-settled")), false).await
        }
        Err(error) => internal(&error),
    }
}
