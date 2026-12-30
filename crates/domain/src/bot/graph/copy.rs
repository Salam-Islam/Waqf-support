//! Copier un parcours (P5-T12a) ou des blocs (P5-T7k, P5-T7d3) : mêmes blocs et mêmes textes, sous des numéros neufs. Les liens et les réponses citées suivent la
//! copie ; ce qui est hors du parcours (sous-parcours appelé, question qu'il pose) reste le même. Le nom d'une réponse est unique dans le
//! bot : celui de la copie est numéroté.

use std::collections::{BTreeMap, BTreeSet};

use super::{AnswerName, Block, BlockId, BlockKind, Flow, FlowId, FlowKind, GraphOpError};
use crate::bot::{Label, Texts};

/// `source` recopié sous l'identifiant `id`. `taken` : les noms de réponse déjà pris, en minuscules.
pub(super) fn copied(
    source: &Flow,
    (id, name, kind): (FlowId, Label, FlowKind),
    mut taken: BTreeSet<String>,
    mut fresh: impl FnMut() -> Result<BlockId, GraphOpError>,
) -> Result<Flow, GraphOpError> {
    // Une fin désigne sa sortie par son rang : la copie d'un sous-parcours garde le nombre de sorties.
    if let (FlowKind::Sub { exits: old }, FlowKind::Sub { exits: new }) = (&source.kind, &kind)
        && old.len() != new.len()
    {
        return Err(GraphOpError::ExitCount);
    }
    let mut ids = BTreeMap::new();
    for block in &source.blocks {
        ids.insert(block.id, fresh()?);
    }
    let there = |id: BlockId| ids.get(&id).copied().unwrap_or(id);
    let mut blocks = Vec::new();
    for block in &source.blocks {
        let kind = copied_kind(block, there, &mut taken)?;
        blocks.push(Block { id: there(block.id), kind });
    }
    Ok(Flow { id, name, kind, blocks })
}

/// Ce que contient `block`, ses liens et ses citations menés `there`. Le nom d'une réponse, numéroté, rejoint `taken`.
pub(super) fn copied_kind(
    block: &Block,
    there: impl Fn(BlockId) -> BlockId,
    taken: &mut BTreeSet<String>,
) -> Result<BlockKind, GraphOpError> {
    let mut kind = block.kind.clone();
    for exit in kind.exits_mut() {
        *exit = exit.map(&there);
    }
    if let Some(text) = kind.text_mut() {
        let entries = text.entries().iter().map(|(locale, text)| Ok((*locale, text.citing(&there)?)));
        // Un numéro plus long peut faire déborder un texte à sa limite.
        let entries = entries.collect::<Result<_, _>>().and_then(Texts::new);
        *text = entries.map_err(|_| GraphOpError::CopyText(block.id))?;
    }
    if let BlockKind::Question { name, .. } = &mut kind {
        *name = AnswerName::free(name.as_str(), taken).map_err(|_| GraphOpError::CopyText(block.id))?;
        taken.insert(name.as_str().to_lowercase());
    }
    Ok(kind)
}
