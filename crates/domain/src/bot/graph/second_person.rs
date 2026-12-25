//! Changements à risque d'une mise en ligne (P5-T3c, décision V1, ADR 0019 §6, BOT §16) : ceux qui demandent l'accord d'une
//! deuxième personne. Fonction pure sur ce que montrent la version en ligne et la suivante ; dans le doute, l'accord
//! est demandé. Le retour à une version autre que la précédente le demande toujours : c'est au stockage de le dire.

use std::collections::{BTreeMap, BTreeSet};

use super::risk::{Shown, links, texts};
use super::{Block, BlockKind, FlowId, FlowKind, Graph};
use crate::{Locale, ResponseId};

/// Pourquoi l'accord d'une deuxième personne est demandé. Un code, jamais un texte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SecondPerson {
    /// Lien ajouté ou modifié dans un texte servi.
    Link,
    /// Demande d'identifiant ajoutée ou modifiée, suites comprises.
    Identifier,
    /// Réponse « procédure officielle » touchée, ajoutée, retirée, ou dont la marque change.
    Official,
    /// Langue servie ajoutée ou retirée.
    Language,
    /// Parcours public ajouté, déclencheur ou ordre de priorité changés.
    Trigger,
    /// Parcours supprimé.
    FlowRemoved,
    /// Sous-parcours appelé par deux parcours ou plus, avant ou après, modifié.
    SharedFlow,
}

impl SecondPerson {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Link => "link",
            Self::Identifier => "identifier",
            Self::Official => "official",
            Self::Language => "language",
            Self::Trigger => "trigger",
            Self::FlowRemoved => "flow_removed",
            Self::SharedFlow => "shared_flow",
        }
    }
}

fn prompts(graph: &Graph) -> Vec<&Block> {
    let blocks = graph.flows().iter().flat_map(|f| &f.blocks);
    blocks.filter(|b| matches!(b.kind, BlockKind::AskId { .. })).collect()
}

/// Parcours que le serveur peut choisir, dans leur ordre de priorité, avec leur déclencheur.
fn triggers(graph: &Graph) -> Vec<(FlowId, &FlowKind)> {
    let public = graph.flows().iter().filter(|f| !matches!(f.kind, FlowKind::Sub { .. }));
    public.map(|f| (f.id, &f.kind)).collect()
}

/// Deux parcours au moins appellent-ils celui-ci ?
fn shared(graph: &Graph, id: FlowId) -> bool {
    let calls = |b: &Block| matches!(b.kind, BlockKind::GoTo { flow, .. } if flow == id);
    graph.flows().iter().filter(|f| f.blocks.iter().any(calls)).count() >= 2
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
        let known = old.get(key).map_or_default(|t| links(t));
        links(text).iter().any(|link| !known.contains(link))
    };
    if texts(after).iter().any(new_link) {
        out.insert(SecondPerson::Link);
    }
    let asked = prompts(before.graph);
    if prompts(after.graph).iter().any(|block| !asked.contains(block)) {
        out.insert(SecondPerson::Identifier);
    }
    if official(before) != official(after) {
        out.insert(SecondPerson::Official);
    }
    let served = |s: &Shown<'_>| s.languages.iter().copied().collect::<BTreeSet<Locale>>();
    if served(before) != served(after) {
        out.insert(SecondPerson::Language);
    }
    if triggers(before.graph) != triggers(after.graph) {
        out.insert(SecondPerson::Trigger);
    }
    for old in before.graph.flows() {
        match after.graph.flows().iter().find(|f| f.id == old.id) {
            None => {
                out.insert(SecondPerson::FlowRemoved);
            }
            Some(new) if (shared(before.graph, old.id) || shared(after.graph, old.id)) && new != old => {
                out.insert(SecondPerson::SharedFlow);
            }
            Some(_) => {}
        }
    }
    out
}
