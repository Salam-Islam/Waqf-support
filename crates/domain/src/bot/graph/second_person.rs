//! Changements à risque d'une mise en ligne (P5-T3c, décision V1, ADR 0019 §6, BOT §16) : ceux qui demandent l'accord d'une
//! deuxième personne. Fonction pure sur ce que montrent la version en ligne et la suivante ; dans le doute, l'accord
//! est demandé. Le retour à une version autre que la précédente le demande toujours : c'est au stockage de le dire.

use std::collections::{BTreeMap, BTreeSet};

use super::risk::{Shown, labelled, outside, pictures, texts};
use super::{Block, BlockId, BlockKind, FlowId, FlowKind, Graph};
use crate::{Locale, ResponseId};

/// Pourquoi l'accord d'une deuxième personne est demandé. Un code, jamais un texte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SecondPerson {
    /// Lien ajouté, ou modifié dans son adresse ou son libellé, dans un texte servi ou un bloc Lien ou Vidéo.
    Link,
    /// Image ajoutée, remplacée, ou décrite autrement (BOT §17).
    Image,
    /// Question au visiteur ou envoi vers une liste, ajouté ou modifié, suites comprises, ou nouveau chemin qui y mène.
    Question,
    /// Réponse « procédure officielle » touchée, ajoutée, retirée, dont la marque change, ou dont un chemin change.
    Official,
    /// Langue servie ajoutée ou retirée.
    Language,
    /// Parcours public ajouté, déclencheur ou ordre de priorité changés.
    Trigger,
    /// Parcours supprimé.
    FlowRemoved,
    /// Sous-parcours appelé par deux parcours ou plus, avant ou après, modifié, neuf, ou qui perd un appel.
    SharedFlow,
}

impl SecondPerson {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Link => "link",
            Self::Image => "image",
            Self::Question => "question",
            Self::Official => "official",
            Self::Language => "language",
            Self::Trigger => "trigger",
            Self::FlowRemoved => "flow_removed",
            Self::SharedFlow => "shared_flow",
        }
    }
}

fn questions(graph: &Graph) -> Vec<&Block> {
    graph.flows().iter().flat_map(|f| &f.blocks).filter(|b| b.kind.collects()).collect()
}

/// Parcours que le serveur peut choisir, dans leur ordre de priorité, avec leur déclencheur.
fn triggers(graph: &Graph) -> Vec<(FlowId, &FlowKind)> {
    let public = graph.flows().iter().filter(|f| !matches!(f.kind, FlowKind::Sub { .. }));
    public.map(|f| (f.id, &f.kind)).collect()
}

/// Deux parcours au moins appellent-ils celui-ci ?
fn shared(graph: &Graph, id: FlowId) -> bool {
    let calls = |b: &Block| b.kind.called() == Some(id);
    graph.flows().iter().filter(|f| f.blocks.iter().any(calls)).count() >= 2
}

/// Blocs qui appellent ce sous-parcours.
fn callers(graph: &Graph, id: FlowId) -> BTreeSet<BlockId> {
    let calls = |b: &&Block| b.kind.called() == Some(id);
    graph.flows().iter().flat_map(|f| &f.blocks).filter(calls).map(|b| b.id).collect()
}

/// Un pas d'un chemin vers un bloc surveillé : une sortie par son rang, l'entrée d'un sous-parcours, la réponse montrée.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Step {
    Exit(usize, BlockId),
    Into(BlockId),
    Shows(ResponseId),
}

