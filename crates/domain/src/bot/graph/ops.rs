//! Gestes logiques sur le graphe (P5-T1e3, BOT §16 « Enregistrement et versions ») : chaque geste est décidé ici, rend
//! le graphe suivant, relu par [`Graph::new`] (donc bien formé par construction), et son inverse exact (annuler). Un
//! identifiant de bloc ou de parcours est attribué ici et n'est jamais rendu : une restauration ne reprend qu'un
//! identifiant déjà attribué. La disposition (positions, notes) n'est pas un geste logique (`bot_layout`, `bot_notes`).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::mem::replace;

use super::copy::{copied, copied_kind};
use super::into_sub::into_sub;
use super::{Block, BlockId, BlockKind, Flow, FlowId, FlowKind, Graph, GraphError};
use crate::bot::Label;
use crate::limits;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GraphOpError {
    #[error("graphe refusé : {0}")]
    Graph(GraphError),
    #[error("bloc ou parcours inconnu")]
    Unknown,
    #[error("sortie absente")]
    Exit,
    #[error("place hors de la liste")]
    Position,
    /// Identifiant jamais attribué (restauration), ou compteur qui ne couvre pas le graphe.
    #[error("identifiant non attribué")]
    Fresh,
    #[error("compteur épuisé")]
    Exhausted,
    /// Une fin du sous-parcours rend encore cette sortie : la rebrancher ou la retirer d'abord.
    #[error("sortie encore rendue par une fin")]
    ExitUsed,
    /// Le nombre de sorties d'un sous-parcours ne change que par `NewExit` et `RemoveExit`.
    #[error("nombre de sorties à changer par son geste")]
    ExitCount,
    /// Recopié, un texte de ce bloc ou le nom de sa réponse ne tient plus : le raccourcir d'abord.
    #[error("un texte du bloc {0:?} ne tient plus une fois recopié")]
    CopyText(BlockId),
    /// Bloc sans place ici : un Début recopié, ou un bloc que l'on ne peut pas ranger dans un sous-parcours.
    #[error("bloc sans place dans ce parcours")]
    Misplaced,
    /// Fin copiée hors de son sous-parcours.
    #[error("fin copiée hors de son sous-parcours")]
    EndElsewhere,
    /// Appel copié dans un sous-parcours : un seul niveau d'appel.
    #[error("appel copié dans un sous-parcours")]
    CallInSub,
    /// Collés sur une sortie reliée, ces blocs finissent la marche : ce qui suivait resterait sans chemin.
    #[error("la suite de cette sortie n'aurait plus de chemin")]
    Ends,
    /// On entre dans ces blocs par plusieurs d'entre eux : un sous-parcours n'a qu'un Début.
    #[error("plusieurs entrées dans ces blocs")]
    Entries,
}

