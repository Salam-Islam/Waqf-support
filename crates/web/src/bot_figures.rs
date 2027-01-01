//! Chiffres du bot (P5-T8b, F-BOT-10, BOT §11) : `GET /bot/figures?weeks=13|4`, pour qui voit le bot (`CanSeeBot`, D7). Comment
//! finissent les visites, semaine par semaine ; le chemin des visiteurs, écran par écran ; ce qu'il faut regarder d'abord ; et tous les
//! nombres en tableaux. Semaines entières, petits nombres masqués (`domain::bot::figures`), tracés dans `bot_chart`. Lecture seule.
//!
//! `GET /bot/figures/csv?table=screens|weeks&weeks=13|4` les exporte, pour qui suit le bot (`CanFollowBot`, D8) : mêmes masques, une
//! ligne d'audit.
//!
//! Les mêmes nombres, sur quatre semaines, dans la couche « Chiffres » du dessin ([`shades`]) et la liste des parcours ([`Recent`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use askama::Template;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{CanSeeBot, Principal, can_follow_bot, can_see_bot};
use domain::bot::count::{Event, possible};
use domain::bot::figures::{Count, Ends, Exit, Figures, Totals, Visits, Watched, Why, begun, to_watch, visits};
use domain::bot::graph::{Block, BlockId, Flow, FlowId, FlowKind, Graph};
use domain::inbox::neutralize_bidi;
use domain::limits;
use domain::report::Period;
use domain::report_mask::{self, Share};
use store::bot_stats::{self, Of, Read};

use crate::bot_canvas::{Names, Reader};
use crate::bot_chart::{self, CARD, Curve, Ribbon, Slice};
use crate::bot_editor::live;
use crate::bot_history::not_found;
use crate::bot_layers::{Mark, Shades};
use crate::bot_names::{Cited, ReadError};
use crate::bot_plan::Row;
use crate::help_history::parameter;
use crate::inbox::Nav;
use crate::rate_limit::Verdict;
use crate::reports::{audited_file, csv_file, date, exported, quoted};
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

/// Une case, déjà masquée. `None` : cet écran n'a pas cette sortie.
struct Cell {
    text: Option<String>,
    hidden: bool,
}

struct Line {
    block: u32,
    title: String,
    cells: Vec<Cell>,
    figures: Figures,
}

struct FlowView {
    id: u32,
    name: String,
    sub: bool,
    scheme: Option<SchemeView>,
    lines: Vec<Line>,
}

/// Un écran du schéma.
struct NodeView {
    block: u32,
    x: usize,
    y: usize,
    /// Sans la sorte, pour tenir dans la carte ; `title` a les deux.
    said: String,
    title: String,
    seen: String,
    more: usize,
    bar: Bar,
    doubtful: bool,
}

struct SchemeView {
    width: usize,
    height: usize,
    ribbons: Vec<Ribbon>,
    nodes: Vec<NodeView>,
}

/// Les issues d'un écran bout à bout, et leur lecture en mots.
#[derive(Debug, Clone)]
pub(crate) struct Bar {
    pub(crate) slices: Vec<Slice>,
    pub(crate) told: String,
}

struct WatchView {
    flow: u32,
    block: u32,
    title: String,
    why: String,
    bar: Bar,
}

/// Une mesure des visites : son total, sa part, sa courbe.
struct Measure {
    class: &'static str,
    name: &'static str,
    total: Option<u64>,
    part: Option<String>,
    /// Les visites à leur échelle, les façons de finir à la même.
    curve: Curve,
}

struct WeekView {
    day: String,
    /// Le même sans l'année.
    short: String,
    values: Vec<(&'static str, &'static str, Option<u64>)>,
    doubtful: bool,
}

/// Une période où au moins une visite est comptée.
struct Tables {
    /// « 1 728 visites ».
    begun: String,
    /// Comment elles finissent toutes.
    bar: Bar,
    /// Les visites, puis leurs façons de finir.
    measures: Vec<Measure>,
    ticks: Vec<u64>,
    weeks: Vec<WeekView>,
    watch: Vec<WatchView>,
    flows: Vec<FlowView>,
    /// Au moins un parcours a son schéma.
    path: bool,
    doubtful: bool,
}

