//! Liste des parcours du bot (P5-T12a, BOT §16) : `GET /bot/flows` les montre dans l'ordre où le serveur les essaie, pour qui suit
//! le bot (`CanFollowBot`, D8) ; créer, dupliquer, renommer, changer le déclencheur ou la place et supprimer demandent de pouvoir le
//! modifier (`CanEditBot`, D10). Rien n'atteint le public avant la mise en ligne, où un déclencheur, un ordre ou un parcours
//! supprimé demande l'accord d'une deuxième personne (`domain::bot::graph::second_person`).
//!
//! Chaque formulaire part avec ce que montrait la page (`was`) : rien n'est écrasé sans être lu.

use std::fmt::Debug;
use std::hash::{DefaultHasher, Hash, Hasher};

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{CanEditBot, Principal, can_edit_bot, can_follow_bot};
use domain::bot::Label;
use domain::bot::graph::{Channel, Flow, FlowId, FlowKind, Graph, GraphDraft, GraphOp, PathPrefix, Trigger};
use domain::bot::graph_ready::under;
use domain::response::AllowedLinks;
use domain::{BotOpId, Locale, limits};
use store::bot::{self, BotStoreError};

use crate::bot_changes::{address, seen, separators};
use crate::bot_discarded::fresh_op;
use crate::bot_editor::pending;
use crate::bot_faults::{Faults, Told};
use crate::bot_figures::Recent;
use crate::bot_gesture::{GONE, Refusal, decided};
use crate::bot_layers::Layer;
use crate::bot_lists::go;
use crate::bot_page::LANGUAGES;
use crate::bot_subs::{self, Change, Subs};
use crate::bot_who::{Answer as Answered, Follows, Visitor, Who, who};
use crate::help_history::parameter;
use crate::inbox::Nav;
use crate::response_list::language_name;
use crate::session::Signed;
use crate::{AppState, assets, i18n, render, with_nav};

const CHANNELS: [(Channel, &str, &str); 2] =
    [(Channel::Site, "site", "flows-from-site"), (Channel::App, "app", "flows-from-app")];

/// Un formulaire de parcours, tel que tapé : montré à nouveau après un refus.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Typed {
    pub(crate) name: String,
    channels: Vec<String>,
    languages: Vec<String>,
    /// Une page par ligne.
    pages: String,
    /// Le parcours à recopier ; vide : aucun.
    pub(crate) from: String,
    /// Les sorties d'un sous-parcours, telles que tapées ; vide : le formulaire d'un parcours.
    pub(crate) exits: Vec<String>,
}

impl Typed {
    fn read(form: &[u8]) -> Self {
        let all = |wanted: &str| {
            let named = url::form_urlencoded::parse(form).filter(|(name, _)| name == wanted);
            named.map(|(_, value)| value.into_owned()).collect::<Vec<_>>()
        };
        let one = |wanted: &str| all(wanted).into_iter().next().unwrap_or_default();
        Self {
            name: one("name"),
            channels: all("channel"),
            languages: all("language"),
            pages: one("pages"),
            from: one("from"),
            exits: all("exit"),
        }
    }

    /// Un formulaire neuf, à partir de ce parcours ; vide : de rien.
    pub(crate) fn copying(from: &str) -> Self {
        Self { from: from.to_owned(), ..Self::default() }
    }

    /// Un sous-parcours sans nom, avec cette sortie.
    pub(crate) fn leaving(exit: String) -> Self {
        Self { exits: vec![exit], ..Self::default() }
    }

    /// Le formulaire d'un parcours tel qu'il est gardé.
    pub(crate) fn of(flow: &Flow) -> Self {
        let name = flow.name.as_str().to_owned();
        let trigger = match &flow.kind {
            FlowKind::Main(trigger) => trigger,
            FlowKind::Sub { exits } => {
                let exits = exits.iter().map(|exit| exit.as_str().to_owned()).collect();
                return Self { name, exits, ..Self::default() };
            }
            FlowKind::Default => return Self { name, ..Self::default() },
        };
        let channels = CHANNELS.iter().filter(|(channel, ..)| trigger.channels.contains(channel));
        let pages: Vec<&str> = trigger.paths.iter().map(PathPrefix::as_str).collect();
        Self {
            name,
            channels: channels.map(|(_, code, _)| (*code).to_owned()).collect(),
            languages: trigger.locales.iter().map(|locale| locale.as_str().to_owned()).collect(),
            pages: pages.join("\n"),
            ..Self::default()
        }
    }

