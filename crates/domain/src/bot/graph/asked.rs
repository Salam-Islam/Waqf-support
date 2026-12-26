//! Questions qu'un visiteur a pu lire avant chaque bloc (P5-T15b, BOT §17), sous-parcours dépliés. Sert à deux règles :
//! une question ne se pose qu'une fois sur un chemin, et un texte ne cite que la réponse d'une question d'avant.
//!
//! Une seule traversée par parcours, dans l'ordre des liens : le coût suit la taille du graphe, jamais le nombre de chemins.

use std::collections::{BTreeMap, BTreeSet};

use super::{Block, BlockId, BlockKind, Flow, FlowId, FlowKind, order};

type Questions = BTreeSet<BlockId>;

pub(super) struct Asked {
    /// Pour chaque bloc atteint depuis le Début de son parcours.
    pub before: BTreeMap<BlockId, Questions>,
    /// Premier « Aller à » trouvé dont le sous-parcours poserait de nouveau une question déjà posée.
    pub twice: Option<BlockId>,
}

/// Un sous-parcours, vu de ses appels.
struct Sub {
    blocks: Vec<BlockId>,
    asks: Questions,
    /// Questions posées avant chaque sortie qu'une fin atteinte rend.
    ends: BTreeMap<usize, Questions>,
}

/// Les parcours n'ont pas de boucle (vérifié avant).
pub(super) fn asked(flows: &[Flow]) -> Asked {
    let (subs, mains): (Vec<&Flow>, Vec<&Flow>) = flows.iter().partition(|f| matches!(f.kind, FlowKind::Sub { .. }));
    let mut out = Asked { before: BTreeMap::new(), twice: None };
    let mut known: BTreeMap<FlowId, Sub> = BTreeMap::new();
    for flow in subs {
        let before = spread(flow, &BTreeMap::new());
        let mut sub = Sub { blocks: before.keys().copied().collect(), asks: Questions::new(), ends: BTreeMap::new() };
        for (block, questions) in reached(flow, &before) {
            if block.kind.asks() {
                sub.asks.insert(block.id);
            }
            if let BlockKind::SubEnd { exit } = block.kind {
                sub.ends.entry(exit).or_default().extend(questions);
            }
        }
        known.insert(flow.id, sub);
        out.before.extend(before);
    }
    for flow in mains {
        let before = spread(flow, &known);
        for (block, questions) in reached(flow, &before) {
            let Some(sub) = block.kind.called().and_then(|id| known.get(&id)) else { continue };
            if !sub.asks.is_disjoint(questions) {
                out.twice = out.twice.or(Some(block.id));
            }
            for inner in &sub.blocks {
                out.before.entry(*inner).or_default().extend(questions);
            }
        }
        out.before.extend(before);
    }
    out
}

fn reached<'a>(
    flow: &'a Flow,
    before: &'a BTreeMap<BlockId, Questions>,
) -> impl Iterator<Item = (&'a Block, &'a Questions)> {
    flow.blocks.iter().filter_map(|b| Some((b, before.get(&b.id)?)))
}

/// Questions posées dans ce parcours, ou dans un sous-parcours qu'il appelle, avant chacun de ses blocs atteints.
fn spread(flow: &Flow, subs: &BTreeMap<FlowId, Sub>) -> BTreeMap<BlockId, Questions> {
    let mut before: BTreeMap<BlockId, Questions> =
        flow.blocks.first().map(|b| (b.id, Questions::new())).into_iter().collect();
    for block in order(flow).unwrap_or_default() {
        let Some(mut after) = before.get(&block.id).cloned() else { continue };
        if block.kind.asks() {
            after.insert(block.id);
        }
        let sub = block.kind.called().and_then(|id| subs.get(&id));
        for (exit, to) in block.kind.exits().into_iter().enumerate() {
            let Some(to) = to else { continue };
            // Une sortie que le sous-parcours ne rend jamais ne mène nulle part ; sous-parcours absent : toutes suivies.
            let inside = sub.map(|sub| sub.ends.get(&exit));
            if inside == Some(None) {
                continue;
            }
            let next = before.entry(to).or_default();
            next.extend(&after);
            next.extend(inside.flatten().into_iter().flatten());
        }
    }
    before
}