/// Un geste logique. Un nouveau bloc va à la fin de son parcours ; un nouveau parcours à déclencheur juste avant le
/// parcours par défaut, les autres à la fin. Retirer un bloc délie les sorties qui y menaient.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphOp {
    NewBlock {
        flow: FlowId,
        kind: BlockKind,
    },
    /// Nouveau bloc posé sur la sortie `exit` de `from` : il la prend, et sa première sortie mène là où elle menait. Il
    /// arrive sans lien ; s'il finit la marche, l'ancienne suite reste, à relier (constat « prêt »).
    InsertBlock {
        from: BlockId,
        exit: usize,
        kind: BlockKind,
    },
    /// Copie de blocs d'un même parcours, sous des numéros neufs ; leurs liens entre eux, et ce qu'ils citent les uns des autres, suivent.
    /// Sans `at` : dans leur parcours, avec les mêmes suites, et rien n'y mène encore. Sinon posés sur cette sortie, de n'importe quel
    /// parcours : elle mène au premier que rien d'autre ne précède et d'où l'on peut continuer, et la première sortie libre après lui mène là où elle menait.
    CopyBlocks {
        ids: BTreeSet<BlockId>,
        at: Option<(BlockId, usize)>,
    },
    /// Retire des blocs d'un même parcours, les derniers d'abord : ce qui menait à un bloc qui n'a plus qu'une suite y mène désormais.
    RemoveBlocks {
        ids: BTreeSet<BlockId>,
    },
    /// Fait de blocs d'un même parcours un nouveau sous-parcours, avec leurs numéros ; à leur place, un « Aller à » l'appelle, le dernier bloc
    /// créé. Rien ne change pour le visiteur. `exits` : un nom par sortie de [`Graph::ways_out`], ou un seul si tout se finit là.
    IntoSub {
        ids: BTreeSet<BlockId>,
        name: Label,
        exits: Vec<Label>,
    },
    /// Inverse d'un geste sur plusieurs blocs : ces gestes l'un après l'autre. Jamais accepté d'une requête.
    Several(Vec<Self>),
    RemoveBlock {
        id: BlockId,
    },
    /// Retire le bloc et fait mener à `to`, un autre bloc du parcours, chaque sortie qui y menait. L'écran envoie sa suite,
    /// quand il n'en a qu'une.
    BypassBlock {
        id: BlockId,
        to: Option<BlockId>,
    },
    /// Inverse d'un retrait : le bloc à sa place et les sorties `(bloc, rang)` à relier de nouveau, qui doivent encore
    /// mener à `instead` (libres après un retrait simple). Les
    /// restaurations ne viennent que d'un inverse gardé par le serveur (pile d'annulation, P5-T6) : l'écran ne les envoie
    /// jamais, et le stockage les refuse d'une requête.
    RestoreBlock {
        flow: FlowId,
        at: usize,
        block: Block,
        relink: Vec<(BlockId, usize)>,
        instead: Option<BlockId>,
    },
    SetBlock {
        id: BlockId,
        kind: BlockKind,
    },
    Link {
        from: BlockId,
        exit: usize,
        to: Option<BlockId>,
    },
    NewFlow {
        name: Label,
        kind: FlowKind,
    },
    /// Nouveau parcours, avec les blocs de `from` sous des numéros neufs ; rangé comme `NewFlow`.
    CopyFlow {
        from: FlowId,
        name: Label,
        kind: FlowKind,
    },
    RemoveFlow {
        id: FlowId,
    },
    RestoreFlow {
        at: usize,
        flow: Flow,
    },
    SetFlow {
        id: FlowId,
        name: Label,
        kind: FlowKind,
    },
    /// Change la priorité : le parcours va au rang `to`.
    MoveFlow {
        id: FlowId,
        to: usize,
    },
    /// Ajoute une sortie, la dernière, au sous-parcours et une suite libre à chaque « Aller à » qui l'appelle.
    NewExit {
        flow: FlowId,
        name: Label,
    },
    /// Retire une sortie qu'aucune fin ne rend, et sa suite dans chaque appel ; les fins suivantes gardent leur sortie.
    RemoveExit {
        flow: FlowId,
        exit: usize,
    },
    /// Inverse d'un retrait : la sortie à sa place et les suites `(appel, bloc visé)`. Comme les autres restaurations,
    /// jamais acceptée d'une requête.
    RestoreExit {
        flow: FlowId,
        at: usize,
        name: Label,
        relink: Vec<(BlockId, BlockId)>,
    },
}

