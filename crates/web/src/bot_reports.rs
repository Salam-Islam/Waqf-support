//! Signaler un texte du bot (P5-T5d, F-BOT-8, BOT §13). `/bot/report` montre le bloc tel que la personne
//! l'a vu (version suivie par un visiteur, version en ligne ou changements en attente) et enregistre ce qui ne va pas (D8).
//! La réponse se donne dans `web::bot_todo`.

use std::collections::BTreeMap;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use domain::authz::{CanFollowBot, Principal, can_follow_bot};
use domain::bot::graph::{Block, BlockId, Graph};
use domain::bot::report::{ReportComment, ReportReason};
use domain::{Locale, ResponseId, limits};
use store::bot::{self, Live};
use store::bot_history::{self, Kept};
use store::bot_reports::{self, NewReport, Report, ReportError};

use crate::admin_tags::field;
use crate::bot_canvas::{Look, Names, Reader};
use crate::bot_history::{cited, failed, not_found};
use crate::bot_names::{Cited, ReadError};
use crate::bot_page::LANGUAGES;
use crate::bot_panel::{Fact, seen};
use crate::bot_todo::{Line, internal, line, pending, reason_text};
use crate::help_history::parameter;
use crate::inbox::Nav;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

/// Le bot où se trouve le bloc signalé.
struct Subject {
    graph: Graph,
    cited: Cited,
    /// `None` : les changements en attente.
    version: Option<u64>,
    /// Où l'éditeur montre ce bloc : son parcours, et s'il faut la version en ligne. `None` : il n'y est plus.
    back: Option<(u32, bool)>,
    /// Version demandée, où ce texte ne se lit pas : les changements en attente sont montrés à la place.
    lost: Option<u64>,
    /// Textes des réponses, tels que cette version les a copiés ; vide pour les changements en attente.
    copied: Vec<(ResponseId, Vec<(Locale, String)>)>,
    reports: Vec<Report>,
}

fn find(graph: &Graph, id: BlockId) -> Option<(u32, &Block)> {
    let mut blocks = graph.flows().iter().flat_map(|flow| flow.blocks.iter().map(|block| (flow.id.get(), block)));
    blocks.find(|(_, block)| block.id == id)
}

/// Le bloc, ou ce qui le remplace.
enum Found {
    Subject(Box<Subject>),
    /// Absent des changements en attente, et cette version ne se lit plus : l'historique dit pourquoi.
    Lost(u64),
    Unknown,
}

/// Une version caviardée ou illisible, ou sans ce bloc : les changements en attente.
async fn subject(state: &AppState, cap: &CanFollowBot, id: BlockId, version: Option<&str>) -> Result<Found, ReadError> {
    let mut conn = state.pool.acquire().await?;
    let designated = match bot::live(&mut conn).await? {
        Live::Running { version } => Some(version),
        Live::Stopped { version } => version,
    };
    let number = match version {
        Some("live") => designated,
        other => other.and_then(|text| text.parse().ok()),
    };
    let kept = match number {
        Some(number) => bot_history::content(&mut conn, cap, number).await?.map(|kept| (number, kept)),
        None => None,
    };
    let reports = bot_reports::open(&mut conn, cap).await?.into_iter().filter(|report| report.block == id).collect();
    let draft = bot::draft(&mut conn).await?;
    let place = |graph: &Graph| find(graph, id).map(|(flow, _)| flow);
    let pending_place = draft.as_ref().and_then(|draft| place(draft.graph()));
    if let Some((number, kept @ Kept::Content(content))) = &kept
        && let Some(flow) = place(&content.graph)
    {
        let cited = cited(&mut conn, [Some(kept), None]).await?;
        let (graph, copied) = (content.graph.clone(), content.responses.clone());
        let live = (Some(*number) == designated).then_some((flow, true));
        let back = live.or(pending_place.map(|flow| (flow, false)));
        let found = Subject { graph, cited, version: Some(*number), back, lost: None, copied, reports };
        return Ok(Found::Subject(Box::new(found)));
    }
    let (Some(draft), Some(flow)) = (draft, pending_place) else {
        return Ok(match kept {
            Some((number, Kept::Redacted | Kept::Unreadable)) => Found::Lost(number),
            _ => Found::Unknown,
        });
    };
    let graph = draft.graph().clone();
    let cited = pending(&mut conn, &graph).await?;
    let back = Some((flow, false));
    Ok(Found::Subject(Box::new(Subject {
        graph,
        cited,
        version: None,
        back,
        lost: number,
        copied: Vec::new(),
        reports,
    })))
}

