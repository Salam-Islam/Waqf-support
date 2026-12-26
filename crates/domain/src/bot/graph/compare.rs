//! Comparaison de deux graphes du bot (P5-T1e7, BOT §6 et §16) : ce qui diffère, en codes et en identifiants, jamais
//! en texte (l'écran insère les libellés). Sert à la relecture (couche « Changements »), au retour arrière (écarts à
//! confirmer, P5-T3b4b2) et aux changements à risque (V1, codes de l'alerte X48). Ordre fixe : chaque parcours du
//! graphe d'arrivée dans l'ordre (ajout, ou rang, nom, sorte et déclencheur, ordre des blocs, puis ses blocs dans
//! l'ordre : ajout, ou sorte, liens, texte du bloc puis de chaque bouton par langue ; puis ses blocs
//! retirés), puis les parcours retirés. Les boutons se comparent rang par rang : retirer un bouton au milieu annonce
//! aussi le libellé des suivants. Déplacer un parcours annonce chaque parcours dont le rang change.
//! Deux graphes égaux ne donnent rien, et deux graphes différents donnent au moins un écart.

use super::{Block, BlockId, BlockKind, Flow, FlowId, Graph};
use crate::Locale;
use crate::bot::Texts;

/// Quel texte d'un bloc a changé.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextOf {
    /// Texte d'un Message, d'un bloc Boutons ou d'un Lien, titre d'une Vidéo, description d'une Image, intitulé d'une Question, remerciement d'une Liste.
    Block,
    /// Libellé du bouton de ce rang.
    Button(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphChange {
    FlowAdded(FlowId),
    FlowRemoved(FlowId),
    /// Rang changé parmi les parcours présents des deux côtés : la priorité, donc le parcours vu, peut changer.
    FlowMoved(FlowId),
    FlowName(FlowId),
    /// Sorte du parcours, déclencheur, ou sorties nommées du sous-parcours.
    FlowKind(FlowId),
    /// Ordre des blocs du parcours (sans effet pour le visiteur, compté pour que rien ne passe inaperçu).
    BlockOrder(FlowId),
    BlockAdded(BlockId),
    BlockRemoved(BlockId),
    /// Autre sorte de bloc, ou autre réponse, classement, adresse, image, article, liste, sous-parcours ou sortie de fin ; pour une question, autre nom, type
    /// ou mot de remplacement.
    Kind(BlockId),
    /// Suites des sorties, ou nombre de boutons.
    Links(BlockId),
    Text {
        block: BlockId,
        at: TextOf,
        locale: Locale,
    },
}

fn texts<T: AsRef<str> + PartialEq>(
    before: &Texts<T>,
    after: &Texts<T>,
    block: BlockId,
    at: TextOf,
) -> Vec<GraphChange> {
    let mut locales: Vec<Locale> = before.entries().iter().chain(after.entries()).map(|(l, _)| *l).collect();
    locales.sort();
    locales.dedup();
    locales
        .into_iter()
        .filter(|l| before.get(l) != after.get(l))
        .map(|locale| GraphChange::Text { block, at, locale })
        .collect()
}

/// Même sorte et mêmes données hors liens et textes. Chaque champ écarté est nommé : un champ de plus ne passe pas
/// inaperçu.
fn same_kind(before: &BlockKind, after: &BlockKind) -> bool {
    match before {
        BlockKind::Start { next: _ } => matches!(after, BlockKind::Start { .. }),
        BlockKind::Message { text: _, next: _ } => matches!(after, BlockKind::Message { .. }),
        BlockKind::Buttons { text: _, buttons: _ } => matches!(after, BlockKind::Buttons { .. }),
        BlockKind::Answer(a) => matches!(after, BlockKind::Answer(b) if a == b),
        BlockKind::Question { name, answer, fallback, text: _, received: _, skipped: _ } => {
            matches!(after, BlockKind::Question { name: n, answer: a, fallback: f, .. }
                if (name, answer, fallback) == (n, a, f))
        }
        BlockKind::Team => matches!(after, BlockKind::Team),
        BlockKind::Mark { set: a, next: _ } => matches!(after, BlockKind::Mark { set: b, .. } if a == b),
        BlockKind::Link { to: a, text: _, next: _ } => matches!(after, BlockKind::Link { to: b, .. } if a == b),
        BlockKind::Video { video: a, title: _, next: _ } => {
            matches!(after, BlockKind::Video { video: b, .. } if a == b)
        }
        BlockKind::Image { image: a, text: _, next: _ } => matches!(after, BlockKind::Image { image: b, .. } if a == b),
        BlockKind::Article { article: a, next: _ } => matches!(after, BlockKind::Article { article: b, .. } if a == b),
        BlockKind::List { list: a, thanks: _ } => matches!(after, BlockKind::List { list: b, .. } if a == b),
        BlockKind::GoTo { flow: a, exits: _ } => matches!(after, BlockKind::GoTo { flow: b, .. } if a == b),
        BlockKind::SubEnd { exit: a } => matches!(after, BlockKind::SubEnd { exit: b } if a == b),
    }
}

fn block(before: &Block, after: &Block, out: &mut Vec<GraphChange>) {
    let id = after.id;
    if !same_kind(&before.kind, &after.kind) {
        out.push(GraphChange::Kind(id));
    }
    if before.kind.exits() != after.kind.exits() {
        out.push(GraphChange::Links(id));
    }
    match (&before.kind, &after.kind) {
        (BlockKind::Link { text: a, .. }, BlockKind::Link { text: b, .. })
        | (BlockKind::Video { title: a, .. }, BlockKind::Video { title: b, .. }) => {
            out.extend(texts(a, b, id, TextOf::Block));
        }
        (BlockKind::Image { text: a, .. }, BlockKind::Image { text: b, .. }) => {
            out.extend(texts(a, b, id, TextOf::Block));
        }
        (BlockKind::Message { text: a, .. }, BlockKind::Message { text: b, .. })
        | (BlockKind::Question { text: a, .. }, BlockKind::Question { text: b, .. })
        | (BlockKind::List { thanks: a, .. }, BlockKind::List { thanks: b, .. }) => {
            out.extend(texts(a, b, id, TextOf::Block));
        }
        (BlockKind::Buttons { text: a, buttons: x }, BlockKind::Buttons { text: b, buttons: y }) => {
            out.extend(texts(a, b, id, TextOf::Block));
            for (i, (p, q)) in x.iter().zip(y).enumerate() {
                out.extend(texts(&p.label, &q.label, id, TextOf::Button(i)));
            }
        }
        // Sorte changée (déjà annoncée), ou sans texte.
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
            | BlockKind::List { .. }
            | BlockKind::Article { .. }
            | BlockKind::GoTo { .. }
            | BlockKind::SubEnd { .. },
            _,
        ) => {}
    }
}