impl GraphOp {
    /// Code de l'opération, pour l'événement et le journal (aucun texte du bot).
    pub fn code(&self) -> &'static str {
        match self {
            Self::NewBlock { .. } => "new_block",
            Self::InsertBlock { .. } => "insert_block",
            Self::CopyBlocks { .. } => "copy_blocks",
            Self::RemoveBlocks { .. } => "remove_blocks",
            Self::IntoSub { .. } => "into_sub",
            Self::Several(_) => "several",
            Self::RemoveBlock { .. } => "remove_block",
            Self::BypassBlock { .. } => "bypass_block",
            Self::RestoreBlock { .. } => "restore_block",
            Self::SetBlock { .. } => "set_block",
            Self::Link { .. } => "link",
            Self::NewFlow { .. } => "new_flow",
            Self::CopyFlow { .. } => "copy_flow",
            Self::RemoveFlow { .. } => "remove_flow",
            Self::RestoreFlow { .. } => "restore_flow",
            Self::SetFlow { .. } => "set_flow",
            Self::MoveFlow { .. } => "move_flow",
            Self::NewExit { .. } => "new_exit",
            Self::RemoveExit { .. } => "remove_exit",
            Self::RestoreExit { .. } => "restore_exit",
        }
    }

    /// Bloc ou parcours visé, pour le journal des gestes ; le code dit lequel des deux. Pour une insertion ou une copie collée, le bloc d'avant. Rien pour un nouveau parcours.
    pub fn target(&self) -> Option<u32> {
        match self {
            Self::NewFlow { .. } => None,
            Self::CopyBlocks { ids, at: None } | Self::RemoveBlocks { ids } | Self::IntoSub { ids, .. } => {
                ids.first().map(|id| id.0)
            }
            Self::Several(ops) => ops.first().and_then(Self::target),
            Self::RemoveBlock { id }
            | Self::BypassBlock { id, .. }
            | Self::SetBlock { id, .. }
            | Self::Link { from: id, .. }
            | Self::CopyBlocks { at: Some((id, _)), .. }
            | Self::InsertBlock { from: id, .. } => Some(id.0),
            Self::RestoreBlock { block, .. } => Some(block.id.0),
            Self::RestoreFlow { flow, .. } => Some(flow.id.0),
            Self::NewBlock { flow, .. }
            | Self::CopyFlow { from: flow, .. }
            | Self::RemoveFlow { id: flow }
            | Self::SetFlow { id: flow, .. }
            | Self::MoveFlow { id: flow, .. }
            | Self::NewExit { flow, .. }
            | Self::RemoveExit { flow, .. }
            | Self::RestoreExit { flow, .. } => Some(flow.0),
        }
    }

    /// Inverse d'un retrait : n'est fabriqué que par le serveur, jamais d'une requête.
    pub fn is_restore(&self) -> bool {
        matches!(
            self,
            Self::RestoreBlock { .. } | Self::RestoreFlow { .. } | Self::RestoreExit { .. } | Self::Several(_)
        )
    }
}

/// Graphe en attente, son numéro de révision et les prochains identifiants : un geste accepté avance la révision d'un,
/// un refus ne change rien.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphDraft {
    graph: Graph,
    revision: u64,
    next_block: u32,
    next_flow: u32,
}