/// Valeur envoyée pour un motif.
fn reason_value(reason: ReportReason) -> String {
    match reason.locale() {
        Some(locale) => format!("{}:{}", reason.code(), locale.as_str()),
        None => reason.code().to_owned(),
    }
}

fn spoken(lang: &str) -> bool {
    LANGUAGES.iter().any(|(code, ..)| *code == lang)
}

/// Les motifs offerts pour ce bloc : une traduction ne se signale que dans une langue où il est écrit, s'il y en a deux.
fn reasons(facts: &[Fact]) -> Vec<ReportReason> {
    let mut languages: Vec<Locale> = Vec::new();
    for lang in facts.iter().flat_map(|fact| &fact.said).filter_map(|said| said.lang.as_ref()) {
        if let Some(locale) = Locale::parse(&lang.code).ok().filter(|l| spoken(&lang.code) && !languages.contains(l)) {
            languages.push(locale);
        }
    }
    let several = languages.len() > 1;
    let translations = languages.into_iter().filter(|_| several).map(ReportReason::Translation);
    [ReportReason::Outdated, ReportReason::NoAnswer].into_iter().chain(translations).collect()
}

#[derive(Template)]
#[template(path = "bot_report.html")]
struct ReportPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    block: u32,
    version: Option<u64>,
    back: Option<(u32, bool)>,
    lost: Option<u64>,
    title: String,
    facts: Vec<Fact>,
    reasons: Vec<(String, String)>,
    /// Motif et précision, gardés après un refus.
    typed: (String, String),
    error: Option<&'static str>,
    sent: bool,
    others: Vec<Line>,
}

/// Ce que dit la page au-dessus du bloc.
enum Told {
    Nothing,
    Sent,
    Refused(StatusCode, &'static str, (String, String)),
}

async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    id: BlockId,
    found: Subject,
    told: Told,
) -> Response {
    let Subject { graph, cited, version, back, lost, copied, reports } = found;
    let Some((flow, block)) = find(&graph, id) else { return not_found() };
    let (status, error, typed) = match &told {
        Told::Refused(status, key, typed) => (*status, Some(*key), typed.clone()),
        Told::Nothing | Told::Sent => (StatusCode::OK, None, Default::default()),
    };
    let mut res = with_nav(state, headers, principal, "/bot", |tr, csrf_token, nav| {
        let names = names(cited, copied, &tr);
        let flow_id = graph.flows().iter().find(|f| f.id.get() == flow).map(|f| f.id);
        let Some(reader) = flow_id.and_then(|flow| Reader::new(&graph, flow, &names, &tr)) else {
            return not_found();
        };
        let (title, facts) = (reader.title(block), told_by(&reader, block));
        let reasons = reasons(&facts).into_iter().map(|r| (reason_value(r), reason_text(&tr, r))).collect();
        let others = reports.into_iter().map(|report| line(&tr, &BTreeMap::new(), report)).collect();
        let sent = matches!(told, Told::Sent);
        let block = id.get();
        render(&ReportPage {
            tr,
            nav,
            csrf_token,
            block,
            version,
            back,
            lost,
            title,
            facts,
            reasons,
            typed,
            error,
            sent,
            others,
        })
    })
    .await;
    if res.status().is_success() {
        *res.status_mut() = status;
    }
    res
}

/// Tout ce que dit le bloc, boutons compris.
fn told_by(reader: &Reader<'_>, block: &Block) -> Vec<Fact> {
    let mut facts = reader.facts(block, None);
    facts.extend(reader.buttons(block));
    facts
}

