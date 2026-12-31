//! Faire un sous-parcours de blocs choisis (P5-T7) : ils y passent tels quels, avec leurs numéros, donc ce qui cite leurs réponses, leurs
//! chiffres et leurs notes les suivent. À leur place, un « Aller à » dont chaque sortie repart où ces blocs menaient.

use std::collections::BTreeSet;

use super::ops::{block_mut, flow_of, remove_block, set_exit};
use super::{Block, BlockId, BlockKind, Flow, FlowId, FlowKind, Graph, GraphOp, GraphOpError};
use crate::bot::Label;

impl Graph {
    /// Où mènent ces blocs hors d'eux, chaque suite une fois, dans l'ordre ; `None` : une sortie à relier.
    #[must_use]
    pub fn ways_out(&self, ids: &BTreeSet<BlockId>) -> Vec<Option<BlockId>> {
        ways_out(self.flows().iter().flat_map(|flow| &flow.blocks), ids)
    }
}

fn ways_out<'a>(blocks: impl Iterator<Item = &'a Block>, ids: &BTreeSet<BlockId>) -> Vec<Option<BlockId>> {
    let mut ways = Vec::new();
    for way in blocks.filter(|block| ids.contains(&block.id)).flat_map(|block| block.kind.exits()) {
        if !way.is_some_and(|to| ids.contains(&to)) && !ways.contains(&way) {
            ways.push(way);
        }
    }
    ways
}

pub(super) fn into_sub(
    flows: &mut Vec<Flow>,
    ids: &BTreeSet<BlockId>,
    (id, name, exits): (FlowId, Label, Vec<Label>),
    mut fresh: impl FnMut() -> Result<BlockId, GraphOpError>,
) -> Result<GraphOp, GraphOpError> {
    let home = flow_of(flows, ids)?;
    let (from, inner): (FlowId, Vec<Block>) =
        (home.id, home.blocks.iter().filter(|block| ids.contains(&block.id)).cloned().collect());
    // Un seul niveau d'appel ; une fin est toujours dans un sous-parcours.
    let fixed = |block: &Block| matches!(block.kind, BlockKind::Start { .. } | BlockKind::GoTo { .. });
    if matches!(home.kind, FlowKind::Sub { .. }) || inner.iter().any(fixed) {
        return Err(GraphOpError::Misplaced);
    }
    let ways = ways_out(inner.iter(), ids);
    // Tout s'y finit : rien ne suivrait l'appel, et une sortie que rien ne rend resterait à relier (ADR 0019).
    if ways.is_empty() {
        return Err(GraphOpError::Ends);
    }
    if exits.len() != ways.len() {
        return Err(GraphOpError::ExitCount);
    }
    // Entrées : là où mène un bloc resté dehors, et là où rien ne mène.
    let mut entries = Vec::new();
    for block in home.blocks.iter().filter(|block| !ids.contains(&block.id)) {
        let into = block.kind.exits().into_iter().enumerate();
        entries.extend(into.filter_map(|(exit, to)| to.filter(|to| ids.contains(to)).map(|to| (block.id, exit, to))));
    }
    let led: BTreeSet<BlockId> = home.blocks.iter().flat_map(|block| block.kind.exits()).flatten().collect();
    let heads: BTreeSet<BlockId> = entries.iter().map(|(.., to)| *to).chain(ids.difference(&led).copied()).collect();
    let mut heads = heads.into_iter();
    let (Some(head), None) = (heads.next(), heads.next()) else { return Err(GraphOpError::Entries) };

    let mut blocks = vec![Block { id: fresh()?, kind: BlockKind::Start { next: Some(head) } }];
    let mut ends = Vec::new();
    for exit in 0..ways.len() {
        ends.push(Block { id: fresh()?, kind: BlockKind::SubEnd { exit } });
    }
    for mut block in inner {
        for exit in block.kind.exits_mut() {
            if let Some(end) = ways.iter().position(|way| way == exit).and_then(|rank| ends.get(rank)) {
                *exit = Some(end.id);
            }
        }
        blocks.push(block);
    }
    blocks.append(&mut ends);
    let call = fresh()?;

    let mut back = Vec::new();
    for block in ids {
        back.push(remove_block(flows, *block, None)?);
    }
    flows.push(Flow { id, name, kind: FlowKind::Sub { exits }, blocks });
    back.push(GraphOp::RemoveFlow { id });
    let kind = BlockKind::GoTo { flow: id, exits: ways };
    let home = flows.iter_mut().find(|flow| flow.id == from).ok_or(GraphOpError::Unknown)?;
    home.blocks.push(Block { id: call, kind });
    // Retiré, l'appel laisse libres les sorties qui y menaient : celles des blocs remis ensuite.
    back.push(GraphOp::RemoveBlock { id: call });
    for (before, exit, _) in entries {
        set_exit(&mut block_mut(flows, before)?.kind, exit, Some(call))?;
    }
    back.reverse();
    Ok(GraphOp::Several(back))
}