impl GraphDraft {
    /// Les compteurs doivent dépasser tout identifiant du graphe, sous-parcours visés par un « Aller à » compris même
    /// absents, et questions citées de même (relus du stockage, jamais d'un import) : un nouveau parcours ou une nouvelle
    /// question ne reprend jamais un identifiant déjà visé.
    pub fn new(graph: Graph, revision: u64, next_block: u32, next_flow: u32) -> Result<Self, GraphOpError> {
        let flows = graph.flows();
        let called = |b: &Block| b.kind.called().is_some_and(|flow| flow.0 >= next_flow);
        let cited = |b: &Block| b.kind.cited().iter().any(|id| id.0 >= next_block);
        let ahead = |b: &Block| b.id.0 >= next_block || called(b) || cited(b);
        if flows.iter().any(|f| f.id.0 >= next_flow || f.blocks.iter().any(ahead)) {
            return Err(GraphOpError::Fresh);
        }
        Ok(Self { graph, revision, next_block, next_flow })
    }
    pub fn graph(&self) -> &Graph {
        &self.graph
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn next_block(&self) -> u32 {
        self.next_block
    }
    pub fn next_flow(&self) -> u32 {
        self.next_flow
    }

    /// Décide un geste : l'état suivant et le geste inverse, ou un refus sans effet.
    pub fn decide(&self, op: GraphOp) -> Result<(Self, GraphOp), GraphOpError> {
        let revision = self.revision.checked_add(1).ok_or(GraphOpError::Exhausted)?;
        let mut flows = self.graph.flows().to_vec();
        let (mut next_block, mut next_flow) = (self.next_block, self.next_flow);
        let mut fresh_block = || {
            let id = BlockId::new(next_block).map_err(GraphOpError::Graph)?;
            next_block = next_block.checked_add(1).ok_or(GraphOpError::Exhausted)?;
            Ok::<BlockId, GraphOpError>(id)
        };
        let inverse = match op {
            GraphOp::NewBlock { flow, kind } => {
                let id = fresh_block()?;
                flow_mut(&mut flows, flow)?.blocks.push(Block { id, kind });
                GraphOp::RemoveBlock { id }
            }
            GraphOp::InsertBlock { from, exit, kind } => insert_block(&mut flows, fresh_block()?, from, exit, kind)?,
            GraphOp::CopyBlocks { ids, at } => {
                copy_blocks(&mut flows, (&ids, at), fresh_block, &mut self.graph.answer_names())?
            }
            GraphOp::RemoveBlocks { ids } => remove_blocks(&mut flows, ids)?,
            GraphOp::IntoSub { ids, name, exits } => {
                into_sub(&mut flows, &ids, (fresh_flow(&mut next_flow)?, name, exits), fresh_block)?
            }
            GraphOp::Several(ops) => return self.several(ops, revision),
            GraphOp::RemoveBlock { id } => remove_block(&mut flows, id, None)?,
            GraphOp::BypassBlock { id, to } => remove_block(&mut flows, id, to)?,
            GraphOp::RestoreBlock { flow, at, block, relink, instead } => {
                restore_block(&mut flows, self.next_block, flow, at, block, (relink, instead))?
            }
            GraphOp::SetBlock { id, kind } => {
                let block = block_mut(&mut flows, id)?;
                GraphOp::SetBlock { id, kind: replace(&mut block.kind, kind) }
            }
            GraphOp::Link { from, exit, to } => {
                let block = block_mut(&mut flows, from)?;
                let old = set_exit(&mut block.kind, exit, to)?;
                GraphOp::Link { from, exit, to: old }
            }
            GraphOp::NewFlow { name, kind } => {
                let id = fresh_flow(&mut next_flow)?;
                let start = Block { id: fresh_block()?, kind: BlockKind::Start { next: None } };
                add_flow(&mut flows, Flow { id, name, kind, blocks: vec![start] });
                GraphOp::RemoveFlow { id }
            }
            GraphOp::CopyFlow { from, name, kind } => {
                let source = flows.iter().find(|f| f.id == from).ok_or(GraphOpError::Unknown)?;
                let id = fresh_flow(&mut next_flow)?;
                let copy = copied(source, (id, name, kind), self.graph.answer_names(), fresh_block)?;
                add_flow(&mut flows, copy);
                GraphOp::RemoveFlow { id }
            }
            GraphOp::RemoveFlow { id } => {
                let at = flows.iter().position(|f| f.id == id).ok_or(GraphOpError::Unknown)?;
                GraphOp::RestoreFlow { at, flow: flows.remove(at) }
            }
            GraphOp::RestoreFlow { at, flow } => {
                if flow.id.0 >= self.next_flow || flow.blocks.iter().any(|b| b.id.0 >= self.next_block) {
                    return Err(GraphOpError::Fresh);
                }
                if at > flows.len() {
                    return Err(GraphOpError::Position);
                }
                let id = flow.id;
                flows.insert(at, flow);
                GraphOp::RemoveFlow { id }
            }
            GraphOp::SetFlow { id, name, kind } => {
                let flow = flow_mut(&mut flows, id)?;
                // Une fin désigne sa sortie par son rang : une liste raccourcie en changerait le sens sans rien dire.
                if let (FlowKind::Sub { exits: old }, FlowKind::Sub { exits: new }) = (&flow.kind, &kind)
                    && old.len() != new.len()
                {
                    return Err(GraphOpError::ExitCount);
                }
                GraphOp::SetFlow { id, name: replace(&mut flow.name, name), kind: replace(&mut flow.kind, kind) }
            }
            GraphOp::MoveFlow { id, to } => {
                let at = flows.iter().position(|f| f.id == id).ok_or(GraphOpError::Unknown)?;
                if to >= flows.len() {
                    return Err(GraphOpError::Position);
                }
                let flow = flows.remove(at);
                flows.insert(to, flow);
                GraphOp::MoveFlow { id, to: at }
            }
            GraphOp::NewExit { flow, name } => {
                let at = sub_exits(&mut flows, flow)?.len();
                insert_exit(&mut flows, flow, at, name, Vec::new())?
            }
            GraphOp::RemoveExit { flow, exit } => remove_exit(&mut flows, flow, exit)?,
            GraphOp::RestoreExit { flow, at, name, relink } => insert_exit(&mut flows, flow, at, name, relink)?,
        };
        let graph = Graph::new(flows).map_err(GraphOpError::Graph)?;
        // Même contrôle qu'à la relecture : un geste ne rend jamais un brouillon que le stockage refuserait de relire.
        Ok((Self::new(graph, revision, next_block, next_flow)?, inverse))
    }

    fn several(&self, ops: Vec<GraphOp>, revision: u64) -> Result<(Self, GraphOp), GraphOpError> {
        let (mut draft, mut back) = (self.clone(), Vec::new());
        for op in ops {
            let (next, inverse) = draft.decide(op)?;
            (draft.graph, draft.next_block, draft.next_flow) = (next.graph, next.next_block, next.next_flow);
            back.push(inverse);
        }
        back.reverse();
        Ok((Self { revision, ..draft }, GraphOp::Several(back)))
    }
}

fn fresh_flow(next: &mut u32) -> Result<FlowId, GraphOpError> {
    let id = FlowId::new(*next).map_err(GraphOpError::Graph)?;
    *next = next.checked_add(1).ok_or(GraphOpError::Exhausted)?;
    Ok(id)
}

/// Un parcours à déclencheur juste avant le parcours par défaut, les autres à la fin.
fn add_flow(flows: &mut Vec<Flow>, flow: Flow) {
    let at = match flow.kind {
        FlowKind::Main(_) => flows.iter().position(|f| f.kind == FlowKind::Default),
        FlowKind::Default | FlowKind::Sub { .. } => None,
    };
    flows.insert(at.unwrap_or(flows.len()), flow);
}

fn insert_block(
    flows: &mut [Flow],
    id: BlockId,
    from: BlockId,
    exit: usize,
    mut kind: BlockKind,
) -> Result<GraphOp, GraphOpError> {
    if kind.exits().iter().any(Option::is_some) {
        return Err(GraphOpError::Exit);
    }
    let flow = flows.iter_mut().find(|f| f.blocks.iter().any(|b| b.id == from)).ok_or(GraphOpError::Unknown)?;
    let before = flow.blocks.iter_mut().find(|b| b.id == from).ok_or(GraphOpError::Unknown)?;
    let to = set_exit(&mut before.kind, exit, Some(id))?;
    if let Some(first) = kind.exits_mut().into_iter().next() {
        *first = to;
    }
    flow.blocks.push(Block { id, kind });
    Ok(removal(id, to))
}

/// Le parcours qui contient tous ces blocs, au moins un.
pub(super) fn flow_of<'a>(flows: &'a [Flow], ids: &BTreeSet<BlockId>) -> Result<&'a Flow, GraphOpError> {
    let first = ids.first().ok_or(GraphOpError::Unknown)?;
    let flow = flows.iter().find(|f| f.blocks.iter().any(|b| b.id == *first)).ok_or(GraphOpError::Unknown)?;
    let here = flow.blocks.iter().filter(|b| ids.contains(&b.id)).count();
    if here == ids.len() { Ok(flow) } else { Err(GraphOpError::Unknown) }
}