/// Une version se lit avec les textes qu'elle a copiés : ce que le visiteur a vu, pas la bibliothèque du jour.
fn names(cited: Cited, copied: Vec<(ResponseId, Vec<(Locale, String)>)>, tr: &i18n::Tr<'_>) -> Names {
    let mut names = cited.names(tr);
    names.texts.extend(copied);
    names
}

fn block_id(text: &str) -> Option<BlockId> {
    BlockId::new(text.parse().ok()?).ok()
}

/// Le bloc demandé, s'il existe et qu'un visiteur y lit quelque chose.
async fn wanted(
    state: &AppState,
    cap: &CanFollowBot,
    id: Option<BlockId>,
    version: Option<&str>,
) -> Result<(BlockId, Subject), Box<Response>> {
    let id = id.ok_or_else(|| Box::new(not_found()))?;
    match subject(state, cap, id, version).await.map_err(|error| Box::new(failed(&error)))? {
        Found::Subject(found) if find(&found.graph, id).is_some_and(|(_, block)| seen(&block.kind)) => Ok((id, *found)),
        Found::Lost(version) => {
            let history = Redirect::to(&format!("/bot/history/{version}"));
            Err(Box::new(no_store(history.into_response())))
        }
        Found::Subject(_) | Found::Unknown => Err(Box::new(not_found())),
    }
}

pub(crate) async fn form(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let Ok(cap) = can_follow_bot(&principal) else { return not_found() };
    let value = |name: &str| parameter(query.as_deref(), name);
    let id = value("block").and_then(|text| block_id(&text));
    let told = if value("sent").is_some() { Told::Sent } else { Told::Nothing };
    match wanted(&state, &cap, id, value("version").as_deref()).await {
        Ok((id, found)) => show(&state, &headers, &principal, id, found, told).await,
        Err(refused) => *refused,
    }
}

/// Le motif envoyé, parmi ceux que la page offre pour ce bloc.
fn sent_reason(sent: &str, id: BlockId, found: &Subject, tr: &i18n::Tr<'_>) -> Option<ReportReason> {
    let names = names(found.cited.clone(), found.copied.clone(), tr);
    let mut blocks = found.graph.flows().iter().flat_map(|flow| flow.blocks.iter().map(move |block| (flow, block)));
    let (flow, block) = blocks.find(|(_, block)| block.id == id)?;
    let facts = told_by(&Reader::new(&found.graph, flow.id, &names, tr)?, block);
    reasons(&facts).into_iter().find(|reason| reason_value(*reason) == sent)
}

pub(crate) async fn send(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_follow_bot(&principal) else { return not_found() };
    let (block, version) = (field(&form, "block"), field(&form, "version"));
    let (id, found) = match wanted(&state, &cap, block_id(&block), Some(&version)).await {
        Ok(found) => found,
        Err(refused) => return *refused,
    };
    let typed = (field(&form, "reason"), field(&form, "comment"));
    let reason = sent_reason(&typed.0, id, &found, &state.i18n.negotiate(&headers));
    let report = match (reason, ReportComment::parse(&typed.1)) {
        (Some(reason), Ok(comment)) => NewReport { block: id, version: found.version, reason, comment },
        (reason, _) => {
            let key = if reason.is_none() { "bot-report-choose" } else { "bot-report-too-long" };
            let told = Told::Refused(StatusCode::UNPROCESSABLE_ENTITY, key, typed);
            return show(&state, &headers, &principal, id, found, told).await;
        }
    };
    let done = async { bot_reports::send(&mut *state.pool.acquire().await?, &cap, &report, state.clock.now()).await };
    let key = match done.await {
        Ok(_) => {
            let version = report.version.map(|version| format!("&version={version}")).unwrap_or_default();
            let to = format!("/bot/report?block={}{version}&sent=1", id.get());
            return no_store([("HX-Redirect", to)].into_response());
        }
        Err(ReportError::Already) => "bot-report-already",
        Err(ReportError::Full) => "bot-report-full",
        Err(ReportError::FullForAuthor) => "bot-report-full-own",
        Err(error) => return internal(&error),
    };
    show(&state, &headers, &principal, id, found, Told::Refused(StatusCode::CONFLICT, key, typed)).await
}
