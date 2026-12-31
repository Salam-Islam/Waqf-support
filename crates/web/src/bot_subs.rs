//! Sous-parcours du bot sur `/bot/flows` (P5-T12a3, BOT §16) : créer, dupliquer, renommer, supprimer, et leurs sorties. Une sortie est
//! désignée par son rang dans les fins et les appels : elle se renomme sans rien casser, et ne se retire que si aucune fin ne la rend.
//! Pur : `bot_flows` lit, écrit et répond.

use axum::http::StatusCode;
use domain::bot::Label;
use domain::bot::graph::{BlockId, BlockKind, Flow, FlowId, FlowKind, Graph, GraphOp};
use domain::limits;

use crate::bot_canvas::{Names, Reader};
use crate::bot_changes::separators;
use crate::bot_faults::{Faults, Told};
use crate::bot_flows::{Answer, Typed, refused, seal, settings};
use crate::bot_gesture::Refusal;
use crate::i18n::Tr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    Add,
    /// Le rang de la sortie à retirer.
    Remove(usize),
}

/// Les parcours qui appellent ce sous-parcours.
pub(crate) fn callers(graph: &Graph, sub: FlowId) -> Vec<&Flow> {
    let calls = |flow: &&Flow| flow.blocks.iter().any(|block| block.kind.called() == Some(sub));
    graph.flows().iter().filter(calls).collect()
}

/// Un autre sous-parcours que `but` porte ce nom : dans l'éditeur, un sous-parcours se choisit par son nom.
pub(crate) fn named(graph: &Graph, name: &Label, but: Option<FlowId>) -> bool {
    let subs = graph.flows().iter().filter(|flow| matches!(flow.kind, FlowKind::Sub { .. }));
    subs.into_iter().any(|flow| Some(flow.id) != but && same(&flow.name, name))
}

/// Une fin du sous-parcours rend cette sortie.
fn returned(flow: &Flow, rank: usize) -> bool {
    flow.blocks.iter().any(|block| matches!(block.kind, BlockKind::SubEnd { exit } if exit == rank))
}

fn same(a: &Label, b: &Label) -> bool {
    a.as_str().to_lowercase() == b.as_str().to_lowercase()
}

/// Des noms valides et tous différents : dans l'éditeur, une sortie se choisit par son nom.
fn names<'t>(typed: impl Iterator<Item = &'t str>) -> Result<Vec<Label>, &'static str> {
    let mut names: Vec<Label> = Vec::new();
    for name in typed {
        let name = Label::parse(name.trim()).map_err(|_| "flows-bad-exit")?;
        if names.iter().any(|other| same(other, &name)) {
            return Err("flows-same-exit");
        }
        if names.len() == limits::BOT_SUB_EXITS_MAX {
            return Err("flows-many-exits");
        }
        names.push(name);
    }
    if names.is_empty() { Err("flows-no-exit") } else { Ok(names) }
}

/// Le nom de chaque sortie d'un sous-parcours fait de blocs choisis : le titre de la réponse (`titles`) ou le début de ce que dit
/// le bloc où elle menait, sinon sa sorte ; numéroté s'il est pris.
pub(crate) fn exits_after(
    graph: &Graph,
    ways: &[Option<BlockId>],
    titles: &Names,
    tr: &Tr<'_>,
) -> Result<Vec<Label>, Refusal> {
    let blocks = || graph.flows().iter().flat_map(|flow| flow.blocks.iter().map(move |block| (flow, block)));
    let said = |way: &Option<BlockId>| {
        let Some((flow, block)) = way.and_then(|to| blocks().find(|(_, block)| block.id == to)) else {
            return [tr.msg("into-exit"), tr.msg("into-exit")];
        };
        let (kind, reader) = (&block.kind, Reader { graph, flow, names: titles, tr });
        if let Some(title) = kind.response().and_then(|id| titles.responses.get(&id)) {
            return [excerpt(title.clone()), reader.face(kind).1];
        }
        let own = kind.text().is_some() || kind.outside().is_some() || kind.picture().is_some();
        let parts = own.then(|| reader.body(kind)).flatten().unwrap_or_default();
        [excerpt(parts.into_iter().map(|part| part.text).collect()), reader.face(kind).1]
    };
    let mut names: Vec<Label> = Vec::new();
    for way in ways {
        let words = said(way);
        // Un début de texte peut ne pas faire un nom : une adresse coupée, un numéro, rien d'écrit.
        let tries = words
            .iter()
            .filter(|word| !word.is_empty())
            .flat_map(|word| std::iter::once(word.clone()).chain((2..=ways.len()).map(move |n| format!("{word} {n}"))));
        let free = |name: &Label| !names.iter().any(|other| same(other, name));
        let name = tries.filter_map(|name| Label::parse(&name).ok()).find(free);
        names.push(name.ok_or(Refusal(StatusCode::UNPROCESSABLE_ENTITY, "gesture-refused"))?);
    }
    Ok(names)
}