    fn label(&self) -> Result<Label, &'static str> {
        Label::parse(self.name.trim()).map_err(|_| "flows-bad-name")
    }

    /// Le déclencheur demandé. `old` : celui d'avant ; ce qui n'y change pas y reste à l'identique, même hors de la liste du jour.
    fn trigger(&self, old: Option<&Trigger>, allowed: &AllowedLinks) -> Result<Trigger, &'static str> {
        let channels = CHANNELS.iter().filter(|(_, code, _)| self.comes_from(code));
        let channels: Vec<Channel> = channels.map(|(channel, ..)| *channel).collect();
        let mut channels = kept(old.map(|old| &old.channels), channels);
        // Les deux valent « d'où qu'il vienne ».
        if channels.len() == CHANNELS.len() && !old.is_some_and(|old| old.channels == channels) {
            channels.clear();
        }
        let mut locales: Vec<Locale> = Vec::new();
        for code in &self.languages {
            let locale = Locale::parse(code).map_err(|_| "gesture-refused")?;
            if !offered(old).contains(&locale) {
                return Err("gesture-refused");
            }
            if !locales.contains(&locale) {
                locales.push(locale);
            }
        }
        let mut paths: Vec<PathPrefix> = Vec::new();
        for line in self.pages.lines().map(str::trim).filter(|line| !line.is_empty()) {
            let page = PathPrefix::parse(line).map_err(|_| "flows-bad-page")?;
            let known = old.is_some_and(|old| old.paths.contains(&page));
            if !known && !allowed.pages().iter().any(|start| under(&page, start)) {
                return Err("flows-page-refused");
            }
            if !paths.contains(&page) {
                paths.push(page);
            }
            if paths.len() > limits::BOT_TRIGGER_PATHS_MAX {
                return Err("flows-many-pages");
            }
        }
        let paths = kept(old.map(|old| &old.paths), paths);
        let locales = kept(old.map(|old| &old.locales), locales);
        let trigger = Trigger { channels, paths, locales };
        let everyone = |t: &Trigger| {
            let anywhere = t.channels.is_empty() || t.channels.len() == CHANNELS.len();
            anywhere && t.paths.is_empty() && t.locales.is_empty()
        };
        if everyone(&trigger) && !old.is_some_and(everyone) {
            return Err("flows-everyone");
        }
        Ok(trigger)
    }

    fn comes_from(&self, code: &str) -> bool {
        self.channels.iter().any(|typed| typed == code)
    }

    fn speaks(&self, code: &str) -> bool {
        self.languages.iter().any(|typed| typed == code)
    }

    pub(crate) fn starts_from(&self, id: &u32) -> bool {
        self.from == id.to_string()
    }
}

/// Les mêmes valeurs dans un autre ordre ne changent rien : l'ancienne liste reste, sans demander l'accord d'une deuxième personne.
fn kept<T: PartialEq + Clone>(old: Option<&Vec<T>>, new: Vec<T>) -> Vec<T> {
    let same = |old: &&Vec<T>| old.len() == new.len() && old.iter().all(|value| new.contains(value));
    old.filter(same).cloned().unwrap_or(new)
}

/// Les langues que la page publique parle, seules à choisir un parcours, et celles que ce déclencheur a déjà.
fn offered(trigger: Option<&Trigger>) -> Vec<Locale> {
    let mut locales: Vec<Locale> = LANGUAGES.iter().filter_map(|(code, ..)| Locale::parse(code).ok()).collect();
    for locale in trigger.map_or(&[][..], |trigger| &trigger.locales) {
        if !locales.contains(locale) {
            locales.push(*locale);
        }
    }
    locales
}