/// Les issues d'un écran, dans l'ordre des barres et des tableaux.
const EXITS: [(Exit, &str, &str); 4] = [
    (Exit::Next, "part-suite", "figures-next-screen"),
    (Exit::Done, "part-fini", "figures-done"),
    (Exit::Team, "part-equipe", "figures-team"),
    (Exit::Left, "part-parti", "figures-left"),
];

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
    /// Peut les exporter.
    follows: bool,
}

fn share(tr: &i18n::Tr<'_>, share: Share) -> String {
    match share {
        Share::Exact(n) => tr.with("reports-share", n),
        Share::AtLeast(n) => tr.with("reports-at-least", n),
        Share::AtMost(n) => tr.with("reports-at-most", n),
    }
}

/// `parts` : trait, nom, nombre montré.
fn bar(tr: &i18n::Tr<'_>, seen: Option<u64>, parts: &[(&'static str, &'static str, Option<u64>)]) -> Bar {
    let Some(seen) = seen else { return Bar { slices: Vec::new(), told: tr.msg("reports-few") } };
    let slices = bot_chart::bar(seen, &parts.iter().map(|(class, _, n)| (*class, *n)).collect::<Vec<_>>());
    let told = parts.iter().filter_map(|(_, name, n)| n.map(|n| format!("{}{}{n}", tr.msg(name), tr.colon())));
    let mut told: Vec<String> = told.collect();
    if slices.iter().any(|slice| slice.class == "part-masque") {
        told.push(tr.msg("figures-masked"));
    }
    Bar { slices, told: told.join(" ; ") }
}

/// Les issues d'un écran.
fn exits_bar(tr: &i18n::Tr<'_>, figures: &Figures) -> Bar {
    let parts = EXITS.map(|(exit, class, name)| (class, name, figures.exits.get(&exit).copied().flatten()));
    bar(tr, figures.seen, &parts)
}

/// « 1 728 visites », ou « moins de 5 visites ».
fn told(tr: &i18n::Tr<'_>, seen: Option<u64>) -> String {
    seen.map_or_else(|| tr.msg("figures-visits-few"), |n| tr.with("figures-visits", n))
}

fn scheme(reader: &Reader<'_>, shown: &BTreeMap<BlockId, Figures>, rtl: bool) -> Option<SchemeView> {
    // Un nombre douteux écraserait tous les autres rubans.
    let sure = |figures: &Figures| figures.seen.filter(|_| !figures.doubtful);
    let seen = shown.iter().map(|(id, figures)| (*id, sure(figures))).collect();
    let drawn = bot_chart::scheme(reader.flow, &seen, rtl)?;
    // Rien que des petits nombres : le schéma ne dirait rien.
    drawn.nodes.iter().find_map(|node| shown.get(&node.id)?.seen)?;
    let nodes = drawn.nodes.into_iter().filter_map(|node| {
        let block = reader.flow.blocks.iter().find(|block| block.id == node.id)?;
        let figures = shown.get(&node.id)?;
        Some(NodeView {
            block: node.id.get(),
            x: node.x,
            y: node.y,
            said: reader.said(block).unwrap_or_else(|| reader.title(block)),
            title: reader.title(block),
            seen: told(reader.tr, figures.seen),
            more: node.more,
            bar: exits_bar(reader.tr, figures),
            doubtful: figures.doubtful,
        })
    });
    Some(SchemeView { width: drawn.width, height: drawn.height, ribbons: drawn.ribbons, nodes: nodes.collect() })
}

/// Une mesure d'une semaine.
type Pick = fn(&Ends) -> Option<u64>;