/// Le début d'un texte, sur une ligne, assez court pour un nom numéroté.
fn excerpt(text: String) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(limits::BOT_LABEL_ADVICE_CHARS) {
        Some((end, _)) => format!("{}…", line.get(..end).unwrap_or_default().trim_end()),
        None => line,
    }
}

/// Un sous-parcours vide, avec une sortie par ligne tapée ; ou la copie d'un autre, avec les siennes.
pub(crate) fn create(graph: &Graph, name: Label, typed: &Typed) -> Result<GraphOp, Refusal> {
    if named(graph, &name, None) {
        return Err(refused("flows-same-name"));
    }
    if typed.from.is_empty() {
        let lines = typed.exits.iter().flat_map(|text| text.lines()).filter(|line| !line.trim().is_empty());
        return Ok(GraphOp::NewFlow { name, kind: FlowKind::Sub { exits: names(lines).map_err(refused)? } });
    }
    let from = graph.flows().iter().find(|flow| typed.starts_from(&flow.id.get()));
    match from {
        Some(Flow { id, kind: kind @ FlowKind::Sub { .. }, .. }) => {
            Ok(GraphOp::CopyFlow { from: *id, name, kind: kind.clone() })
        }
        _ => Err(Refusal(StatusCode::CONFLICT, "flows-gone")),
    }
}

/// Les mêmes sorties, dans le même ordre, sous les noms tapés.
pub(crate) fn renamed(exits: &[Label], typed: &Typed) -> Result<Vec<Label>, &'static str> {
    if typed.exits.len() != exits.len() {
        return Err("gesture-refused");
    }
    names(typed.exits.iter().map(String::as_str))
}

pub(crate) fn exit(flow: &Flow, change: Change, typed: &Typed) -> Result<GraphOp, &'static str> {
    let FlowKind::Sub { exits } = &flow.kind else { return Err("gesture-refused") };
    match change {
        Change::Add => {
            let new = typed.exits.first().map(String::as_str).unwrap_or_default();
            let name = Label::parse(new.trim()).map_err(|_| "flows-bad-exit")?;
            // Seul le nouveau nom compte : un fichier importé peut déjà avoir deux sorties du même nom.
            if exits.iter().any(|other| same(other, &name)) {
                return Err("flows-same-exit");
            }
            if exits.len() == limits::BOT_SUB_EXITS_MAX {
                return Err("flows-many-exits");
            }
            Ok(GraphOp::NewExit { flow: flow.id, name })
        }
        Change::Remove(rank) if returned(flow, rank) => Err("flows-exit-used"),
        Change::Remove(_) if exits.len() == 1 => Err("flows-no-exit"),
        Change::Remove(rank) => Ok(GraphOp::RemoveExit { flow: flow.id, exit: rank }),
    }
}

pub(crate) struct Exit {
    pub(crate) name: String,
    /// Aucune fin ne la rend, et il en reste une autre.
    pub(crate) removable: bool,
}