/// `taken` : les noms de réponse déjà pris.
fn copy_blocks(
    flows: &mut [Flow],
    (ids, at): (&BTreeSet<BlockId>, Option<(BlockId, usize)>),
    mut fresh: impl FnMut() -> Result<BlockId, GraphOpError>,
    taken: &mut BTreeSet<String>,
) -> Result<GraphOp, GraphOpError> {
    let source = flow_of(flows, ids)?;
    let into = match at {
        Some((from, _)) => flow_of(flows, &BTreeSet::from([from]))?,
        None => source,
    };
    let sub = matches!(into.kind, FlowKind::Sub { .. });
    let blocks: Vec<&Block> = source.blocks.iter().filter(|b| ids.contains(&b.id)).collect();
    let misfit = |block: &&Block| match &block.kind {
        BlockKind::Start { .. } => Some(GraphOpError::Misplaced),
        // Une fin désigne sa sortie par son rang : ailleurs, ce serait une autre sortie.
        BlockKind::SubEnd { .. } => (into.id != source.id).then_some(GraphOpError::EndElsewhere),
        BlockKind::GoTo { .. } => sub.then_some(GraphOpError::CallInSub),
        BlockKind::Message { .. }
        | BlockKind::Buttons { .. }
        | BlockKind::Answer(_)
        | BlockKind::Question { .. }
        | BlockKind::Team
        | BlockKind::Mark { .. }
        | BlockKind::Link { .. }
        | BlockKind::Video { .. }
        | BlockKind::Image { .. }
        | BlockKind::Article { .. }
        | BlockKind::List { .. } => None,
    };
    if let Some(error) = blocks.iter().find_map(misfit) {
        return Err(error);
    }
    let mut new = BTreeMap::new();
    for block in &blocks {
        new.insert(block.id, fresh()?);
    }
    // Ce qu'un texte cite hors de ces blocs reste la même question.
    let there = |id: BlockId| new.get(&id).copied().unwrap_or(id);
    let mut copies = Vec::new();
    for block in blocks {
        copies.push(Block { id: there(block.id), kind: copied_kind(block, there, taken)? });
    }
    let into = into.id;
    let mut back: Vec<GraphOp> = copies.iter().rev().map(|copy| GraphOp::RemoveBlock { id: copy.id }).collect();
    if let Some((from, exit)) = at {
        let heads = land(&mut copies);
        // De préférence là d'où l'on peut continuer.
        let goes_on = heads.iter().find(|head| free_exit(&mut copies, **head).is_some());
        let head = *goes_on.or(heads.first()).ok_or(GraphOpError::Unknown)?;
        let to = set_exit(&mut block_mut(flows, from)?.kind, exit, Some(head))?;
        if let Some(to) = to {
            *free_exit(&mut copies, head).ok_or(GraphOpError::Ends)? = Some(to);
        }
        back.insert(0, GraphOp::Link { from, exit, to });
    }
    flow_mut(flows, into)?.blocks.append(&mut copies);
    Ok(GraphOp::Several(back))
}