/// Les quatre mesures et leurs semaines.
fn over_time(tr: &i18n::Tr<'_>, visits: &Visits, period: &Period) -> (Vec<Measure>, Vec<u64>, Vec<WeekView>) {
    let measures: Vec<(&'static str, &'static str, Pick)> = [
        ("part-visites", "figures-seen", (|ends| ends.seen) as Pick),
        ("part-fini", "figures-ended-done", |ends| ends.done),
        ("part-equipe", "figures-ended-team", |ends| ends.team),
        ("part-parti", "figures-ended-left", |ends| ends.left),
    ]
    .into_iter()
    .filter(|(class, ..)| visits.ending || *class != "part-fini")
    .collect();
    let along = |read: Pick| visits.weeks.iter().map(read).collect::<Vec<_>>();
    let highest = |values: &[Option<u64>]| values.iter().flatten().max().copied().unwrap_or_default();
    let common = measures.iter().skip(1).map(|(.., read)| highest(&along(*read))).max().unwrap_or_default();
    let common = bot_chart::step(common);
    let views = measures.iter().map(|&(class, name, read)| {
        let (values, total) = (along(read), read(&visits.total));
        let part = total.zip(visits.total.seen).filter(|_| class != "part-visites");
        Measure {
            class,
            name,
            total,
            part: part.and_then(|(n, seen)| report_mask::share(n, seen)).map(|part| share(tr, part)),
            curve: bot_chart::curve(
                &values,
                if class == "part-visites" { bot_chart::step(highest(&values)) } else { common },
            ),
        }
    });
    let weeks = period.each().zip(&visits.weeks).map(|(week, ends)| {
        let day = tr.day(&date(week.start_micros()));
        let short = day.rsplit_once(' ').map_or_else(|| day.clone(), |(short, _)| short.to_owned());
        WeekView {
            day,
            short,
            values: measures.iter().map(|(class, name, read)| (*class, *name, read(ends))).collect(),
            doubtful: ends.doubtful,
        }
    });
    (views.collect(), bot_chart::ticks(common), weeks.collect())
}

