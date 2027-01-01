//! Annuler un écart écarté par un retour arrière (P5-T3b4b2, BOT §6.5) : le geste qui remet, dans les changements en
//! attente, la valeur de la version en ligne pour ce seul élément. Le geste passe ensuite par `GraphDraft::decide`, qui
//! refuse un graphe mal formé. Les restaurations viennent ici du serveur (version en ligne), jamais d'une requête.

use super::compare::became;
use super::ops::set_exit;
use super::{Block, BlockId, BlockKind, Flow, FlowId, Graph, GraphChange, GraphOp, TextOf};
use std::mem::discriminant;

use crate::Locale;
use crate::bot::Texts;

/// Le geste qui annule `change` dans `draft` d'après `live`. `None` si l'élément manque ou si aucun geste n'existe (ordre
/// des blocs, sans effet pour le visiteur). `decide` peut refuser le geste rendu quand un autre écart doit être annulé
/// d'abord (suite vers un bloc encore retiré). Les réglages d'une question se remettent seuls, ses suites aussi (« on peut passer »
/// compris) ; de même l'adresse d'un lien ou d'une vidéo et l'image d'un bloc Image, l'article d'un bloc Article ; ailleurs, une sorte de bloc ou un nombre de sorties changés reprennent tout le bloc, textes compris ; des suites changées seules laissent les textes.
#[must_use]
pub fn undo(live: &Graph, draft: &Graph, change: GraphChange) -> Option<GraphOp> {
    match change {
        GraphChange::FlowAdded(id) => flow(draft, id).map(|_| GraphOp::RemoveFlow { id }),
        GraphChange::FlowRemoved(id) => {
            Some(GraphOp::RestoreFlow { at: place(live, draft, id)?, flow: flow(live, id)?.clone() })
        }
        GraphChange::FlowMoved(id) => {
            flow(draft, id)?;
            Some(GraphOp::MoveFlow { id, to: place(live, draft, id)? })
        }
        GraphChange::FlowName(id) => {
            let (was, is) = (flow(live, id)?, flow(draft, id)?);
            Some(GraphOp::SetFlow { id, name: was.name.clone(), kind: is.kind.clone() })
        }
        GraphChange::FlowKind(id) => {
            let (was, is) = (flow(live, id)?, flow(draft, id)?);
            Some(GraphOp::SetFlow { id, name: is.name.clone(), kind: was.kind.clone() })
        }
        GraphChange::BlockOrder(_) => None,
        GraphChange::BlockAdded(id) => block(draft, id).map(|_| GraphOp::RemoveBlock { id }),
        GraphChange::BlockRemoved(id) => restore(live, draft, id),
        GraphChange::Links(id) => {
            let (was, mut kind) = (&block(live, id)?.1.kind, block(draft, id)?.1.kind.clone());
            if let (
                BlockKind::Question { received: old, skipped: old_skip, .. },
                BlockKind::Question { received, skipped, .. },
            ) = (was, &mut kind)
            {
                (*received, *skipped) = (*old, *old_skip);
                return Some(GraphOp::SetBlock { id, kind });
            }
            let exits = was.exits();
            if discriminant(was) != discriminant(&kind) || exits.len() != kind.exits().len() {
                return Some(GraphOp::SetBlock { id, kind: was.clone() });
            }
            for (exit, target) in exits.into_iter().enumerate() {
                set_exit(&mut kind, exit, target).ok()?;
            }
            Some(GraphOp::SetBlock { id, kind })
        }
        GraphChange::Kind(id) => {
            let mut kind = block(live, id)?.1.kind.clone();
            // Réglages d'une question, adresse d'un lien ou d'une vidéo, image, article : le texte et les suites d'aujourd'hui restent.
            match (&mut kind, &block(draft, id)?.1.kind) {
                (
                    BlockKind::Question { text, received, skipped, .. },
                    BlockKind::Question { text: own, received: next, skipped: skip, .. },
                ) => (*text, *received, *skipped) = (own.clone(), *next, *skip),
                (BlockKind::Link { text, next, .. }, BlockKind::Link { text: own, next: to, .. })
                | (BlockKind::Video { title: text, next, .. }, BlockKind::Video { title: own, next: to, .. }) => {
                    (*text, *next) = (own.clone(), *to);
                }
                (BlockKind::Image { text, next, .. }, BlockKind::Image { text: own, next: to, .. }) => {
                    (*text, *next) = (own.clone(), *to);
                }
                (BlockKind::List { thanks, .. }, BlockKind::List { thanks: own, .. }) => thanks.clone_from(own),
                (BlockKind::Article { next, .. }, BlockKind::Article { next: to, .. }) => *next = *to,
                _ => {}
            }
            Some(GraphOp::SetBlock { id, kind })
        }
        GraphChange::Text { block: id, at, locale } => {
            let mut kind = block(draft, id)?.1.kind.clone();
            put_text(&mut kind, &block(live, id)?.1.kind, at, locale)?;
            Some(GraphOp::SetBlock { id, kind })
        }
    }
}

