//! « Annuler ce changement » (P5-T6, BOT §13) : un bloc ou un parcours redevient, dans les changements en attente, ce qu'il est
//! dans la version en ligne. Une ligne de la page de relecture dit tout ce qui a changé d'un bloc : elle s'annule en une fois. Un
//! bloc ajouté ou retiré emporte ou retrouve les liens qui y mènent, pour que le chemin reste fermé autant que possible.

use super::undo::{block, flow, place, restore};
use super::{BlockId, BlockKind, FlowId, FlowKind, Graph, GraphChange, GraphDraft, GraphOp, compare};

/// Ce qu'une ligne de la page de relecture désigne dans le graphe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Flow(FlowId),
    Block(BlockId),
}

/// Les changements en attente une fois `part` repris de `live`, une révision plus loin, et le geste qui le dit au journal.
/// `None` : rien à reprendre, ou un autre changement est à annuler d'abord (suite vers un bloc encore retiré).
#[must_use]
pub fn take_back(live: &Graph, draft: &GraphDraft, part: Part) -> Option<(GraphDraft, GraphOp)> {
    let ops = match part {
        Part::Flow(id) => flow_ops(live, draft.graph(), id)?,
        Part::Block(id) => block_ops(live, draft.graph(), id)?,
    };
    let said = ops.first()?.clone();
    let mut after = draft.clone();
    for op in ops {
        after = after.decide(op).ok()?.0;
    }
    let left = compare(live, after.graph()).into_iter().any(|change| of(change) == Some(part));
    if left || after.graph() == draft.graph() {
        return None;
    }
    let after =
        GraphDraft::new(after.graph().clone(), draft.revision().checked_add(1)?, after.next_block(), after.next_flow());
    Some((after.ok()?, said))
}

/// Une ligne qui peut s'annuler ici : un bloc dont le parcours existe des deux côtés (sinon c'est le parcours qui s'annule), un
/// parcours qui garde son nombre de sorties (seul un import le change ainsi).
#[must_use]
pub fn can_take_back(live: &Graph, draft: &Graph, part: Part) -> bool {
    match part {
        Part::Block(id) => match (block(live, id), block(draft, id)) {
            (Some((was, _)), Some((is, _))) => was.id == is.id,
            (Some((was, _)), None) => flow(draft, was.id).is_some(),
            (None, Some((is, _))) => flow(live, is.id).is_some(),
            (None, None) => false,
        },
        Part::Flow(id) => match (flow(live, id), flow(draft, id)) {
            (Some(was), Some(is)) => match (&was.kind, &is.kind) {
                (FlowKind::Sub { exits: was }, FlowKind::Sub { exits: is }) => was.len() == is.len(),
                _ => true,
            },
            (was, is) => was.is_some() || is.is_some(),
        },
    }
}

/// L'ordre des blocs n'a pas de geste, ni d'effet pour les visiteurs : il n'est à personne.
fn of(change: GraphChange) -> Option<Part> {
    match change {
        GraphChange::FlowAdded(id)
        | GraphChange::FlowRemoved(id)
        | GraphChange::FlowMoved(id)
        | GraphChange::FlowName(id)
        | GraphChange::FlowKind(id) => Some(Part::Flow(id)),
        GraphChange::BlockOrder(_) => None,
        GraphChange::BlockAdded(id)
        | GraphChange::BlockRemoved(id)
        | GraphChange::Kind(id)
        | GraphChange::Links(id)
        | GraphChange::Text { block: id, .. } => Some(Part::Block(id)),
    }
}

fn flow_ops(live: &Graph, draft: &Graph, id: FlowId) -> Option<Vec<GraphOp>> {
    Some(match (flow(live, id), flow(draft, id)) {
        (None, None) => return None,
        (None, Some(_)) => vec![GraphOp::RemoveFlow { id }],
        (Some(was), None) => vec![GraphOp::RestoreFlow { at: place(live, draft, id)?, flow: was.clone() }],
        (Some(was), Some(is)) => {
            let mut ops = Vec::new();
            if (&was.name, &was.kind) != (&is.name, &is.kind) {
                ops.push(GraphOp::SetFlow { id, name: was.name.clone(), kind: was.kind.clone() });
            }
            if compare(live, draft).contains(&GraphChange::FlowMoved(id)) {
                ops.push(GraphOp::MoveFlow { id, to: place(live, draft, id)? });
            }
            ops
        }
    })
}