pub(crate) struct Sub {
    pub(crate) id: u32,
    pub(crate) name: String,
    pub(crate) blocks: usize,
    pub(crate) exits: Vec<Exit>,
    /// Les parcours qui l'appellent ; `None` : aucun, il peut se supprimer.
    pub(crate) callers: Option<String>,
    pub(crate) told: Told,
    pub(crate) typed: Typed,
    /// L'état que le formulaire refusé avait lu, sinon celui d'aujourd'hui.
    pub(crate) settings: String,
    /// Celui d'aujourd'hui, pour les sorties que montre la page.
    pub(crate) now: String,
    pub(crate) whole: String,
    /// Son formulaire a été refusé : il reste ouvert.
    pub(crate) open: bool,
    /// Le nom refusé d'une sortie à ajouter.
    pub(crate) exit: Option<String>,
    /// Il lui reste de la place pour une sortie.
    pub(crate) room: bool,
}

pub(crate) struct Subs {
    pub(crate) lines: Vec<Sub>,
    /// Le formulaire d'un nouveau sous-parcours, et s'il est ouvert.
    pub(crate) fresh: Typed,
    pub(crate) open: bool,
    /// Ce qu'il montre a été refusé.
    pub(crate) refused: bool,
}

impl Subs {
    /// `graph` : aucun tant que le bot est vide. `from` : le sous-parcours à dupliquer. Prend dans `answer` les saisies qui sont les siennes.
    pub(crate) fn new(
        graph: Option<&Graph>,
        faults: &Faults,
        (answer, from): (&mut Answer, Option<&str>),
        tr: &Tr<'_>,
    ) -> Self {
        let lines: Vec<Sub> = graph
            .into_iter()
            .flat_map(|graph| graph.flows().iter().map(move |flow| (graph, flow)))
            .filter_map(|at| line(at, faults, answer, tr))
            .collect();
        // Une saisie refusée sans parcours à qui la rendre : celle d'un nouveau, ou d'un sous-parcours supprimé entre-temps.
        let kept = answer.typed.take_if(|(typed, _)| !typed.exits.is_empty()).map(|(typed, _)| typed);
        // Le nom d'une sortie à ajouter à un sous-parcours supprimé entre-temps.
        let kept = kept.or_else(|| answer.exit.take().map(Typed::leaving));
        let refused = kept.is_some();
        let from = from.filter(|from| lines.iter().any(|line| line.id.to_string() == *from));
        let open = refused || from.is_some();
        let fresh = kept.unwrap_or_else(|| Typed::copying(from.unwrap_or_default()));
        Self { lines, fresh, open, refused }
    }

    /// Les sorties tapées, une par ligne.
    pub(crate) fn exits(&self) -> String {
        self.fresh.exits.join("\n")
    }
}

fn line((graph, flow): (&Graph, &Flow), faults: &Faults, answer: &mut Answer, tr: &Tr<'_>) -> Option<Sub> {
    let FlowKind::Sub { exits } = &flow.kind else { return None };
    let here = answer.flow == Some(flow.id);
    let kept = if here { answer.typed.take() } else { None };
    let open = kept.is_some();
    let (mut typed, saw) = kept.unwrap_or_else(|| (Typed::of(flow), None));
    // Changé entre-temps : un nom tapé pour l'ancienne sortie de ce rang irait à une autre.
    if saw.is_none() {
        typed.exits = Typed::of(flow).exits;
    }
    // Isolé : un nom latin garde sa place dans une phrase arabe.
    let callers: Vec<String> =
        callers(graph, flow.id).iter().map(|flow| format!("\u{2068}{}\u{2069}", flow.name.as_str())).collect();
    let exit = |(rank, name): (usize, &Label)| Exit {
        name: name.as_str().to_owned(),
        removable: exits.len() > 1 && !returned(flow, rank),
    };
    Some(Sub {
        id: flow.id.get(),
        name: flow.name.as_str().to_owned(),
        blocks: flow.blocks.len(),
        exits: exits.iter().enumerate().map(exit).collect(),
        callers: (!callers.is_empty()).then(|| callers.join(separators(tr).0)),
        told: faults.flows.get(&flow.id).cloned().unwrap_or_default(),
        typed,
        settings: saw.unwrap_or_else(|| settings(flow)),
        now: settings(flow),
        whole: seal(flow),
        open,
        exit: if here { answer.exit.take() } else { None },
        room: exits.len() < limits::BOT_SUB_EXITS_MAX,
    })
}