pub(super) fn flow(graph: &Graph, id: FlowId) -> Option<&Flow> {
    graph.flows().iter().find(|f| f.id == id)
}

/// Place à donner au parcours dans `draft`, lui-même mis à part, pour qu'il retrouve son rang de `live` parmi les
/// parcours présents des deux côtés : c'est ce rang que `compare` regarde.
pub(super) fn place(live: &Graph, draft: &Graph, id: FlowId) -> Option<usize> {
    let others: Vec<FlowId> = draft.flows().iter().map(|f| f.id).filter(|f| *f != id).collect();
    let rank = live.flows().iter().filter(|f| f.id == id || others.contains(&f.id)).position(|f| f.id == id)?;
    let mut shared = (0..others.len()).filter(|i| others.get(*i).is_some_and(|f| flow(live, *f).is_some()));
    Some(shared.nth(rank).unwrap_or(others.len()))
}

pub(super) fn block(graph: &Graph, id: BlockId) -> Option<(&Flow, &Block)> {
    graph.flows().iter().find_map(|f| f.blocks.iter().find(|b| b.id == id).map(|b| (f, b)))
}

/// Le bloc de la version en ligne à sa place, relié depuis les sorties encore libres qui y menaient.
pub(super) fn restore(live: &Graph, draft: &Graph, id: BlockId) -> Option<GraphOp> {
    let (from, old) = block(live, id)?;
    let into = flow(draft, from.id)?;
    let at = from.blocks.iter().position(|b| b.id == id)?.min(into.blocks.len());
    let mut relink = Vec::new();
    for b in &from.blocks {
        let Some(now) = into.blocks.iter().find(|x| x.id == b.id) else { continue };
        let free = now.kind.exits();
        for (exit, target) in b.kind.exits().into_iter().enumerate() {
            if target == Some(id) && free.get(exit) == Some(&None) {
                relink.push((b.id, exit));
            }
        }
    }
    Some(GraphOp::RestoreBlock { flow: from.id, at, block: old.clone(), relink, instead: None })
}

/// Le texte `at` de `live`, remis dans `kind`.
pub(super) fn put_text(kind: &mut BlockKind, live: &BlockKind, at: TextOf, locale: Locale) -> Option<()> {
    match (kind, live, at) {
        (BlockKind::Message { text, .. }, BlockKind::Message { text: old, .. }, TextOf::Block)
        | (BlockKind::Buttons { text, .. }, BlockKind::Buttons { text: old, .. }, TextOf::Block)
        | (BlockKind::Question { text, .. }, BlockKind::Question { text: old, .. }, TextOf::Block)
        | (BlockKind::List { thanks: text, .. }, BlockKind::List { thanks: old, .. }, TextOf::Block) => {
            *text = put(text, old, locale)?;
        }
        (BlockKind::Link { text, .. }, BlockKind::Link { text: old, .. }, TextOf::Block)
        | (BlockKind::Video { title: text, .. }, BlockKind::Video { title: old, .. }, TextOf::Block) => {
            *text = put(text, old, locale)?;
        }
        (BlockKind::Image { text, .. }, BlockKind::Image { text: old, .. }, TextOf::Block) => {
            *text = put(text, old, locale)?;
        }
        (BlockKind::Buttons { buttons, .. }, BlockKind::Buttons { buttons: old, .. }, TextOf::Button(rank)) => {
            // Un bouton ajouté ou retiré depuis l'a déplacé ; retiré, il n'a plus de libellé.
            let now = *became(old, buttons).get(rank)?;
            let button = buttons.get_mut(now)?;
            button.label = put(&button.label, &old.get(rank)?.label, locale)?;
        }
        // Sorte sans texte, ou texte que ce bloc n'a pas.
        (
            BlockKind::Message { .. }
            | BlockKind::Buttons { .. }
            | BlockKind::Start { .. }
            | BlockKind::Answer(_)
            | BlockKind::Question { .. }
            | BlockKind::Team
            | BlockKind::Mark { .. }
            | BlockKind::Link { .. }
            | BlockKind::Video { .. }
            | BlockKind::Image { .. }
            | BlockKind::Article { .. }
            | BlockKind::List { .. }
            | BlockKind::GoTo { .. }
            | BlockKind::SubEnd { .. },
            _,
            _,
        ) => return None,
    }
    Some(())
}

/// Les textes de `now`, celui de `locale` repris de `old`, ou retiré s'il n'y était pas.
fn put<T: AsRef<str> + Clone>(now: &Texts<T>, old: &Texts<T>, locale: Locale) -> Option<Texts<T>> {
    let others = now.entries().iter().filter(|(l, _)| *l != locale);
    Texts::new(others.chain(old.entries().iter().filter(|(l, _)| *l == locale)).cloned().collect()).ok()
}