/// Coupe ce qui sort de ces blocs, et rend ceux où aucun des autres ne mène.
fn land(copies: &mut [Block]) -> Vec<BlockId> {
    let ids: BTreeSet<BlockId> = copies.iter().map(|copy| copy.id).collect();
    let mut reached = BTreeSet::new();
    for exit in copies.iter_mut().flat_map(|copy| copy.kind.exits_mut()) {
        *exit = exit.filter(|to| ids.contains(to));
        reached.extend(*exit);
    }
    copies.iter().map(|copy| copy.id).filter(|id| !reached.contains(id)).collect()
}

/// La première sortie libre en suivant ces blocs depuis `head`, la première sortie de chacun d'abord.
fn free_exit(copies: &mut [Block], head: BlockId) -> Option<&mut Option<BlockId>> {
    let (mut next, mut seen) = (vec![head], BTreeSet::new());
    let found = loop {
        let id = next.pop()?;
        if !seen.insert(id) {
            continue;
        }
        let exits = copies.iter().find(|copy| copy.id == id)?.kind.exits();
        if exits.contains(&None) {
            break id;
        }
        next.extend(exits.into_iter().flatten().rev());
    };
    let copy = copies.iter_mut().find(|copy| copy.id == found)?;
    copy.kind.exits_mut().into_iter().find(|exit| exit.is_none())
}