/// L'état de ce que montre la page, en un mot qu'elle renvoie : changé entre-temps, le mot n'est plus le même.
pub(crate) fn seal(state: &impl Debug) -> String {
    let mut hasher = DefaultHasher::new();
    format!("{state:?}").hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// Le nom et le déclencheur : corriger un bloc du parcours n'en gêne pas le réglage.
pub(crate) fn settings(flow: &Flow) -> String {
    seal(&(&flow.name, &flow.kind))
}

fn public(graph: &Graph) -> Vec<&Flow> {
    graph.flows().iter().filter(|flow| !matches!(flow.kind, FlowKind::Sub { .. })).collect()
}

/// L'ordre montré : le numéro de chaque parcours.
fn order(graph: &Graph) -> String {
    let ids: Vec<String> = public(graph).iter().map(|flow| flow.id.get().to_string()).collect();
    ids.join(" ")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum New {
    Main,
    Default,
    Sub,
}

/// Ce que demande un formulaire.
enum Asked {
    Create(New),
    Edit {
        flow: FlowId,
        was: String,
    },
    /// Échanger avec le parcours d'avant, ou celui d'après.
    Move {
        flow: FlowId,
        up: bool,
        was: String,
    },
    Remove {
        flow: FlowId,
        was: String,
    },
    Exit {
        flow: FlowId,
        was: String,
        change: Change,
    },
}

impl Asked {
    fn read(gesture: &str, form: &[u8]) -> Option<Self> {
        let field = |wanted: &str| {
            url::form_urlencoded::parse(form).find(|(name, _)| name == wanted).map(|(_, value)| value.into_owned())
        };
        let flow = || FlowId::new(field("flow")?.parse().ok()?).ok();
        Some(match gesture {
            "create" => Self::Create(match field("kind")?.as_str() {
                "default" => New::Default,
                "sub" => New::Sub,
                _ => New::Main,
            }),
            "edit" => Self::Edit { flow: flow()?, was: field("was")? },
            "up" | "down" => Self::Move { flow: flow()?, up: gesture == "up", was: field("was")? },
            "remove" => Self::Remove { flow: flow()?, was: field("was")? },
            "exit-add" => Self::Exit { flow: flow()?, was: field("was")?, change: Change::Add },
            "exit-remove" => {
                Self::Exit { flow: flow()?, was: field("was")?, change: Change::Remove(field("rank")?.parse().ok()?) }
            }
            _ => return None,
        })
    }

    /// La phrase d'un geste gardé.
    fn done(&self) -> &'static str {
        match self {
            Self::Create(_) | Self::Edit { .. } => "flows-saved",
            Self::Move { .. } => "flows-moved",
            Self::Remove { .. } => "flows-removed",
            Self::Exit { change: Change::Add, .. } => "flows-exit-added",
            Self::Exit { change: Change::Remove(_), .. } => "flows-exit-removed",
        }
    }
}

pub(crate) fn refused(key: &'static str) -> Refusal {
    Refusal(StatusCode::UNPROCESSABLE_ENTITY, key)
}

/// Le geste à écrire dans `graph` ; `None` : c'est déjà fait.
fn plan(graph: &Graph, asked: &Asked, (typed, allowed): (&Typed, &AllowedLinks)) -> Result<Option<GraphOp>, Refusal> {
    let changed = |key| Refusal(StatusCode::CONFLICT, key);
    let find = |id: FlowId| graph.flows().iter().find(|flow| flow.id == id);
    match asked {
        // Une autre personne vient de le créer.
        Asked::Create(New::Default) if graph.flows().iter().any(|flow| flow.kind == FlowKind::Default) => Ok(None),
        Asked::Create(New::Sub) => bot_subs::create(graph, typed.label().map_err(refused)?, typed).map(Some),
        Asked::Create(new) => {
            let name = typed.label().map_err(refused)?;
            let kind = match new {
                New::Main => FlowKind::Main(typed.trigger(None, allowed).map_err(refused)?),
                New::Default | New::Sub => FlowKind::Default,
            };
            if typed.from.is_empty() {
                return Ok(Some(GraphOp::NewFlow { name, kind }));
            }
            let from = public(graph).into_iter().find(|flow| flow.id.get().to_string() == typed.from);
            let from = from.ok_or(changed("flows-gone"))?.id;
            Ok(Some(GraphOp::CopyFlow { from, name, kind }))
        }
        Asked::Edit { flow, was } => {
            let gone = if typed.exits.is_empty() { "flows-gone-kept" } else { "flows-sub-gone-kept" };
            let flow = find(*flow).ok_or(changed(gone))?;
            let name = typed.label().map_err(refused)?;
            let kind = match &flow.kind {
                FlowKind::Main(old) => FlowKind::Main(typed.trigger(Some(old), allowed).map_err(refused)?),
                FlowKind::Sub { exits } => {
                    // Ses sorties ont pu changer de nombre ou de place : le dire d'abord.
                    let stale = |key| if settings(flow) == *was { refused(key) } else { changed("flows-sub-changed") };
                    FlowKind::Sub { exits: bot_subs::renamed(exits, typed).map_err(stale)? }
                }
                FlowKind::Default => FlowKind::Default,
            };
            if (&name, &kind) == (&flow.name, &flow.kind) {
                return Ok(None);
            }
            if settings(flow) != *was {
                let sub = matches!(flow.kind, FlowKind::Sub { .. });
                return Err(changed(if sub { "flows-sub-changed" } else { "flows-changed" }));
            }
            if matches!(kind, FlowKind::Sub { .. }) && name != flow.name && bot_subs::named(graph, &name, Some(flow.id))
            {
                return Err(refused("flows-same-name"));
            }
            Ok(Some(GraphOp::SetFlow { id: flow.id, name, kind }))
        }
        Asked::Move { flow, up, was } => {
            if order(graph) != *was {
                return Err(changed("flows-order-changed"));
            }
            let shown = public(graph);
            let rank = shown.iter().position(|other| other.id == *flow).ok_or(changed("flows-gone"))?;
            let beside = if *up { rank.checked_sub(1) } else { rank.checked_add(1) };
            let beside = beside.and_then(|rank| shown.get(rank)).ok_or(refused("gesture-refused"))?;
            // Le rang dans le bot entier : un sous-parcours peut s'intercaler.
            let to = graph.flows().iter().position(|other| other.id == beside.id).ok_or(changed("flows-gone"))?;
            Ok(Some(GraphOp::MoveFlow { id: *flow, to }))
        }
        Asked::Remove { flow, was } => {
            let Some(flow) = find(*flow) else { return Ok(None) };
            if flow.kind == FlowKind::Default {
                return Err(refused("flows-keep-default"));
            }
            if matches!(flow.kind, FlowKind::Sub { .. }) {
                if !bot_subs::callers(graph, flow.id).is_empty() {
                    return Err(refused("flows-sub-called"));
                }
            } else if public(graph).len() == 1 {
                return Err(refused("flows-last"));
            }
            if seal(flow) != *was {
                return Err(changed("flows-remove-changed"));
            }
            Ok(Some(GraphOp::RemoveFlow { id: flow.id }))
        }
        Asked::Exit { flow, was, change } => {
            let gone = if *change == Change::Add { "flows-sub-gone-kept" } else { "flows-gone" };
            let flow = find(*flow).ok_or(changed(gone))?;
            if settings(flow) != *was {
                return Err(changed("flows-exits-changed"));
            }
            bot_subs::exit(flow, *change, typed).map(Some).map_err(refused)
        }
    }
}

/// Ce que dit la page après un geste.
#[derive(Default)]
pub(crate) struct Answer {
    /// Clé, et si c'est un refus.
    says: Option<(&'static str, bool)>,
    /// Le parcours visé ; `None` : le nouveau.
    pub(crate) flow: Option<FlowId>,
    /// Le nom refusé d'une sortie à ajouter à ce parcours.
    pub(crate) exit: Option<String>,
    /// La saisie refusée d'un formulaire de parcours, et l'état qu'elle avait vu ; `None` : à partir de celui d'aujourd'hui.
    pub(crate) typed: Option<(Typed, Option<String>)>,
    /// Déplacé vers le haut (`true`) ou le bas : le clavier reste sur la même flèche.
    moved: Option<bool>,
}

/// Une case à cocher : code, nom.
type Choice = (String, String);

/// Passer devant le parcours d'avant (`up`) ou derrière celui d'après (`down`).
struct Arrow {
    gesture: &'static str,
    /// Ce qu'elle fait, en nommant l'autre parcours ; `None` : rien à dépasser.
    past: Option<String>,
    /// Elle reprend le clavier.
    focus: bool,
}

struct Line {
    id: u32,
    name: String,
    /// Qui le voit, en une phrase.
    seen: String,
    /// Ses visites sur quatre semaines, et le nombre de ses écrans à regarder ; aucune s'il n'a pas encore été en ligne.
    visits: Option<(String, usize)>,
    blocks: usize,
    /// Règle les visiteurs, se déplace et se supprime ; sinon le parcours de tous les autres.
    main: bool,
    arrows: [Arrow; 2],
    told: Told,
    typed: Typed,
    languages: Vec<Choice>,
    settings: String,
    whole: String,
    /// Son formulaire a été refusé : il reste ouvert.
    open: bool,
}

#[derive(Template)]
#[template(path = "bot_flows.html")]
struct FlowsPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    edits: bool,
    says: Option<(&'static str, bool)>,
    /// Une flèche reprend le clavier : la phrase ne le prend pas.
    moved: bool,
    lines: Vec<Line>,
    subs: Subs,
    order: String,
    no_default: bool,
    /// Le formulaire d'un nouveau parcours, et s'il est ouvert.
    fresh: Typed,
    fresh_open: bool,
    languages: Vec<Choice>,
    /// « Qui voit quoi ? » ; `None` : le bot est vide.
    who: Option<Who>,
    channels: [(Channel, &'static str, &'static str); 2],
    /// Débuts de page permis ; vide : aucun.
    starts: String,
    op: String,
    /// Celui de « Le créer » : deux formulaires ne passent pas pour le même geste renvoyé.
    default_op: String,
    sub_op: String,
}

fn choices(locales: &[Locale], tr: &i18n::Tr<'_>) -> Vec<Choice> {
    locales.iter().map(|locale| (locale.as_str().to_owned(), language_name(tr, locale.as_str()))).collect()
}

fn line((graph, rank): (&Graph, usize), faults: &Faults, answer: &mut Answer, tr: &i18n::Tr<'_>) -> Option<Line> {
    let shown = public(graph);
    let flow = *shown.get(rank)?;
    let trigger = if let FlowKind::Main(trigger) = &flow.kind { Some(trigger) } else { None };
    let movable = |rank: Option<usize>| {
        let beside = rank.and_then(|rank| shown.get(rank)).filter(|other| other.kind != FlowKind::Default);
        beside.filter(|_| trigger.is_some()).map(|other| other.name.as_str().to_owned())
    };
    let (before, after) = (movable(rank.checked_sub(1)), movable(rank.checked_add(1)));
    let here = answer.flow == Some(flow.id);
    let kept = if here { answer.typed.take() } else { None };
    let open = kept.is_some();
    let (typed, saw) = kept.unwrap_or_else(|| (Typed::of(flow), None));
    // Arrivé au bout, l'autre flèche prend le clavier.
    let up = answer.moved.filter(|_| here).map(|up| if up { before.is_some() } else { after.is_none() });
    let arrow = |gesture, key, other: Option<String>, focus| Arrow {
        gesture,
        past: other.map(|other| tr.with(key, other)),
        focus,
    };
    let arrows =
        [arrow("up", "flows-up", before, up == Some(true)), arrow("down", "flows-down", after, up == Some(false))];
    Some(Line {
        id: flow.id.get(),
        name: flow.name.as_str().to_owned(),
        seen: seen(tr, &flow.kind),
        visits: None,
        blocks: flow.blocks.len(),
        main: trigger.is_some(),
        arrows,
        told: faults.flows.get(&flow.id).cloned().unwrap_or_default(),
        languages: choices(&offered(trigger), tr),
        typed,
        settings: saw.unwrap_or_else(|| settings(flow)),
        whole: seal(flow),
        open,
    })
}

async fn show(
    (state, headers, principal): (&AppState, &HeaderMap, &Principal),
    (from, visitor): (Option<String>, Option<Visitor>),
    (status, mut answer): (StatusCode, Answer),
) -> Response {
    let Ok(cap) = can_follow_bot(principal) else { return StatusCode::NOT_FOUND.into_response() };
    let (Some(op), Some(default_op), Some(sub_op)) = (fresh_op(), fresh_op(), fresh_op()) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let read = async {
        let mut conn = state.pool.acquire().await?;
        let allowed = state.links(&mut conn).await?;
        Ok::<_, crate::bot_names::ReadError>((pending(&mut conn, &cap, &allowed, Layer::Texts).await?, allowed))
    };
    let (read, allowed) = match read.await {
        Ok(read) => read,
        Err(error) => {
            tracing::error!(%error, "parcours du bot : erreur");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let who = match &read {
        Some((graph, _, found)) => {
            Some(who(state, visitor, (graph, &found.languages), &state.i18n.negotiate(headers)).await)
        }
        None => None,
    };
    let recent = match &read {
        Some(_) => Some(Recent::read(state, principal, true).await),
        None => None,
    };
    let mut page = with_nav(state, headers, principal, "/bot", |tr, csrf_token, nav| {
        let findings = read.as_ref().and_then(|(.., found)| found.findings.as_deref()).unwrap_or_default();
        // Aucun tant que le bot est vide.
        let graph = read.as_ref().map(|(graph, ..)| graph);
        let faults = Faults::new(findings, &[], &tr);
        let ranks = graph.into_iter().flat_map(|graph| (0..public(graph).len()).map(move |rank| (graph, rank)));
        let mut visits = graph.zip(recent.as_ref()).map(|(graph, recent)| recent.flows(graph, &tr)).unwrap_or_default();
        let lines = ranks.filter_map(|(graph, rank)| {
            let line = line((graph, rank), &faults, &mut answer, &tr)?;
            Some(Line { visits: FlowId::new(line.id).ok().and_then(|id| visits.remove(&id)), ..line })
        });
        let lines: Vec<Line> = lines.collect();
        // Ce qui reste à montrer d'une saisie refusée : celle d'un nouveau parcours, ou d'un parcours supprimé entre-temps.
        let subs = Subs::new(graph, &faults, (&mut answer, from.as_deref()), &tr);
        let typed = answer.typed.take().map(|(typed, _)| typed);
        let from = from.filter(|from| lines.iter().any(|line| line.id.to_string() == *from));
        let fresh_open = typed.is_some() || from.is_some();
        let pages: Vec<String> = allowed.pages().iter().map(address).collect();
        render(&FlowsPage {
            edits: can_edit_bot(principal).is_ok(),
            says: answer.says,
            moved: lines.iter().any(|line| line.arrows.iter().any(|arrow| arrow.focus)),
            no_default: lines.iter().all(|line| line.main),
            subs,
            lines,
            order: graph.map(order).unwrap_or_default(),
            fresh: typed.unwrap_or_else(|| Typed::copying(&from.unwrap_or_default())),
            fresh_open,
            languages: choices(&offered(None), &tr),
            who,
            channels: CHANNELS,
            starts: pages.join(separators(&tr).0),
            op: op.as_uuid().to_string(),
            default_op: default_op.as_uuid().to_string(),
            sub_op: sub_op.as_uuid().to_string(),
            tr,
            nav,
            csrf_token,
        })
    })
    .await;
    if page.status().is_success() {
        *page.status_mut() = status;
    }
    page
}

/// `from` : le parcours à dupliquer ; `channel`, `language` et `page` : le visiteur de « Qui voit quoi ? ».
pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let from = parameter(query.as_deref(), "from");
    let asked = (from, Visitor::read(query.as_deref()));
    show((&state, &headers, &principal), asked, (StatusCode::OK, Answer::default())).await
}

/// Ce qu'un geste a donné.
enum Written {
    /// Les changements en attente qui suivent ; `None` : rien n'était à faire.
    Now(Option<GraphDraft>),
    /// Renvoyé après une coupure : gardé la première fois, tel qu'il était alors.
    Before,
}

async fn write(
    state: &AppState,
    cap: &CanEditBot,
    op: BotOpId,
    (asked, typed): (&Asked, &Typed),
) -> Result<Written, Refusal> {
    let mut conn = state.pool.acquire().await.map_err(BotStoreError::from)?;
    if bot::is_done(&mut conn, cap, op).await? {
        return Ok(Written::Before);
    }
    let links = state.links(&mut conn).await?;
    let plan = |draft: &GraphDraft| plan(draft.graph(), asked, (typed, &links));
    let after = decided(&mut conn, (state, cap), op, plan).await;
    // Aucun changement en attente : la page le dit avec ses mots.
    after.map(Written::Now).map_err(|error| if error == GONE { Refusal(error.0, "flows-empty") } else { error })
}

pub(crate) async fn gesture(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    Path(gesture): Path<String>,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_edit_bot(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let Some(asked) = Asked::read(&gesture, &form) else { return StatusCode::BAD_REQUEST.into_response() };
    // Renvoyée après une coupure, une création garde son numéro : jamais deux parcours. Les autres gestes se reconnaissent à `was`.
    let op = if let Asked::Create(_) = asked {
        let typed = parameter(std::str::from_utf8(&form).ok(), "op");
        let Some(op) = typed.and_then(|op| BotOpId::parse(&op).ok()) else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        op
    } else {
        let Some(op) = fresh_op() else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
        op
    };
    let mut typed = Typed::read(&form);
    if let Asked::Create(New::Default) = asked {
        typed = Typed { name: state.i18n.negotiate(&headers).msg("flows-default-name"), ..Typed::default() };
    }
    let done = write(&state, &cap, op, (&asked, &typed)).await;
    let says = |key, wrong| Some((key, wrong));
    let answer = match (done, &asked) {
        // Le nouveau parcours s'ouvre dans l'éditeur, à dessiner.
        (Ok(Written::Now(Some(after))), Asked::Create(New::Main | New::Sub)) => {
            return go(&format!("/bot?flow={}", after.next_flow().saturating_sub(1)));
        }
        (Ok(Written::Before), _) => (StatusCode::OK, Answer { says: says("flows-before", false), ..Answer::default() }),
        (Ok(_), Asked::Move { flow, up, .. }) => {
            let (flow, moved) = (Some(*flow), Some(*up));
            (StatusCode::OK, Answer { says: says(asked.done(), false), flow, moved, ..Answer::default() })
        }
        (Ok(_), _) => (StatusCode::OK, Answer { says: says(asked.done(), false), ..Answer::default() }),
        (Err(Refusal(status, key)), Asked::Edit { flow, was }) => {
            // Une saisie qui en remplace une autre se redemande une fois, à partir de l'état désormais montré.
            let was = if status == StatusCode::CONFLICT { None } else { Some(was.clone()) };
            let typed = Some((typed, was));
            (status, Answer { says: says(key, true), flow: Some(*flow), typed, ..Answer::default() })
        }
        (Err(Refusal(status, key)), Asked::Exit { flow, change: Change::Add, .. }) => {
            let exit = typed.exits.into_iter().next();
            (status, Answer { says: says(key, true), flow: Some(*flow), exit, ..Answer::default() })
        }
        (Err(Refusal(status, key)), Asked::Create(New::Main | New::Sub)) => {
            (status, Answer { says: says(key, true), typed: Some((typed, None)), ..Answer::default() })
        }
        (Err(Refusal(status, key)), _) => (status, Answer { says: says(key, true), ..Answer::default() }),
    };
    show((&state, &headers, &principal), (None, None), answer).await
}