fn cells(tr: &i18n::Tr<'_>, figures: &Figures) -> Vec<Cell> {
    let number = |n: Option<u64>, hidden: &str| Cell {
        text: Some(n.map_or_else(|| tr.msg(hidden), |n| n.to_string())),
        hidden: n.is_none(),
    };
    let mut cells = vec![number(figures.seen, "reports-few")];
    for (exit, ..) in EXITS {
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

/// Les compteurs de chaque bloc, semaines confondues.
fn by_block(read: &Read) -> BTreeMap<BlockId, Vec<Count>> {
    let mut counts: BTreeMap<BlockId, Vec<Count>> = BTreeMap::new();
    for count in read.weeks.iter().flat_map(|week| &week.counts) {
        counts.entry(count.block).or_default().push(*count);
    }
    counts
}

fn totals(block: &Block, counts: &BTreeMap<BlockId, Vec<Count>>) -> Totals {
    Totals::of(block.id, counts.get(&block.id).map_or(&[], Vec::as_slice))
}

/// Les chiffres d'un écran dans le panneau de son bloc.
#[derive(Debug)]
pub(crate) struct Told {
    pub(crate) seen: String,
    pub(crate) bar: Bar,
    /// Trait, nom et nombre de chaque issue offerte.
    pub(crate) exits: Vec<(&'static str, &'static str, String)>,
    pub(crate) requests: String,
    pub(crate) doubtful: bool,
}

/// Les quatre dernières semaines entières, ou la phrase qui dit pourquoi elles manquent.
pub(crate) struct Recent(Result<(Period, Read), &'static str>);

impl Recent {
    /// `draft` : pour les blocs des changements en attente. Une panne ou une base lente ici ne cache ni le dessin ni la liste : elle est journalisée.
    pub(crate) async fn read(state: &AppState, principal: &Principal, draft: bool) -> Self {
        let read = async {
            let (now, [weeks, _]) = (state.clock.now(), limits::REPORT_PERIODS);
            let period = Period::ending_before(now, weeks)?;
            let of = if draft { Of::Draft(now) } else { Of::Online };
            let read = counted(state, &can_see_bot(principal)?, &period, of).await?;
            Ok::<_, ReadError>(read.map(|read| (period, read)))
        };
        Self(match tokio::time::timeout(limits::BOT_FIGURES_WAIT, read).await {
            Ok(Ok(read)) => read.ok_or("reports-unavailable"),
            Ok(Err(error)) => {
                tracing::error!(%error, "chiffres du bot : erreur");
                Err("layer-figures-failed")
            }
            Err(_) => {
                tracing::warn!("chiffres du bot : trop longs à lire");
                Err("layer-figures-failed")
            }
        })
    }

    fn watched(&self, graph: &Graph) -> Vec<Watched> {
        let Ok((_, read)) = &self.0 else { return Vec::new() };
        let counts = by_block(read);
        let blocks = graph.flows().iter().flat_map(|flow| &flow.blocks).filter(|block| block.kind.is_screen());
        to_watch(&blocks.map(|block| (block.id, totals(block, &counts), possible(&block.kind))).collect::<Vec<_>>())
    }

    /// Les écrans à regarder d'abord et pourquoi, ou la phrase qui dit pourquoi on ne sait pas.
    pub(crate) fn to_look_at(&self, graph: &Graph, tr: &i18n::Tr<'_>) -> Result<Vec<(BlockId, String)>, &'static str> {
        let (_, read) = self.0.as_ref().map_err(|why| *why)?;
        // Un import a renuméroté les blocs : aucun chiffre ne se rattache, ce n'est pas « rien à regarder ».
        if read.renumbered && read.weeks.iter().all(|week| week.counts.is_empty()) {
            return Err("layer-figures-imported");
        }
        Ok(self.watched(graph).iter().map(|watched| (watched.block, why(tr, watched))).collect())
    }

    /// Ce que la liste dit de chaque parcours déjà en ligne : ses visites, et combien de ses écrans sont à regarder.
    pub(crate) fn flows(&self, graph: &Graph, tr: &i18n::Tr<'_>) -> BTreeMap<FlowId, (String, usize)> {
        let Ok((_, read)) = &self.0 else { return BTreeMap::new() };
        let watched = self.watched(graph);
        let mut begun = begun(&read.flows);
        let line = |flow: &Flow| {
            let (count, doubtful) = begun.remove(&flow.id)?;
            let blocks: BTreeSet<BlockId> = flow.blocks.iter().map(|block| block.id).collect();
            let here = watched.iter().filter(|watched| blocks.contains(&watched.block)).count();
            // Masqué ne veut pas toujours dire petit.
            let told = count.map_or_else(|| tr.msg("reports-few-or-masked"), |_| told(tr, count));
            Some((flow.id, (doubted(tr, told, doubtful), here)))
        };
        graph.flows().iter().filter_map(line).collect()
    }
}

fn why(tr: &i18n::Tr<'_>, watched: &Watched) -> String {
    match (watched.why, watched.count) {
        (Why::Left, Some(n)) => tr.with("figures-watch-left", n),
        (Why::Team, Some(n)) => tr.with("figures-watch-team", n),
        (Why::Left, None) => tr.msg("figures-watch-left-masked"),
        (Why::Team, None) => tr.msg("figures-watch-team-masked"),
    }
}

/// « 312 visites (douteux) ».
fn doubted(tr: &i18n::Tr<'_>, told: String, doubtful: bool) -> String {
    if doubtful { format!("{told} ({})", tr.msg("figures-doubtful")) } else { told }
}

/// La couche « Chiffres » d'un parcours : les visites de chaque écran, et ceux qu'il faut regarder d'abord dans tout le bot.
pub(crate) fn shades(reader: &Reader<'_>, recent: &Recent) -> Shades {
    let (tr, mut shades) = (reader.tr, Shades::default());
    let (period, read) = match &recent.0 {
        Ok((period, read)) => (period, read),
        Err(why) => {
            shades.says.push(tr.msg(why));
            return shades;
        }
    };
    let counts = by_block(read);
    if counts.is_empty() && read.requests.is_empty() {
        shades.says.push(tr.msg(if read.renumbered { "layer-figures-imported" } else { "figures-none" }));
        return shades;
    }
    let [first, last] = [period.start_micros(), period.end_micros() - 1].map(|day| tr.day(&date(day)));
    shades.says.push(tr.with("layer-figures-days", format!("{first} – {last}")));
    let watched = recent.watched(reader.graph);
    for block in reader.flow.blocks.iter().filter(|block| block.kind.is_screen()) {
        let requests = read.requests.get(&block.id).copied().unwrap_or_default();
        let figures = totals(block, &counts).shown(possible(&block.kind), requests);
        let seen = doubted(tr, told(tr, figures.seen), figures.doubtful);
        let why = watched.iter().find(|watched| watched.block == block.id).map(|watched| {
            match (watched.why, watched.count) {
                (Why::Left, Some(n)) => tr.with("layer-figures-left", n),
                (Why::Team, Some(n)) => tr.with("layer-figures-team", n),
                (Why::Left, None) => tr.msg("layer-figures-left-masked"),
                (Why::Team, None) => tr.msg("layer-figures-team-masked"),
            }
        });
        let mark = match why {
            Some(why) => Mark { sign: "!", text: format!("{seen} · {why}"), todo: true },
            None => Mark { sign: "•", text: seen.clone(), todo: false },
        };
        shades.marks.insert(block.id, mark);
        let mut cells = cells(tr, &figures).into_iter().filter_map(|cell| cell.text);
        let requests = cells.next_back().unwrap_or_default();
        let offered = EXITS.into_iter().filter(|(exit, ..)| figures.exits.contains_key(exit));
        let exits = offered.zip(cells.skip(1)).map(|((_, class, name), text)| (class, name, text)).collect();
        let told = Told { seen, bar: exits_bar(tr, &figures), exits, requests, doubtful: figures.doubtful };
        shades.figures.insert(block.id.get(), told);
    }
    if shades.figures.values().any(|told| told.doubtful) {
        shades.says.push(tr.msg("figures-doubtful-why"));
    }
    shades
}

/// `None` : pas d'accès au journal des imports.
async fn counted(state: &AppState, sees: &CanSeeBot, period: &Period, of: Of) -> Result<Option<Read>, ReadError> {
    let Some(reports) = &state.reports else { return Ok(None) };
    let (mut journal, mut conn) = (reports.acquire().await?, state.pool.acquire().await?);
    // Sans formulaire en marche, rien n'est gardé en mémoire : les versions se relisent.
    let known = state.desk().map(|desk| Arc::clone(&desk.counters.counted)).unwrap_or_default();
    Ok(Some(bot_stats::figures(&mut conn, &mut journal, &known, sees, period, of).await?))
}

/// `None` : rien de compté.
fn tables(tr: &i18n::Tr<'_>, graph: &Graph, names: &Names, read: &Read, period: &Period) -> Option<Tables> {
    let counts = by_block(read);
    if counts.is_empty() && read.requests.is_empty() {
        return None;
    }
    let mut screens: Vec<(BlockId, Totals, &[Event])> = Vec::new();
    let mut flows = Vec::new();
    let mut bars: BTreeMap<u32, (u32, String, Bar)> = BTreeMap::new();
    for reader in graph.flows().iter().filter_map(|flow| Reader::new(graph, flow.id, names, tr)) {
        let (id, name) = (reader.flow.id.get(), reader.flow.name.as_str().to_owned());
        let sub = matches!(reader.flow.kind, FlowKind::Sub { .. });
        let (mut lines, mut shown): (Vec<Line>, BTreeMap<BlockId, Figures>) = (Vec::new(), BTreeMap::new());
        // Dans l'ordre du parcours, chacun une fois.
        for row in reader.plan() {
            let Row::Block { id: block, title, .. } = row.row else { continue };
            let Some(block) = reader.flow.blocks.iter().find(|b| b.id.get() == block) else { continue };
            if !block.kind.is_screen() || shown.contains_key(&block.id) {
                continue;
            }
            let (totals, possible) = (totals(block, &counts), possible(&block.kind));
            let figures = totals.shown(possible, read.requests.get(&block.id).copied().unwrap_or_default());
            let said = reader.said(block).unwrap_or_else(|| title.clone());
            bars.insert(block.id.get(), (id, said, exits_bar(tr, &figures)));
            let cells = cells(tr, &figures);
            lines.push(Line { block: block.id.get(), title, cells, figures: figures.clone() });
            shown.insert(block.id, figures);
            screens.push((block.id, totals, possible));
        }
        let scheme = scheme(&reader, &shown, tr.dir() == "rtl");
        flows.push(FlowView { id, name, sub, scheme, lines });
    }
    let watch = to_watch(&screens).into_iter().filter_map(|watched| {
        let block = watched.block.get();
        let (flow, title, bar) = bars.get(&block)?.clone();
        let why = why(tr, &watched);
        Some(WatchView { flow, block, title, why, bar })
    });
    let watch = watch.collect();
    let ending =
        screens.iter().any(|(.., possible)| possible.contains(&Event::Solved) || possible.contains(&Event::Listed));
    let visits = visits(&read.weeks, ending);
    let (measures, ticks, weeks) = over_time(tr, &visits, period);
    let parts: Vec<_> = measures.iter().skip(1).map(|measure| (measure.class, measure.name, measure.total)).collect();
    let (begun, bar) = (told(tr, visits.total.seen), bar(tr, visits.total.seen, &parts));
    flows.retain(|flow| !flow.lines.is_empty());
    let path = flows.iter().any(|flow| flow.scheme.is_some());
    Some(Tables { begun, bar, measures, ticks, weeks, watch, flows, path, doubtful: visits.total.doubtful })
}

/// La période, la version en ligne et ses compteurs.
type Found = (Period, (&'static str, Option<(Graph, Cited)>), Option<Read>);

async fn find(state: &AppState, principal: &Principal, sees: &CanSeeBot, weeks: u8) -> Result<Found, ReadError> {
    let period = Period::ending_before(state.clock.now(), weeks)?;
    let shown = live(state, principal).await?;
    let read = counted(state, sees, &period, Of::Online).await?;
    Ok((period, shown, read))
}

pub(crate) fn asked_weeks(query: Option<&str>) -> Option<u8> {
    let weeks = parameter(query, "weeks")?.parse().ok()?;
    limits::REPORT_PERIODS.contains(&weeks).then_some(weeks)
}

fn failed(error: &ReadError) -> Response {
    tracing::error!(%error, "chiffres du bot : erreur");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    let Ok(sees) = can_see_bot(&principal) else { return not_found() };
    // Une courbe demande du recul : la plus longue d'abord.
    let [_, first] = limits::REPORT_PERIODS;
    let weeks = asked_weeks(query.as_deref()).unwrap_or(first);
    let (period, (says, version), read) = match find(&state, &principal, &sees, weeks).await {
        Ok(found) => found,
        Err(error) => return failed(&error),
    };
    let follows = can_follow_bot(&principal).is_ok();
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
        let tables =
            version.zip(read).and_then(|((graph, cited), read)| tables(&tr, &graph, &cited.names(&tr), &read, &period));
        let says = tr.msg(says);
        render(&Page { tr, nav, csrf_token, says, weeks, days, next, missing, tables, follows })
    })
    .await
}

/// Les tableaux qui s'exportent.
#[derive(Clone, Copy)]
enum Sheet {
    Screens,
    Weeks,
}

impl Sheet {
    fn parse(name: &str) -> Option<(Self, &'static str)> {
        match name {
            "screens" => Some((Self::Screens, "screens")),
            "weeks" => Some((Self::Weeks, "weeks")),
            _ => None,
        }
    }

    /// Les cases telles qu'à l'écran : un nombre, ou la phrase qui le masque.
    fn csv(self, tr: &i18n::Tr<'_>, tables: &Tables, period: &Period) -> String {
        let text = |key: &str| quoted(&tr.msg(key));
        let number = |n: Option<u64>, hidden: &str| n.map_or_else(|| text(hidden), |n| n.to_string());
        let trust = |doubtful: bool| if doubtful { text("figures-doubtful") } else { quoted("") };
        let mut lines = Vec::new();
        match self {
            Self::Screens => {
                let mut head = ["bot-log-flow", "figures-block", "figures-screen", "figures-seen"].map(text).to_vec();
                head.extend(EXITS.map(|(.., name)| text(name)));
                head.extend(["figures-left-share", "figures-requests", "reports-note"].map(text));
                lines.push(head);
                for (flow, line) in tables.flows.iter().flat_map(|flow| flow.lines.iter().map(move |line| (flow, line)))
                {
                    let figures = &line.figures;
                    let named = |name: &str| quoted(&neutralize_bidi(name));
                    // Deux écrans peuvent commencer par les mêmes mots : le numéro les distingue.
                    let mut cells = vec![named(&flow.name), line.block.to_string(), named(&line.title)];
                    cells.push(number(figures.seen, "reports-few"));
                    cells.extend(EXITS.map(|(exit, ..)| match figures.exits.get(&exit) {
                        Some(n) => number(*n, "reports-few-or-masked"),
                        None => text("figures-not-offered"),
                    }));
                    cells.push(quoted(&figures.left.map(|part| share(tr, part)).unwrap_or_default()));
                    cells.extend([number(figures.requests, "reports-few"), trust(figures.doubtful)]);
                    lines.push(cells);
                }
            }
            Self::Weeks => {
                let mut head = vec![text("figures-week")];
                head.extend(tables.measures.iter().map(|measure| text(measure.name)));
                head.push(text("reports-note"));
                lines.push(head);
                for (week, shown) in period.each().zip(&tables.weeks) {
                    let mut cells = vec![quoted(&date(week.start_micros()))];
                    cells.extend(shown.values.iter().map(|(.., n)| number(*n, "reports-few-or-masked")));
                    cells.push(trust(shown.doubtful));
                    lines.push(cells);
                }
            }
        }
        csv_file(lines.into_iter(), tr)
    }
}

pub(crate) async fn export(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    let (Ok(sees), Ok(_)) = (can_see_bot(&principal), can_follow_bot(&principal)) else { return not_found() };
    let table = parameter(query.as_deref(), "table").and_then(|name| Sheet::parse(&name));
    let Some(((sheet, table), weeks)) = table.zip(asked_weeks(query.as_deref())) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let tr = state.i18n.negotiate(&headers);
    let refused = |status: StatusCode, key: &str| no_store((status, tr.msg(key)).into_response());
    if state.reports.is_none() {
        return refused(StatusCode::SERVICE_UNAVAILABLE, "reports-unavailable");
    }
    // La même limite que les chiffres de l'équipe, avant toute lecture.
    if state.exports.hit(principal.agent(), state.clock.now()) == Verdict::Limited {
        return refused(StatusCode::TOO_MANY_REQUESTS, "reports-export-limited");
    }
    let (period, (says, version), read) = match find(&state, &principal, &sees, weeks).await {
        Ok(found) => found,
        Err(error) => return failed(&error),
    };
    let Some((graph, cited)) = version else { return refused(StatusCode::NOT_FOUND, says) };
    let tables = read.and_then(|read| tables(&tr, &graph, &cited.names(&tr), &read, &period));
    let Some(tables) = tables else { return refused(StatusCode::NOT_FOUND, "figures-none") };
    let entry = exported("bot.figures.exported", (table, weeks), None, principal.agent(), &period);
    let file = format!("waqf-bot-{table}-{weeks}-{}.csv", date(period.start_micros()));
    audited_file(&state.pool, entry, &file, sheet.csv(&tr, &tables, &period)).await
}