fn remove_blocks(flows: &mut [Flow], mut ids: BTreeSet<BlockId>) -> Result<GraphOp, GraphOpError> {
    let mut back = Vec::new();
    flow_of(flows, &ids)?;
    while !ids.is_empty() {
        let flow = flow_of(flows, &ids)?;
        let ends = |b: &&Block| ids.contains(&b.id) && b.kind.exits().iter().flatten().all(|to| !ids.contains(to));
        // Un parcours ne tourne pas en rond : il y a toujours un dernier.
        let last = flow.blocks.iter().find(ends).ok_or(GraphOpError::Unknown)?;
        let id = last.id;
        let next: BTreeSet<BlockId> = last.kind.exits().into_iter().flatten().collect();
        back.insert(0, remove_block(flows, id, next.first().copied().filter(|_| next.len() == 1))?);
        ids.remove(&id);
    }
    Ok(GraphOp::Several(back))
}

/// Le geste qui retire `id` et fait mener à `to` ce qui y menait.
fn removal(id: BlockId, to: Option<BlockId>) -> GraphOp {
    if to.is_some() { GraphOp::BypassBlock { id, to } } else { GraphOp::RemoveBlock { id } }
}

pub(super) fn remove_block(flows: &mut [Flow], id: BlockId, to: Option<BlockId>) -> Result<GraphOp, GraphOpError> {
    let flow = flows.iter_mut().find(|f| f.blocks.iter().any(|b| b.id == id)).ok_or(GraphOpError::Unknown)?;
    let at = flow.blocks.iter().position(|b| b.id == id).ok_or(GraphOpError::Unknown)?;
    let block = flow.blocks.remove(at);
    if to.is_some_and(|to| flow.blocks.iter().all(|b| b.id != to)) {
        return Err(GraphOpError::Unknown);
    }
    let mut relink = Vec::new();
    for other in &mut flow.blocks {
        for (exit, target) in other.kind.exits_mut().into_iter().enumerate() {
            if *target == Some(id) {
                *target = to;
                relink.push((other.id, exit));
            }
        }
    }
    Ok(GraphOp::RestoreBlock { flow: flow.id, at, block, relink, instead: to })
}

/// Remet un bloc retiré à sa place et relie de nouveau les sorties qui y menaient.
fn restore_block(
    flows: &mut [Flow],
    next_block: u32,
    flow: FlowId,
    at: usize,
    block: Block,
    (relink, instead): (Vec<(BlockId, usize)>, Option<BlockId>),
) -> Result<GraphOp, GraphOpError> {
    if block.id.0 >= next_block {
        return Err(GraphOpError::Fresh);
    }
    if relink.len() > limits::BOT_FLOW_BLOCKS_MAX * limits::BOT_BUTTONS_MAX {
        return Err(GraphOpError::Position);
    }
    let target = flow_mut(flows, flow)?;
    if at > target.blocks.len() {
        return Err(GraphOpError::Position);
    }
    let id = block.id;
    for (from, exit) in relink {
        let other = target.blocks.iter_mut().find(|b| b.id == from).ok_or(GraphOpError::Exit)?;
        // La sortie mène encore là où le retrait l'a laissée : sinon un lien posé depuis serait écrasé.
        if set_exit(&mut other.kind, exit, Some(id))? != instead {
            return Err(GraphOpError::Exit);
        }
    }
    target.blocks.insert(at, block);
    Ok(removal(id, instead))
}

fn sub_exits(flows: &mut [Flow], id: FlowId) -> Result<&mut Vec<Label>, GraphOpError> {
    match &mut flow_mut(flows, id)?.kind {
        FlowKind::Sub { exits } => Ok(exits),
        FlowKind::Main(_) | FlowKind::Default => Err(GraphOpError::Exit),
    }
}

