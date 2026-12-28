//! Chiffres du bot (P5-T8b, F-BOT-10, BOT §11) : `GET /bot/figures?weeks=4|13`, pour qui voit le bot (`CanSeeBot`, D7). Pour chaque écran
//! de la version en ligne : combien de visites, et comment elles l'ont quitté. Semaines entières, petits nombres masqués
//! (`domain::bot::figures`). Lecture seule.

use askama::Template;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::can_see_bot;
use domain::bot::count::{Event, possible};
use domain::bot::figures::{Exit, Figures, Totals, Why, to_watch};
use domain::bot::graph::{BlockId, FlowKind, Graph};
use domain::limits;
use domain::report::Period;
use domain::report_mask::Share;
use store::bot_stats::{self, Read};

use crate::bot_canvas::{Names, Reader};
use crate::bot_editor::live;
use crate::bot_history::not_found;
use crate::bot_names::ReadError;
use crate::bot_plan::Row;
use crate::help_history::parameter;
use crate::inbox::Nav;
use crate::reports::date;
use crate::session::Signed;
use crate::{AppState, assets, i18n, render, with_nav};

/// Une case, déjà masquée. `None` : cet écran n'a pas cette sortie.
struct Cell {
    text: Option<String>,
    hidden: bool,
}

struct Line {
    block: u32,
    title: String,
    cells: Vec<Cell>,
    doubtful: bool,
}

struct FlowView {
    id: u32,
    name: String,
    sub: bool,
    lines: Vec<Line>,
}

struct WatchView {
    flow: u32,
    block: u32,
    title: String,
    why: String,
}

/// Les tableaux d'une période où au moins une visite est comptée.
struct Tables {
    watch: Vec<WatchView>,
    flows: Vec<FlowView>,
    doubtful: bool,
}

#[derive(Template)]
#[template(path = "bot_figures.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    /// État de la version dont viennent les écrans.
    says: String,
    weeks: u8,
    /// Premier et dernier jour.
    days: [String; 2],
    /// Le jour où la semaine en cours sera comptée.
    next: String,
    /// Pourquoi il n'y a rien à montrer.
    missing: Option<&'static str>,
    tables: Option<Tables>,
}

fn share(tr: &i18n::Tr<'_>, share: Share) -> String {
    match share {
        Share::Exact(n) => tr.with("reports-share", n),
        Share::AtLeast(n) => tr.with("reports-at-least", n),
        Share::AtMost(n) => tr.with("reports-at-most", n),
    }
}

fn cells(tr: &i18n::Tr<'_>, figures: &Figures) -> Vec<Cell> {
    let number = |n: Option<u64>, hidden: &str| Cell {
        text: Some(n.map_or_else(|| tr.msg(hidden), |n| n.to_string())),
        hidden: n.is_none(),
    };
    let mut cells = vec![number(figures.seen, "reports-few")];
    for exit in [Exit::Next, Exit::Done, Exit::Team, Exit::Left] {
        let mut cell = match figures.exits.get(&exit) {
            Some(n) => number(*n, "reports-few-or-masked"),
            None => Cell { text: None, hidden: true },
        };
        if let (Exit::Left, Some(part)) = (exit, figures.left) {
            cell.text = cell.text.map(|n| format!("{n} ({})", share(tr, part)));
        }
        cells.push(cell);
    }
    cells.push(number(figures.requests, "reports-few"));
    cells
}

/// `None` : rien de compté.
fn tables(tr: &i18n::Tr<'_>, graph: &Graph, names: &Names, read: &Read) -> Option<Tables> {
    if read.counts.is_empty() && read.requests.is_empty() {
        return None;
    }
    let mut screens: Vec<(BlockId, Totals, &[Event])> = Vec::new();
    let mut flows = Vec::new();
    for reader in graph.flows().iter().filter_map(|flow| Reader::new(graph, flow.id, names, tr)) {
        let mut lines: Vec<Line> = Vec::new();
        // Dans l'ordre du parcours, chacun une fois.
        for row in reader.plan() {
            let Row::Block { id, title, .. } = row.row else { continue };
            let Some(block) = reader.flow.blocks.iter().find(|block| block.id.get() == id) else { continue };
            if !block.kind.is_screen() || lines.iter().any(|line| line.block == id) {
                continue;
            }
            let (totals, possible) = (Totals::of(block.id, &read.counts), possible(&block.kind));
            let figures = totals.shown(possible, read.requests.get(&block.id).copied().unwrap_or_default());
            lines.push(Line { block: id, title, cells: cells(tr, &figures), doubtful: figures.doubtful });
            screens.push((block.id, totals, possible));
        }
        let (id, name) = (reader.flow.id.get(), reader.flow.name.as_str().to_owned());
        flows.push(FlowView { id, name, sub: matches!(reader.flow.kind, FlowKind::Sub { .. }), lines });
    }
    let place = |block: u32| {
        let mut lines = flows.iter().flat_map(|flow| flow.lines.iter().map(|line| (flow.id, line)));
        lines.find(|(_, line)| line.block == block).map(|(flow, line)| (flow, line.title.clone()))
    };
    let watch = to_watch(&screens).into_iter().filter_map(|watched| {
        let block = watched.block.get();
        let (flow, title) = place(block)?;
        let why = match (watched.why, watched.count) {
            (Why::Left, Some(n)) => tr.with("figures-watch-left", n),
            (Why::Team, Some(n)) => tr.with("figures-watch-team", n),
            (Why::Left, None) => tr.msg("figures-watch-left-masked"),
            (Why::Team, None) => tr.msg("figures-watch-team-masked"),
        };
        Some(WatchView { flow, block, title, why })
    });
    let watch = watch.collect();
    let doubtful = flows.iter().flat_map(|flow| &flow.lines).any(|line| line.doubtful);
    flows.retain(|flow| !flow.lines.is_empty());
    Some(Tables { watch, flows, doubtful })
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    let Ok(sees) = can_see_bot(&principal) else { return not_found() };
    let [first, _] = limits::REPORT_PERIODS;
    let asked = parameter(query.as_deref(), "weeks").and_then(|weeks| weeks.parse().ok());
    let weeks = asked.filter(|weeks| limits::REPORT_PERIODS.contains(weeks)).unwrap_or(first);
    let read = async {
        let period = Period::ending_before(state.clock.now(), weeks)?;
        let shown = live(&state, &principal).await?;
        let read = match &state.reports {
            None => None,
            Some(reports) => {
                let (mut journal, mut conn) = (reports.acquire().await?, state.pool.acquire().await?);
                Some(bot_stats::figures(&mut conn, &mut journal, &sees, &period).await?)
            }
        };
        Ok::<_, ReadError>((period, shown, read))
    };
    let (period, (says, version), read) = match read.await {
        Ok(read) => read,
        Err(error) => {
            tracing::error!(%error, "chiffres du bot : erreur");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    with_nav(&state, &headers, &principal, "/bot", |tr, csrf_token, nav| {
        let end = period.end_micros();
        let days = [period.start_micros(), end - 1].map(|day| tr.day(&date(day)));
        let next = tr.with("figures-next", tr.day(&date(end + (end - period.last().start_micros()))));
        let missing = if read.is_none() {
            Some("reports-unavailable")
        } else if version.is_none() {
            Some(says)
        } else {
            None
        };
        let tables = version.zip(read).and_then(|((graph, cited), read)| tables(&tr, &graph, &cited.names(&tr), &read));
        let says = tr.msg(says);
        render(&Page { tr, nav, csrf_token, says, weeks, days, next, missing, tables })
    })
    .await
}
