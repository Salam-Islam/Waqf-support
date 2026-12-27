//! Un seul changement à partir de la version en ligne (P5-T6, BOT §6.2 et §6.3) : les textes d'un bloc, ou un sujet retiré.

use super::undo::{block, put_text};
use super::{BlockId, BlockKind, Graph, GraphChange};

/// La version en ligne avec les textes que `id` a dans `draft`, toutes langues (`changes` : `compare(live, draft)`) ; ses suites restent celles en ligne. `None` :
/// aucun texte changé, ou plus qu'un texte (sorte, réglages, boutons ajoutés, retirés ou reliés ailleurs : leurs rangs ne se
/// répondent plus).
#[must_use]
pub fn correct(live: &Graph, draft: &Graph, changes: &[GraphChange], id: BlockId) -> Option<Graph> {
    let (mut kind, new) = (block(live, id)?.1.kind.clone(), &block(draft, id)?.1.kind);
    let moved = !kind.buttons().is_empty() && changes.contains(&GraphChange::Links(id));
    if moved || changes.contains(&GraphChange::Kind(id)) {
        return None;
    }
    let mut touched = false;
    for change in changes {
        if let GraphChange::Text { block, at, locale } = *change
            && block == id
        {
            put_text(&mut kind, new, at, locale)?;
            touched = true;
        }
    }
    if touched { with(live, id, kind) } else { None }
}

/// `live` où le sujet `id` mène à l'équipe ; les blocs où plus rien ne mène partent avec. `None` : pas un sujet (Début, Équipe,
/// fin d'un sous-parcours), ou inconnu.
#[must_use]
pub fn withdraw(live: &Graph, id: BlockId) -> Option<Graph> {
    if is_subject(&block(live, id)?.1.kind) { with(live, id, BlockKind::Team) } else { None }
}

/// Ce bloc peut-il mener à l'équipe à la place ?
#[must_use]
pub fn is_subject(kind: &BlockKind) -> bool {
    !matches!(kind, BlockKind::Start { .. } | BlockKind::Team | BlockKind::SubEnd { .. })
}

/// `graph` avec cette sorte pour le bloc `id`, sans les blocs de son parcours où plus rien ne mène.
fn with(graph: &Graph, id: BlockId, kind: BlockKind) -> Option<Graph> {
    let mut flows = graph.flows().to_vec();
    let flow = flows.iter_mut().find(|f| f.blocks.iter().any(|b| b.id == id))?;
    flow.blocks.iter_mut().find(|b| b.id == id)?.kind = kind;
    let mut reached = vec![flow.blocks.first()?.id];
    let mut at = 0;
    while let Some(from) = reached.get(at).copied() {
        at += 1;
        for to in flow.blocks.iter().find(|b| b.id == from)?.kind.exits().into_iter().flatten() {
            if !reached.contains(&to) {
                reached.push(to);
            }
        }
    }
    flow.blocks.retain(|b| reached.contains(&b.id));
    Graph::new(flows).ok()
}