/// Tous les pas que peut suivre un visiteur vers un bloc que `watched` désigne. Un bloc présent dans le graphe mais hors
/// d'atteinte (sous-parcours que rien n'appelle) ne compte pas.
fn routes(graph: &Graph, watched: impl Fn(&BlockKind) -> bool) -> BTreeSet<(BlockId, Step)> {
    let blocks: BTreeMap<BlockId, &Block> = graph.flows().iter().flat_map(|f| &f.blocks).map(|b| (b.id, b)).collect();
    let first = |id: FlowId| graph.flows().iter().find(|f| f.id == id).and_then(|f| f.blocks.first()).map(|b| b.id);
    let steps = |block: &Block| -> Vec<(Step, BlockId)> {
        let exits = block.kind.exits().into_iter().enumerate();
        let mut out: Vec<_> = exits.filter_map(|(rank, to)| to.map(|to| (Step::Exit(rank, to), to))).collect();
        if let Some(flow) = block.kind.called() {
            out.extend(first(flow).map(|to| (Step::Into(to), to)));
        }
        out
    };
    let mut todo: Vec<BlockId> = triggers(graph).into_iter().filter_map(|(id, _)| first(id)).collect();
    let mut seen = BTreeSet::new();
    let (mut edges, mut to_mark, mut out) = (Vec::new(), Vec::new(), BTreeSet::new());
    while let Some(id) = todo.pop() {
        let Some(block) = blocks.get(&id).filter(|_| seen.insert(id)) else { continue };
        if watched(&block.kind) {
            to_mark.push(id);
            if let Some(response) = block.kind.response() {
                out.insert((id, Step::Shows(response)));
            }
        }
        for (step, to) in steps(block) {
            edges.push((id, step, to));
            todo.push(to);
        }
    }
    // Remonte des blocs surveillés vers l'entrée ; chaque bloc n'est traité qu'une fois.
    let mut marked = BTreeSet::new();
    while let Some(id) = to_mark.pop() {
        if marked.insert(id) {
            for (from, step, _) in edges.iter().filter(|(_, _, to)| *to == id) {
                out.insert((*from, *step));
                to_mark.push(*from);
            }
        }
    }
    out
}

fn official_routes(shown: &Shown<'_>) -> BTreeSet<(BlockId, Step)> {
    routes(shown.graph, |kind| kind.response().is_some_and(|id| shown.official.contains(&id)))
}

fn question_routes(graph: &Graph) -> BTreeSet<(BlockId, Step)> {
    routes(graph, BlockKind::collects)
}

/// Textes servis de chaque réponse officielle.
fn official<'a>(shown: &Shown<'a>) -> BTreeMap<ResponseId, BTreeMap<Locale, &'a str>> {
    let marked = shown.responses.iter().filter(|(id, _)| shown.official.contains(id));
    let served = |list: &'a [(Locale, String)]| {
        list.iter().filter(|(l, _)| shown.languages.contains(l)).map(|(l, t)| (*l, t.as_str())).collect()
    };
    marked.map(|(id, list)| (*id, served(list))).collect()
}

/// Raisons de demander un accord pour passer de `before`, la version en ligne, à `after`. Vide : une personne suffit.
#[must_use]
pub fn second_person(before: &Shown<'_>, after: &Shown<'_>) -> BTreeSet<SecondPerson> {
    let mut out = BTreeSet::new();
    let old = texts(before);
    let new_link = |(key, text): (&_, &&str)| {
        let known = old.get(key).map_or_default(|t| labelled(t));
        labelled(text).iter().any(|link| !known.contains(link))
    };
    let known = outside(before);
    if texts(after).iter().any(new_link) || outside(after).iter().any(|(at, link)| known.get(at) != Some(link)) {
        out.insert(SecondPerson::Link);
    }
    let known = pictures(before);
    if pictures(after).iter().any(|(at, picture)| known.get(at) != Some(picture)) {
        out.insert(SecondPerson::Image);
    }
    let asked = questions(before.graph);
    let new_question = questions(after.graph).iter().any(|block| !asked.contains(block));
    if new_question || !question_routes(after.graph).is_subset(&question_routes(before.graph)) {
        out.insert(SecondPerson::Question);
    }
    if official(before) != official(after) || official_routes(before) != official_routes(after) {
        out.insert(SecondPerson::Official);
    }
    let served = |s: &Shown<'_>| s.languages.iter().copied().collect::<BTreeSet<Locale>>();
    if served(before) != served(after) {
        out.insert(SecondPerson::Language);
    }
    if triggers(before.graph) != triggers(after.graph) {
        out.insert(SecondPerson::Trigger);
    }
    let find = |graph: &Graph, id| graph.flows().iter().find(|f| f.id == id).cloned();
    if before.graph.flows().iter().any(|old| find(after.graph, old.id).is_none()) {
        out.insert(SecondPerson::FlowRemoved);
    }
    let touched = |id: FlowId| {
        let (was, is) = (shared(before.graph, id), shared(after.graph, id));
        (was || is) && find(before.graph, id) != find(after.graph, id)
            || was && !callers(before.graph, id).is_subset(&callers(after.graph, id))
    };
    if before.graph.flows().iter().chain(after.graph.flows()).any(|f| touched(f.id)) {
        out.insert(SecondPerson::SharedFlow);
    }
    out
}