fn block_ops(live: &Graph, draft: &Graph, id: BlockId) -> Option<Vec<GraphOp>> {
    let link = |(from, exit), to| GraphOp::Link { from, exit, to };
    Some(match (block(live, id), block(draft, id)) {
        (None, None) => return None,
        (Some((_, was)), Some(_)) => vec![GraphOp::SetBlock { id, kind: was.kind.clone() }],
        (None, Some((home, added))) => {
            // Ce qui menait au bloc ajouté mène à sa suite si elle est ajoutée elle aussi, sinon de nouveau où il menait.
            let next = only_next(&added.kind);
            let chained = next.is_some_and(|next| block(live, next).is_none());
            let relink = pointing(draft, home.id, id).into_iter().map(|(from, exit)| {
                let was = twin(live, draft, from).and_then(|exits| exits.get(exit).copied());
                let was = was.filter(|to| !chained && to.is_none_or(|to| block(draft, to).is_some()));
                link((from, exit), was.unwrap_or(next))
            });
            std::iter::once(GraphOp::RemoveBlock { id }).chain(relink).collect()
        }
        (Some((home, _)), None) => {
            // Le retrait a pu relier ce qui y menait à sa suite : le chemin repasse par lui. Une sortie reliée ailleurs depuis
            // reste où on l'a mise.
            let next = skipped_to(live, draft, home.id, id);
            let relink = pointing(live, home.id, id).into_iter().filter(|(from, exit)| {
                let now =
                    twin(live, draft, *from).and_then(|_| block(draft, *from)?.1.kind.exits().get(*exit).copied());
                now.flatten().is_some_and(|to| next.contains(&to))
            });
            let relink = relink.map(|at| link(at, Some(id)));
            std::iter::once(restore(live, draft, id)?).chain(relink).collect()
        }
    })
}

/// Le seul bloc où mène celui-ci ; `None` s'il s'arrête là ou s'il y a un choix.
fn only_next(kind: &BlockKind) -> Option<BlockId> {
    let exits = kind.exits();
    let first = exits.first().copied().flatten();
    first.filter(|_| exits.iter().all(|to| *to == first))
}

/// Où a pu être reliée une sortie qui menait à `id`, retiré : sa suite en ligne, par-delà les blocs retirés avec lui ou
/// revenus sans que rien n'y mène encore.
fn skipped_to(live: &Graph, draft: &Graph, home: FlowId, id: BlockId) -> Vec<BlockId> {
    let mut found = vec![id];
    let mut at = 0;
    while let Some(from) = found.get(at).copied() {
        at += 1;
        if from == id || pointing(draft, home, from).is_empty() {
            let next = block(live, from).into_iter().flat_map(|(_, b)| b.kind.exits()).flatten();
            for to in next {
                if !found.contains(&to) {
                    found.push(to);
                }
            }
        }
    }
    found
}

/// Les sorties `(bloc, rang)` du parcours qui mènent à `id`.
fn pointing(graph: &Graph, home: FlowId, id: BlockId) -> Vec<(BlockId, usize)> {
    let blocks = flow(graph, home).into_iter().flat_map(|flow| &flow.blocks);
    blocks
        .flat_map(|b| b.kind.exits().into_iter().enumerate().map(move |(exit, to)| (b.id, exit, to)))
        .filter(|(_, _, to)| *to == Some(id))
        .map(|(from, exit, _)| (from, exit))
        .collect()
}

/// Les sorties en ligne d'un bloc resté le même : autant de sorties des deux côtés, sinon leurs rangs ne se répondent plus.
fn twin(live: &Graph, draft: &Graph, id: BlockId) -> Option<Vec<Option<BlockId>>> {
    let (was, is) = (block(live, id)?.1.kind.exits(), block(draft, id)?.1.kind.exits());
    (was.len() == is.len()).then_some(was)
}