/// Rangs, dans `list`, des éléments présents des deux côtés.
fn shared<T: PartialEq>(list: &[T], other: &[T]) -> Vec<usize> {
    (0..list.len()).filter(|i| list.get(*i).is_some_and(|x| other.contains(x))).collect()
}

fn flow(before: &Flow, after: &Flow, out: &mut Vec<GraphChange>) {
    let id = after.id;
    if before.name != after.name {
        out.push(GraphChange::FlowName(id));
    }
    if before.kind != after.kind {
        out.push(GraphChange::FlowKind(id));
    }
    let ids = |f: &Flow| f.blocks.iter().map(|b| b.id).collect::<Vec<BlockId>>();
    let (old, new) = (ids(before), ids(after));
    let common = |list: &[BlockId], other: &[BlockId]| -> Vec<BlockId> {
        shared(list, other).into_iter().filter_map(|i| list.get(i).copied()).collect()
    };
    if common(&old, &new) != common(&new, &old) {
        out.push(GraphChange::BlockOrder(id));
    }
    for b in &after.blocks {
        match before.blocks.iter().find(|x| x.id == b.id) {
            Some(a) => block(a, b, out),
            None => out.push(GraphChange::BlockAdded(b.id)),
        }
    }
    out.extend(old.iter().filter(|b| !new.contains(b)).map(|b| GraphChange::BlockRemoved(*b)));
}

/// Les écarts de `before` à `after`. Un bloc passé d'un parcours à l'autre compte comme retiré puis ajouté.
pub fn compare(before: &Graph, after: &Graph) -> Vec<GraphChange> {
    let ids = |g: &Graph| g.flows().iter().map(|f| f.id).collect::<Vec<FlowId>>();
    let (old, new) = (ids(before), ids(after));
    let order = |list: &[FlowId], other: &[FlowId]| -> Vec<FlowId> {
        shared(list, other).into_iter().filter_map(|i| list.get(i).copied()).collect()
    };
    let (old_order, new_order) = (order(&old, &new), order(&new, &old));
    let mut out = Vec::new();
    for f in after.flows() {
        let Some(a) = before.flows().iter().find(|x| x.id == f.id) else {
            out.push(GraphChange::FlowAdded(f.id));
            continue;
        };
        let rank = |list: &[FlowId]| list.iter().position(|x| *x == f.id);
        if rank(&old_order) != rank(&new_order) {
            out.push(GraphChange::FlowMoved(f.id));
        }
        flow(a, f, &mut out);
    }
    out.extend(old.iter().filter(|f| !new.contains(f)).map(|f| GraphChange::FlowRemoved(*f)));
    out
}