/// Insère une sortie au rang `at` : nom, fins suivantes décalées, une suite dans chaque appel (libre, ou de `relink`).
fn insert_exit(
    flows: &mut [Flow],
    sub: FlowId,
    at: usize,
    name: Label,
    mut relink: Vec<(BlockId, BlockId)>,
) -> Result<GraphOp, GraphOpError> {
    let names = sub_exits(flows, sub)?;
    if at > names.len() || relink.len() > limits::BOT_BLOCKS_MAX {
        return Err(GraphOpError::Position);
    }
    names.insert(at, name);
    for end in sub_ends(flows, sub)?.filter(|end| **end >= at) {
        *end += 1;
    }
    for (call, exits) in calls(flows, sub) {
        let to = relink.iter().position(|(from, _)| *from == call).map(|i| relink.swap_remove(i).1);
        // Même nombre de suites que de sorties (`Graph::new`) : `at` est une place valide.
        exits.insert(at.min(exits.len()), to);
    }
    // Un lien en trop : bloc qui n'appelle pas ce sous-parcours, ou cité deux fois.
    if relink.is_empty() { Ok(GraphOp::RemoveExit { flow: sub, exit: at }) } else { Err(GraphOpError::Exit) }
}

fn remove_exit(flows: &mut [Flow], sub: FlowId, exit: usize) -> Result<GraphOp, GraphOpError> {
    let names = sub_exits(flows, sub)?;
    if exit >= names.len() {
        return Err(GraphOpError::Exit);
    }
    let name = names.remove(exit);
    for end in sub_ends(flows, sub)? {
        match (*end).cmp(&exit) {
            Ordering::Less => {}
            Ordering::Equal => return Err(GraphOpError::ExitUsed),
            Ordering::Greater => *end -= 1,
        }
    }
    let mut relink = Vec::new();
    for (call, exits) in calls(flows, sub) {
        let mut rest = exits.split_off(exit.min(exits.len())).into_iter();
        if let Some(Some(to)) = rest.next() {
            relink.push((call, to));
        }
        exits.extend(rest);
    }
    Ok(GraphOp::RestoreExit { flow: sub, at: exit, name, relink })
}

/// Le rang de sortie de chaque fin du sous-parcours.
fn sub_ends(flows: &mut [Flow], sub: FlowId) -> Result<impl Iterator<Item = &mut usize>, GraphOpError> {
    Ok(flow_mut(flows, sub)?
        .blocks
        .iter_mut()
        .filter_map(|b| if let BlockKind::SubEnd { exit } = &mut b.kind { Some(exit) } else { None }))
}

/// Chaque « Aller à » qui appelle ce sous-parcours, avec ses suites.
fn calls(flows: &mut [Flow], sub: FlowId) -> impl Iterator<Item = (BlockId, &mut Vec<Option<BlockId>>)> {
    flows.iter_mut().flat_map(|f| f.blocks.iter_mut()).filter_map(move |b| {
        if let BlockKind::GoTo { flow, exits } = &mut b.kind
            && *flow == sub
        {
            Some((b.id, exits))
        } else {
            None
        }
    })
}

fn flow_mut(flows: &mut [Flow], id: FlowId) -> Result<&mut Flow, GraphOpError> {
    flows.iter_mut().find(|f| f.id == id).ok_or(GraphOpError::Unknown)
}

pub(super) fn block_mut(flows: &mut [Flow], id: BlockId) -> Result<&mut Block, GraphOpError> {
    flows.iter_mut().flat_map(|f| f.blocks.iter_mut()).find(|b| b.id == id).ok_or(GraphOpError::Unknown)
}

/// Pose la suite de la sortie `exit` et rend l'ancienne ; refus si le bloc n'a pas cette sortie.
pub(super) fn set_exit(
    kind: &mut BlockKind,
    exit: usize,
    to: Option<BlockId>,
) -> Result<Option<BlockId>, GraphOpError> {
    kind.exits_mut().into_iter().nth(exit).map(|next| replace(next, to)).ok_or(GraphOpError::Exit)
}
