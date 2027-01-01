//! P5-T1e3 : gestes logiques sur le graphe du bot (BOT §16 « Enregistrement et versions ») : chaque geste est décidé par
//! `domain`, rend le graphe suivant (relu par `Graph::new`, donc bien formé) et son inverse exact. Textes inventés.

use domain::bot::graph::{
    AnswerKind, AnswerName, Block, BlockId, BlockKind, Button, Channel, Flow, FlowId, FlowKind, Graph, GraphDraft,
    GraphError, GraphOp, GraphOpError, Skip, Trigger,
};
use domain::bot::{Label, Message, Texts};
use domain::{Locale, ResponseId, limits};
use proptest::prelude::*;

/// Question d'un texte court, sans intitulé ni mot de remplacement.
#[cfg(test)]
fn question(name: &str, received: Option<BlockId>, skipped: Option<BlockId>) -> BlockKind {
    BlockKind::Question {
        name: AnswerName::parse(name).unwrap(),
        answer: AnswerKind::ShortText,
        text: Texts::new(vec![]).unwrap(),
        fallback: Texts::new(vec![]).unwrap(),
        received,
        skipped: Skip::To(skipped),
    }
}

#[cfg(test)]
fn fr() -> Locale {
    Locale::parse("fr").unwrap()
}

#[cfg(test)]
fn b(n: u32) -> BlockId {
    BlockId::new(n).unwrap()
}

#[cfg(test)]
fn f(n: u32) -> FlowId {
    FlowId::new(n).unwrap()
}

#[cfg(test)]
fn name(t: &str) -> Label {
    Label::parse(t).unwrap()
}

#[cfg(test)]
fn message(next: Option<u32>) -> BlockKind {
    BlockKind::Message {
        text: Texts::new(vec![(fr(), Message::parse("Bonjour.").unwrap())]).unwrap(),
        next: next.map(b),
    }
}

#[cfg(test)]
fn buttons(targets: &[Option<u32>]) -> BlockKind {
    let label = Texts::new(vec![(fr(), name("Choix"))]).unwrap();
    let buttons = targets.iter().map(|t| Button { label: label.clone(), next: t.map(b) }).collect();
    BlockKind::Buttons {
        text: Texts::new(vec![(fr(), Message::parse("Que voulez-vous ?").unwrap())]).unwrap(),
        buttons,
    }
}

#[cfg(test)]
fn block(n: u32, kind: BlockKind) -> Block {
    Block { id: b(n), kind }
}

#[cfg(test)]
fn site() -> FlowKind {
    FlowKind::Main(Trigger { channels: vec![Channel::Site], paths: vec![], locales: vec![] })
}

/// Parcours 1 (site) : Début 1 → Boutons 2 → (Réponse 3 | Équipe 4). Parcours 2 (défaut) : Début 5 → Équipe 6.
/// Sous-parcours 3 : Début 7 → Fin 8.
#[cfg(test)]
fn sample() -> GraphDraft {
    let answer = ResponseId::parse("0193b5f0-0000-7000-8000-000000000001").unwrap();
    let graph = Graph::new(vec![
        Flow {
            id: f(1),
            name: name("Site"),
            kind: site(),
            blocks: vec![
                block(1, BlockKind::Start { next: Some(b(2)) }),
                block(2, buttons(&[Some(3), Some(4)])),
                block(3, BlockKind::Answer(answer)),
                block(4, BlockKind::Team),
            ],
        },
        Flow {
            id: f(2),
            name: name("Tout le reste"),
            kind: FlowKind::Default,
            blocks: vec![block(5, BlockKind::Start { next: Some(b(6)) }), block(6, BlockKind::Team)],
        },
        Flow {
            id: f(3),
            name: name("Identifiant"),
            kind: FlowKind::Sub { exits: vec![name("Fini")] },
            blocks: vec![block(7, BlockKind::Start { next: Some(b(8)) }), block(8, BlockKind::SubEnd { exit: 0 })],
        },
    ])
    .unwrap();
    GraphDraft::new(graph, 4, 9, 4).unwrap()
}

#[cfg(test)]
fn copy_of(ids: &[u32], at: Option<(BlockId, usize)>) -> GraphOp {
    GraphOp::CopyBlocks { ids: ids.iter().copied().map(b).collect(), at }
}

#[cfg(test)]
fn into_sub(ids: &[u32], exits: &[&str]) -> GraphOp {
    let exits = exits.iter().map(|exit| name(exit)).collect();
    GraphOp::IntoSub { ids: ids.iter().copied().map(b).collect(), name: name("Compte"), exits }
}

/// Décide `op`, vérifie que l'inverse rend le graphe de départ (identifiants jamais rendus), et rend l'état suivant.
#[cfg(test)]
fn round_trip(draft: &GraphDraft, op: GraphOp) -> GraphDraft {
    let (next, inverse) = draft.decide(op).unwrap();
    assert_eq!(next.revision(), draft.revision() + 1);
    let (back, again) = next.decide(inverse).unwrap();
    assert_eq!(back.graph(), draft.graph());
    assert_eq!((back.next_block(), back.next_flow()), (next.next_block(), next.next_flow()));
    let (forward, _) = back.decide(again).unwrap();
    assert_eq!(forward.graph(), next.graph());
    next
}

#[test]
fn ac_p5_t1_graph_ops_new_block_gets_fresh_id() {
    let draft = sample();
    let next = round_trip(&draft, GraphOp::NewBlock { flow: f(1), kind: message(Some(4)) });
    assert_eq!(next.next_block(), 10);
    let added = next.graph().flows().first().and_then(|fl| fl.blocks.last()).unwrap();
    assert_eq!(added, &block(9, message(Some(4))));
    // Une nouvelle sortie se relie ensuite par un geste « Relier ».
    let linked = round_trip(&next, GraphOp::Link { from: b(2), exit: 1, to: Some(b(9)) });
    assert_eq!(
        linked.graph().flows().first().and_then(|fl| fl.blocks.get(1)),
        Some(&block(2, buttons(&[Some(3), Some(9)])))
    );
    // Le geste ne change pas le graphe reçu ; l'inverse ne rend pas l'identifiant.
    let (back, _) = next.decide(GraphOp::RemoveBlock { id: b(9) }).unwrap();
    assert_eq!(back.next_block(), 10);
    let (again, _) = back.decide(GraphOp::NewBlock { flow: f(1), kind: BlockKind::Team }).unwrap();
    assert_eq!(again.graph().flows().first().and_then(|fl| fl.blocks.last()).map(|bl| bl.id), Some(b(10)));
}

#[test]
fn ac_p5_t1_graph_ops_remove_unlinks_and_restores() {
    let draft = sample();
    let (next, inverse) = draft.decide(GraphOp::RemoveBlock { id: b(3) }).unwrap();
    let blocks = &next.graph().flows().first().unwrap().blocks;
    assert_eq!(
        blocks,
        &vec![
            block(1, BlockKind::Start { next: Some(b(2)) }),
            block(2, buttons(&[None, Some(4)])),
            block(4, BlockKind::Team)
        ]
    );
    assert!(
        matches!(&inverse, GraphOp::RestoreBlock { flow, at: 2, relink, .. } if *flow == f(1) && relink == &vec![(b(2), 0)])
    );
    round_trip(&draft, GraphOp::RemoveBlock { id: b(3) });
    round_trip(&draft, GraphOp::RemoveBlock { id: b(2) });
    round_trip(&draft, GraphOp::SetBlock { id: b(2), kind: buttons(&[Some(4), Some(3), None]) });
    round_trip(&draft, GraphOp::Link { from: b(1), exit: 0, to: None });
    // « Aller à » : une suite par sortie du sous-parcours.
    let (more, _) = draft.decide(GraphOp::NewBlock { flow: f(2), kind: BlockKind::Team }).unwrap();
    let goto = BlockKind::GoTo { flow: f(3), exits: vec![None] };
    let calling = round_trip(&more, GraphOp::SetBlock { id: b(6), kind: goto });
    round_trip(&calling, GraphOp::Link { from: b(6), exit: 0, to: Some(b(9)) });
    assert_eq!(calling.decide(GraphOp::Link { from: b(6), exit: 1, to: None }), Err(GraphOpError::Exit));
    // Demande d'identifiant : deux sorties, « reçu » (0) et « passer » (1).
    let ask = question("Numéro", Some(b(4)), None);
    let asking = round_trip(&draft, GraphOp::SetBlock { id: b(2), kind: ask });
    round_trip(&asking, GraphOp::Link { from: b(2), exit: 1, to: Some(b(3)) });
    round_trip(&asking, GraphOp::Link { from: b(2), exit: 0, to: Some(b(3)) });
    assert_eq!(asking.decide(GraphOp::Link { from: b(2), exit: 2, to: None }), Err(GraphOpError::Exit));
}

#[cfg(test)]
fn site_blocks(draft: &GraphDraft) -> Vec<Block> {
    draft.graph().flows().first().unwrap().blocks.clone()
}

/// « + » sur une sortie : le nouveau bloc la prend, et sa première sortie mène là où elle menait.
#[test]
fn ac_p5_t15_insert_keeps_the_path() {
    let draft = sample();
    let next = round_trip(&draft, GraphOp::InsertBlock { from: b(2), exit: 1, kind: message(None) });
    let blocks = site_blocks(&next);
    assert_eq!(blocks.get(1), Some(&block(2, buttons(&[Some(3), Some(9)]))));
    assert_eq!(blocks.last(), Some(&block(9, message(Some(4)))));
    // Plusieurs sorties : la première seulement ; l'équipe relie les autres.
    let menu = round_trip(&draft, GraphOp::InsertBlock { from: b(1), exit: 0, kind: buttons(&[None, None]) });
    assert_eq!(site_blocks(&menu).last(), Some(&block(9, buttons(&[Some(2), None]))));
    // Un bloc qui finit la marche prend la sortie ; la suite reste, à relier (constat « prêt »).
    let ended = round_trip(&draft, GraphOp::InsertBlock { from: b(2), exit: 0, kind: BlockKind::Team });
    assert_eq!(site_blocks(&ended).get(1), Some(&block(2, buttons(&[Some(9), Some(4)]))));
    assert_eq!(site_blocks(&ended).get(2).map(|bl| bl.id), Some(b(3)));
    // Le bloc va dans le parcours de la sortie, pas dans le premier.
    let second = round_trip(&draft, GraphOp::InsertBlock { from: b(5), exit: 0, kind: message(None) });
    let blocks = &second.graph().flows().get(1).unwrap().blocks;
    assert_eq!(blocks.first(), Some(&block(5, BlockKind::Start { next: Some(b(9)) })));
    assert_eq!(blocks.last(), Some(&block(9, message(Some(6)))));
    // Sur une sortie libre : ajouter et relier en un geste.
    let (free, _) = draft.decide(GraphOp::Link { from: b(2), exit: 0, to: None }).unwrap();
    let filled = round_trip(&free, GraphOp::InsertBlock { from: b(2), exit: 0, kind: message(None) });
    assert_eq!(site_blocks(&filled).last(), Some(&block(9, message(None))));
}

/// Retirer en raccordant : chaque entrée du bloc mène à la suite, et l'annulation remet exactement le chemin d'avant.
#[test]
fn ac_p5_t15_bypass_then_undo_exact() {
    let draft = sample();
    let (draft, _) = draft.decide(GraphOp::InsertBlock { from: b(2), exit: 0, kind: message(None) }).unwrap();
    // Trois boutons : deux vers le message 9, un déjà vers sa suite (3), qui ne doit pas changer à l'annulation.
    let (draft, _) = draft.decide(GraphOp::SetBlock { id: b(2), kind: buttons(&[Some(9), Some(3), Some(9)]) }).unwrap();
    let gone = round_trip(&draft, GraphOp::BypassBlock { id: b(9), to: Some(b(3)) });
    assert_eq!(site_blocks(&gone).get(1), Some(&block(2, buttons(&[Some(3), Some(3), Some(3)]))));
    assert!(!site_blocks(&gone).iter().any(|bl| bl.id == b(9)));
    let (_, inverse) = draft.decide(GraphOp::BypassBlock { id: b(9), to: Some(b(3)) }).unwrap();
    let relink = vec![(b(2), 0), (b(2), 2)];
    let restore = |relink, instead| GraphOp::RestoreBlock {
        flow: f(1),
        at: 4,
        block: block(9, message(Some(3))),
        relink,
        instead,
    };
    assert_eq!(inverse, restore(relink.clone(), Some(b(3))));
    // Sans suite, c'est un retrait simple.
    let bare = round_trip(&draft, GraphOp::BypassBlock { id: b(9), to: None });
    assert_eq!(site_blocks(&bare).get(1), Some(&block(2, buttons(&[None, Some(3), None]))));
    // Une collègue a changé un de ces liens depuis : l'annulation est refusée, son lien n'est pas écrasé.
    let (moved, _) = gone.decide(GraphOp::Link { from: b(2), exit: 2, to: Some(b(4)) }).unwrap();
    assert_eq!(moved.decide(restore(relink.clone(), Some(b(3)))), Err(GraphOpError::Exit));
    assert_eq!(gone.decide(restore(relink, None)), Err(GraphOpError::Exit));
}

#[test]
fn ac_p5_t15_insert_and_bypass_refused_without_effect() {
    let draft = sample();
    let refused = |op: GraphOp| draft.decide(op).unwrap_err();
    let insert = |from: u32, exit: usize, kind: BlockKind| GraphOp::InsertBlock { from: b(from), exit, kind };
    assert_eq!(refused(insert(99, 0, message(None))), GraphOpError::Unknown);
    assert_eq!(refused(insert(2, 2, message(None))), GraphOpError::Exit);
    assert_eq!(refused(insert(4, 0, message(None))), GraphOpError::Exit);
    // Le bloc arrive sans lien : `domain` pose le seul qui compte.
    assert_eq!(refused(insert(2, 0, message(Some(4)))), GraphOpError::Exit);
    assert_eq!(refused(insert(2, 0, buttons(&[None, Some(4)]))), GraphOpError::Exit);
    assert_eq!(refused(insert(2, 0, BlockKind::Start { next: None })), GraphOpError::Graph(GraphError::Start(f(1))));
    let bypass = |id: u32, to: Option<u32>| GraphOp::BypassBlock { id: b(id), to: to.map(b) };
    assert_eq!(refused(bypass(99, None)), GraphOpError::Unknown);
    assert_eq!(refused(bypass(1, Some(2))), GraphOpError::Graph(GraphError::Start(f(1))));
    // Vers lui-même, un autre parcours, ou un bloc d'où l'on vient.
    assert_eq!(refused(bypass(3, Some(3))), GraphOpError::Unknown);
    assert_eq!(refused(bypass(3, Some(6))), GraphOpError::Unknown);
    assert_eq!(refused(bypass(3, Some(2))), GraphOpError::Graph(GraphError::Cycle(f(1))));
    // La suite est vérifiée même si rien ne mène au bloc.
    let (alone, _) = draft.decide(GraphOp::NewBlock { flow: f(1), kind: BlockKind::Team }).unwrap();
    assert_eq!(alone.decide(bypass(9, Some(99))), Err(GraphOpError::Unknown));
    // Identifiants épuisés : rien n'est inséré.
    let last = GraphDraft::new(sample().graph().clone(), 0, u32::MAX, 4).unwrap();
    assert_eq!(last.decide(insert(2, 0, message(None))), Err(GraphOpError::Exhausted));
    assert_eq!(draft, sample());
}

#[test]
fn ac_p5_t1_graph_ops_flows() {
    let draft = sample();
    // Un nouveau parcours à déclencheur se place avant le parcours par défaut, avec son Début.
    let next = round_trip(
        &draft,
        GraphOp::NewFlow {
            name: name("Application"),
            kind: FlowKind::Main(Trigger { channels: vec![Channel::App], paths: vec![], locales: vec![] }),
        },
    );
    let ids: Vec<FlowId> = next.graph().flows().iter().map(|fl| fl.id).collect();
    assert_eq!(ids, [f(1), f(4), f(2), f(3)]);
    assert_eq!(
        next.graph().flows().get(1).map(|fl| fl.blocks.clone()),
        Some(vec![block(9, BlockKind::Start { next: None })])
    );
    assert_eq!((next.next_flow(), next.next_block()), (5, 10));
    let sub =
        round_trip(&draft, GraphOp::NewFlow { name: name("Sous"), kind: FlowKind::Sub { exits: vec![name("Fin")] } });
    assert_eq!(sub.graph().flows().last().map(|fl| fl.id), Some(f(4)));
    round_trip(&next, GraphOp::MoveFlow { id: f(4), to: 0 });
    round_trip(&draft, GraphOp::MoveFlow { id: f(3), to: 0 });
    round_trip(&draft, GraphOp::RemoveFlow { id: f(1) });
    round_trip(&draft, GraphOp::RemoveFlow { id: f(3) });
    round_trip(&draft, GraphOp::SetFlow { id: f(1), name: name("Site web"), kind: site() });
}

#[test]
fn ac_p5_t1_graph_ops_refused_without_effect() {
    let draft = sample();
    let refused = |op: GraphOp| draft.decide(op).unwrap_err();
    // Bien formé toujours : boucle, autre parcours, Début retiré, défaut déplacé.
    assert_eq!(
        refused(GraphOp::Link { from: b(2), exit: 0, to: Some(b(2)) }),
        GraphOpError::Graph(GraphError::Cycle(f(1)))
    );
    assert_eq!(
        refused(GraphOp::Link { from: b(2), exit: 0, to: Some(b(6)) }),
        GraphOpError::Graph(GraphError::CrossFlow(b(2)))
    );
    assert_eq!(refused(GraphOp::RemoveBlock { id: b(1) }), GraphOpError::Graph(GraphError::Start(f(1))));
    assert_eq!(refused(GraphOp::MoveFlow { id: f(2), to: 0 }), GraphOpError::Graph(GraphError::DefaultMisplaced(f(1))));
    assert_eq!(
        refused(GraphOp::NewBlock { flow: f(1), kind: BlockKind::Start { next: None } }),
        GraphOpError::Graph(GraphError::Start(f(1)))
    );
    // Cible inconnue, sortie absente, place hors liste.
    assert_eq!(refused(GraphOp::RemoveBlock { id: b(99) }), GraphOpError::Unknown);
    assert_eq!(refused(GraphOp::NewBlock { flow: f(9), kind: BlockKind::Team }), GraphOpError::Unknown);
    assert_eq!(refused(GraphOp::RemoveFlow { id: f(9) }), GraphOpError::Unknown);
    assert_eq!(refused(GraphOp::Link { from: b(2), exit: 2, to: None }), GraphOpError::Exit);
    assert_eq!(refused(GraphOp::Link { from: b(4), exit: 0, to: None }), GraphOpError::Exit);
    assert_eq!(refused(GraphOp::MoveFlow { id: f(1), to: 3 }), GraphOpError::Position);
    let restore = |id: u32, at: usize, relink: Vec<(BlockId, usize)>| GraphOp::RestoreBlock {
        flow: f(2),
        at,
        block: block(id, BlockKind::Team),
        relink,
        instead: None,
    };
    assert_eq!(refused(restore(6, 1, vec![])), GraphOpError::Graph(GraphError::DuplicateBlock(b(6))));
    assert_eq!(refused(restore(3, 3, vec![])), GraphOpError::Position);
    assert_eq!(refused(restore(4, 1, vec![(b(5), 1)])), GraphOpError::Exit);
    // Une restauration ne relie qu'une sortie libre (l'inverse resterait sinon inexact).
    let (gone, _) = draft.decide(GraphOp::RemoveBlock { id: b(3) }).unwrap();
    let forged = GraphOp::RestoreBlock {
        flow: f(1),
        at: 2,
        block: block(3, BlockKind::Team),
        relink: vec![(b(2), 1)],
        instead: None,
    };
    assert_eq!(gone.decide(forged), Err(GraphOpError::Exit));
    // Liste de liens bornée (un bloc de plus par parcours que la limite, chacun à 9 sorties).
    let cap = limits::BOT_FLOW_BLOCKS_MAX * limits::BOT_BUTTONS_MAX;
    assert_eq!(refused(restore(3, 1, vec![(b(5), 0); cap])), GraphOpError::Exit);
    assert_eq!(refused(restore(3, 1, vec![(b(5), 0); cap + 1])), GraphOpError::Position);
    assert_eq!(refused(GraphOp::Link { from: b(1), exit: 1, to: None }), GraphOpError::Exit);
    // Le nombre de sorties d'un sous-parcours, appelé ou non, ne change que par son geste ; deuxième parcours par défaut.
    let (calling, _) =
        draft.decide(GraphOp::SetBlock { id: b(6), kind: BlockKind::GoTo { flow: f(3), exits: vec![None] } }).unwrap();
    let two = FlowKind::Sub { exits: vec![name("Fini"), name("Passé")] };
    let resized = GraphOp::SetFlow { id: f(3), name: name("Identifiant"), kind: two };
    assert_eq!(calling.decide(resized.clone()), Err(GraphOpError::ExitCount));
    assert_eq!(refused(resized), GraphOpError::ExitCount);
    assert_eq!(
        refused(GraphOp::NewFlow { name: name("Autre"), kind: FlowKind::Default }),
        GraphOpError::Graph(GraphError::DefaultMisplaced(f(4)))
    );
    // Une restauration ne crée jamais d'identifiant : seuls ceux déjà attribués reviennent.
    assert_eq!(refused(restore(9, 1, vec![])), GraphOpError::Fresh);
    let stray = Flow { id: f(4), name: name("X"), kind: FlowKind::Sub { exits: vec![name("Fin")] }, blocks: vec![] };
    assert_eq!(refused(GraphOp::RestoreFlow { at: 3, flow: stray.clone() }), GraphOpError::Fresh);
    let taken = Flow { id: f(3), blocks: vec![block(9, BlockKind::Start { next: None })], ..stray };
    assert_eq!(refused(GraphOp::RestoreFlow { at: 3, flow: taken }), GraphOpError::Fresh);
    assert_eq!(draft, sample());
    // Les compteurs reçus couvrent tout le graphe ; la révision ne déborde pas.
    let graph = sample().graph().clone();
    assert_eq!(GraphDraft::new(graph.clone(), 0, 8, 4), Err(GraphOpError::Fresh));
    assert_eq!(GraphDraft::new(graph.clone(), 0, 9, 3), Err(GraphOpError::Fresh));
    let full = GraphDraft::new(graph.clone(), u64::MAX, 9, 4).unwrap();
    assert_eq!(full.decide(GraphOp::Link { from: b(1), exit: 0, to: None }), Err(GraphOpError::Exhausted));
    let last = GraphDraft::new(graph, 0, u32::MAX, 4).unwrap();
    assert_eq!(last.decide(GraphOp::NewBlock { flow: f(1), kind: BlockKind::Team }), Err(GraphOpError::Exhausted));
    // Un « Aller à » vers un sous-parcours absent réserve son identifiant : le compteur doit le dépasser.
    let calling = Graph::new(vec![Flow {
        id: f(1),
        name: name("Tout le reste"),
        kind: FlowKind::Default,
        blocks: vec![
            block(1, BlockKind::Start { next: Some(b(2)) }),
            block(2, BlockKind::GoTo { flow: f(7), exits: vec![Some(b(3))] }),
            block(3, BlockKind::Team),
        ],
    }])
    .unwrap();
    assert_eq!(GraphDraft::new(calling.clone(), 0, 4, 7), Err(GraphOpError::Fresh));
    assert!(GraphDraft::new(calling, 0, 4, 8).is_ok());
}

#[test]
fn ac_p5_t1_graph_ops_codes_without_text() {
    let ops = [
        (GraphOp::NewBlock { flow: f(1), kind: BlockKind::Team }, "new_block", Some(1)),
        (GraphOp::InsertBlock { from: b(1), exit: 0, kind: BlockKind::Team }, "insert_block", Some(1)),
        (copy_of(&[3], None), "copy_blocks", Some(3)),
        (copy_of(&[3], Some((b(1), 0))), "copy_blocks", Some(1)),
        (GraphOp::RemoveBlocks { ids: [b(4), b(3)].into() }, "remove_blocks", Some(3)),
        (into_sub(&[4, 3], &["Suite"]), "into_sub", Some(3)),
        (GraphOp::Several(vec![GraphOp::RemoveBlock { id: b(3) }]), "several", Some(3)),
        (GraphOp::RemoveBlock { id: b(3) }, "remove_block", Some(3)),
        (GraphOp::BypassBlock { id: b(3), to: Some(b(4)) }, "bypass_block", Some(3)),
        (
            GraphOp::RestoreBlock {
                flow: f(1),
                at: 0,
                block: block(3, BlockKind::Team),
                relink: vec![],
                instead: None,
            },
            "restore_block",
            Some(3),
        ),
        (GraphOp::SetBlock { id: b(3), kind: BlockKind::Team }, "set_block", Some(3)),
        (GraphOp::Link { from: b(1), exit: 0, to: None }, "link", Some(1)),
        (GraphOp::NewFlow { name: name("X"), kind: FlowKind::Default }, "new_flow", None),
        (GraphOp::CopyFlow { from: f(1), name: name("X"), kind: FlowKind::Default }, "copy_flow", Some(1)),
        (GraphOp::RemoveFlow { id: f(1) }, "remove_flow", Some(1)),
        (
            GraphOp::RestoreFlow { at: 0, flow: sample().graph().flows().first().unwrap().clone() },
            "restore_flow",
            Some(1),
        ),
        (GraphOp::SetFlow { id: f(1), name: name("X"), kind: FlowKind::Default }, "set_flow", Some(1)),
        (GraphOp::MoveFlow { id: f(1), to: 0 }, "move_flow", Some(1)),
        (GraphOp::NewExit { flow: f(3), name: name("X") }, "new_exit", Some(3)),
        (GraphOp::RemoveExit { flow: f(3), exit: 0 }, "remove_exit", Some(3)),
        (GraphOp::RestoreExit { flow: f(3), at: 0, name: name("X"), relink: vec![] }, "restore_exit", Some(3)),
    ];
    for (op, code, target) in ops {
        assert_eq!((op.code(), op.target()), (code, target));
        assert_eq!(op.is_restore(), code.starts_with("restore_") || code == "several", "{code}");
    }
}

#[cfg(test)]
fn any_op() -> impl Strategy<Value = GraphOp> {
    let id = || 1u32..12;
    prop_oneof![
        (1u32..5, 0usize..4, proptest::option::of(id()), 3u32..8).prop_map(|(fl, k, t, sub)| GraphOp::NewBlock {
            flow: f(fl),
            kind: match k {
                0 => message(t),
                1 => BlockKind::Team,
                2 => buttons(&[t, None]),
                _ => BlockKind::GoTo { flow: f(sub), exits: vec![t.map(b)] },
            },
        }),
        id().prop_map(|n| GraphOp::RemoveBlock { id: b(n) }),
        (id(), 0usize..3, 0usize..5).prop_map(|(n, exit, k)| GraphOp::InsertBlock {
            from: b(n),
            exit,
            kind: match k {
                0 | 1 => message(None),
                2 => buttons(&[None, None]),
                3 => BlockKind::GoTo { flow: f(3), exits: vec![None] },
                _ => BlockKind::Team,
            },
        }),
        (proptest::collection::btree_set(id().prop_map(b), 0..4), proptest::option::of((id().prop_map(b), 0usize..3)))
            .prop_map(|(ids, at)| GraphOp::CopyBlocks { ids, at }),
        proptest::collection::btree_set(id().prop_map(b), 0..4).prop_map(|ids| GraphOp::RemoveBlocks { ids }),
        (proptest::collection::btree_set(id().prop_map(b), 0..4), 1usize..3).prop_map(|(ids, n)| GraphOp::IntoSub {
            ids,
            name: name("Compte"),
            exits: vec![name("Suite"); n],
        }),
        (id(), proptest::option::of(id())).prop_map(|(n, t)| GraphOp::BypassBlock { id: b(n), to: t.map(b) }),
        (id(), proptest::option::of(id())).prop_map(|(n, t)| GraphOp::SetBlock { id: b(n), kind: message(t) }),
        (id(), 0usize..3, proptest::option::of(id())).prop_map(|(n, e, t)| GraphOp::Link {
            from: b(n),
            exit: e,
            to: t.map(b)
        }),
        (0usize..3).prop_map(|k| GraphOp::NewFlow {
            name: name("Nouveau"),
            kind: [site(), FlowKind::Default, FlowKind::Sub { exits: vec![name("Fin")] }].get(k).unwrap().clone(),
        }),
        (1u32..6, any::<bool>()).prop_map(|(n, sub)| GraphOp::CopyFlow {
            from: f(n),
            name: name("Copie"),
            kind: if sub { FlowKind::Sub { exits: vec![name("Fin")] } } else { site() },
        }),
        (1u32..6).prop_map(|n| GraphOp::RemoveFlow { id: f(n) }),
        (1u32..6, 0usize..5).prop_map(|(n, to)| GraphOp::MoveFlow { id: f(n), to }),
        (1u32..6).prop_map(|n| GraphOp::SetFlow { id: f(n), name: name("Renommé"), kind: site() }),
        (3u32..6).prop_map(|n| GraphOp::NewExit { flow: f(n), name: name("Abandon") }),
        (3u32..6, 0usize..3).prop_map(|(n, exit)| GraphOp::RemoveExit { flow: f(n), exit }),
        (id(), 0usize..3).prop_map(|(n, exit)| GraphOp::SetBlock { id: b(n), kind: BlockKind::SubEnd { exit } }),
    ]
}

/// Le sous-parcours 3 à trois sorties (« Fini », « Abandon », « Plus tard ») finit par la première et la dernière ; les
/// parcours 1 (bloc 4) et 2 (bloc 6) l'appellent.
#[cfg(test)]
fn called_twice() -> GraphDraft {
    let mut draft = sample();
    let goto = || BlockKind::GoTo { flow: f(3), exits: vec![None] };
    for op in [
        GraphOp::NewBlock { flow: f(2), kind: BlockKind::Team },
        GraphOp::SetBlock { id: b(4), kind: goto() },
        GraphOp::SetBlock { id: b(6), kind: goto() },
        GraphOp::NewExit { flow: f(3), name: name("Abandon") },
        GraphOp::NewExit { flow: f(3), name: name("Plus tard") },
        GraphOp::SetBlock { id: b(8), kind: buttons(&[Some(10), Some(11)]) },
        GraphOp::Link { from: b(4), exit: 0, to: Some(b(3)) },
        GraphOp::Link { from: b(6), exit: 1, to: Some(b(9)) },
        GraphOp::Link { from: b(6), exit: 2, to: Some(b(9)) },
    ] {
        if matches!(op, GraphOp::SetBlock { id, .. } if id == b(8)) {
            for exit in [0, 2] {
                draft = round_trip(&draft, GraphOp::NewBlock { flow: f(3), kind: BlockKind::SubEnd { exit } });
            }
        }
        draft = round_trip(&draft, op);
    }
    draft
}

/// Sorties du sous-parcours 3, fins 10 et 11, et suites des appels 4 et 6.
#[cfg(test)]
fn exits_of(draft: &GraphDraft) -> (Vec<String>, Vec<usize>, Vec<Vec<Option<BlockId>>>) {
    let (mut names, mut ends, mut calls) = (Vec::new(), Vec::new(), Vec::new());
    for flow in draft.graph().flows() {
        if let FlowKind::Sub { exits } = &flow.kind {
            names.extend(exits.iter().map(|e| e.as_str().to_owned()));
        }
        for block in &flow.blocks {
            match &block.kind {
                BlockKind::SubEnd { exit } => ends.push(*exit),
                BlockKind::GoTo { exits, .. } => calls.push(exits.clone()),
                _ => {}
            }
        }
    }
    (names, ends, calls)
}

#[test]
fn ac_p5_t1_graph_ops_called_sub_flow_gains_and_loses_exits() {
    let draft = called_twice();
    let all = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
    assert_eq!(
        exits_of(&draft),
        (
            all(&["Fini", "Abandon", "Plus tard"]),
            vec![0, 2],
            vec![vec![Some(b(3)), None, None], vec![None, Some(b(9)), Some(b(9))]]
        )
    );
    // Retirer la sortie du milieu : chaque fin et chaque suite gardent leur sens, dans tous les parcours appelants.
    let fewer = round_trip(&draft, GraphOp::RemoveExit { flow: f(3), exit: 1 });
    assert_eq!(
        exits_of(&fewer),
        (all(&["Fini", "Plus tard"]), vec![0, 1], vec![vec![Some(b(3)), None], vec![None, Some(b(9))]])
    );
    let (_, inverse) = draft.decide(GraphOp::RemoveExit { flow: f(3), exit: 1 }).unwrap();
    assert_eq!(inverse, GraphOp::RestoreExit { flow: f(3), at: 1, name: name("Abandon"), relink: vec![(b(6), b(9))] });
    // Un appel à un autre sous-parcours n'est pas touché.
    let (other, _) = draft
        .decide(GraphOp::NewFlow { name: name("Autre"), kind: FlowKind::Sub { exits: vec![name("Fin")] } })
        .unwrap();
    let goto = BlockKind::GoTo { flow: f(4), exits: vec![Some(b(9))] };
    let other = round_trip(&other, GraphOp::NewBlock { flow: f(2), kind: goto });
    for op in [GraphOp::NewExit { flow: f(3), name: name("X") }, GraphOp::RemoveExit { flow: f(3), exit: 1 }] {
        assert_eq!(exits_of(&round_trip(&other, op)).2.last(), Some(&vec![Some(b(9))]));
    }
    // Une sortie encore rendue par une fin n'est jamais retirée : la fin changerait de sens ou disparaîtrait.
    for exit in [0, 2] {
        assert_eq!(draft.decide(GraphOp::RemoveExit { flow: f(3), exit }), Err(GraphOpError::ExitUsed));
    }
}

#[test]
fn ac_p5_t1_graph_ops_exit_gestures_refused_without_effect() {
    let draft = called_twice();
    let refused = |op: GraphOp| draft.decide(op).unwrap_err();
    assert_eq!(refused(GraphOp::RemoveExit { flow: f(3), exit: 3 }), GraphOpError::Exit);
    for flow in [1, 2] {
        assert_eq!(refused(GraphOp::RemoveExit { flow: f(flow), exit: 0 }), GraphOpError::Exit);
        assert_eq!(refused(GraphOp::NewExit { flow: f(flow), name: name("X") }), GraphOpError::Exit);
    }
    assert_eq!(refused(GraphOp::NewExit { flow: f(9), name: name("X") }), GraphOpError::Unknown);
    assert_eq!(refused(GraphOp::RemoveExit { flow: f(9), exit: 0 }), GraphOpError::Unknown);
    // Restauration forgée : place hors liste, bloc qui n'appelle pas ce sous-parcours, deux fois le même, liste trop longue.
    let restore =
        |at: usize, relink: Vec<(BlockId, BlockId)>| GraphOp::RestoreExit { flow: f(3), at, name: name("X"), relink };
    assert_eq!(refused(restore(4, vec![])), GraphOpError::Position);
    assert_eq!(refused(restore(3, vec![(b(2), b(3))])), GraphOpError::Exit);
    assert_eq!(refused(restore(3, vec![(b(4), b(3)), (b(4), b(3))])), GraphOpError::Exit);
    assert_eq!(refused(restore(3, vec![(b(4), b(9))])), GraphOpError::Graph(GraphError::CrossFlow(b(4))));
    assert_eq!(refused(restore(3, vec![(b(2), b(3)); limits::BOT_BLOCKS_MAX])), GraphOpError::Exit);
    assert_eq!(refused(restore(3, vec![(b(2), b(3)); limits::BOT_BLOCKS_MAX + 1])), GraphOpError::Position);
    // De 1 à 9 sorties, comme à la construction.
    let only = sample().decide(GraphOp::SetBlock { id: b(8), kind: message(None) }).unwrap().0;
    assert_eq!(
        only.decide(GraphOp::RemoveExit { flow: f(3), exit: 0 }),
        Err(GraphOpError::Graph(GraphError::SubExits(f(3))))
    );
    let mut full = draft.clone();
    for _ in 3..limits::BOT_SUB_EXITS_MAX {
        full = round_trip(&full, GraphOp::NewExit { flow: f(3), name: name("X") });
    }
    assert_eq!(
        full.decide(GraphOp::NewExit { flow: f(3), name: name("X") }),
        Err(GraphOpError::Graph(GraphError::SubExits(f(3))))
    );
    // Renommer les sorties sans en changer le nombre reste un geste sur le parcours.
    let names = FlowKind::Sub { exits: vec![name("Terminé"), name("Abandon"), name("Plus tard")] };
    round_trip(&draft, GraphOp::SetFlow { id: f(3), name: name("Identifiant"), kind: names });
}

/// Le brouillon rendu par un geste, relu comme le stockage le relira (graphe et compteurs).
#[cfg(test)]
fn reread(draft: &GraphDraft) -> Result<GraphDraft, GraphOpError> {
    let graph = Graph::new(draft.graph().flows().to_vec()).map_err(GraphOpError::Graph)?;
    GraphDraft::new(graph, draft.revision(), draft.next_block(), draft.next_flow())
}

#[test]
fn ac_p5_t1_graph_ops_call_to_unassigned_flow_refused() {
    let draft = sample();
    let goto = |n: u32| BlockKind::GoTo { flow: f(n), exits: vec![None] };
    // Le prochain parcours porterait 4 : l'appeler d'avance rendrait le brouillon illisible, ou le brancherait seul.
    for n in [4, 50] {
        assert_eq!(draft.decide(GraphOp::NewBlock { flow: f(1), kind: goto(n) }), Err(GraphOpError::Fresh));
        assert_eq!(draft.decide(GraphOp::SetBlock { id: b(6), kind: goto(n) }), Err(GraphOpError::Fresh));
        let restore =
            GraphOp::RestoreBlock { flow: f(1), at: 1, block: block(8, goto(n)), relink: vec![], instead: None };
        let (gone, _) = draft.decide(GraphOp::RemoveBlock { id: b(8) }).unwrap();
        assert_eq!(gone.decide(restore), Err(GraphOpError::Fresh));
    }
    // Un sous-parcours attribué puis retiré reste appelable : son identifiant n'est jamais repris.
    let (gone, _) = draft.decide(GraphOp::RemoveFlow { id: f(3) }).unwrap();
    let calling = round_trip(&gone, GraphOp::SetBlock { id: b(6), kind: goto(3) });
    assert_eq!(reread(&calling), Ok(calling));
}

proptest! {
    /// Tout brouillon rendu par un geste ou son inverse est relu à l'identique par `GraphDraft::new`.
    #[test]
    fn ac_p5_t1_graph_ops_draft_always_rereadable(ops in proptest::collection::vec(any_op(), 1..20)) {
        let mut draft = sample();
        for op in ops {
            if let Ok((next, inverse)) = draft.decide(op) {
                prop_assert_eq!(reread(&next), Ok(next.clone()));
                let (back, _) = next.decide(inverse).unwrap();
                prop_assert_eq!(reread(&back), Ok(back.clone()));
                draft = next;
            }
        }
    }

    /// Coller ne laisse jamais une suite sans chemin : ce qui suivait la sortie se trouve toujours après elle.
    #[test]
    fn ac_p5_t7_pasted_blocks_lead_on(
        ops in proptest::collection::vec(any_op(), 0..12),
        ids in proptest::collection::btree_set((1u32..16).prop_map(b), 1..5),
        (from, exit) in ((1u32..16).prop_map(b), 0usize..3),
    ) {
        let mut draft = sample();
        for op in ops {
            if let Ok((next, _)) = draft.decide(op) {
                draft = next;
            }
        }
        let ways = |draft: &GraphDraft, id: BlockId| {
            let mut blocks = draft.graph().flows().iter().flat_map(|flow| &flow.blocks);
            blocks.find(|block| block.id == id).map_or_default(|block| block.kind.exits())
        };
        let was = ways(&draft, from).get(exit).copied().flatten();
        if let (Some(was), Ok((next, _))) = (was, draft.decide(GraphOp::CopyBlocks { ids, at: Some((from, exit)) })) {
            let (mut ahead, mut seen) = (vec![from], std::collections::BTreeSet::new());
            let head = ways(&next, from).get(exit).copied().flatten();
            ahead.splice(.., head);
            while let Some(id) = ahead.pop() {
                if seen.insert(id) {
                    ahead.extend(ways(&next, id).into_iter().flatten());
                }
            }
            prop_assert!(seen.contains(&was));
        }
    }

    /// Toute suite de gestes acceptés se défait exactement, geste par geste, en ordre inverse (annuler, BOT §16).
    #[test]
    fn ac_p5_t1_graph_ops_inverse_round_trip(ops in proptest::collection::vec(any_op(), 1..20)) {
        let start = sample();
        let mut draft = start.clone();
        let mut undo = Vec::new();
        for op in ops {
            if let Ok((next, inverse)) = draft.decide(op) {
                undo.push(inverse);
                draft = next;
            }
        }
        let ended = draft.graph().clone();
        let mut redo = Vec::new();
        while let Some(inverse) = undo.pop() {
            let (back, again) = draft.decide(inverse).unwrap();
            redo.push(again);
            draft = back;
        }
        prop_assert_eq!(draft.graph(), start.graph());
        let (blocks, flows) = (draft.next_block(), draft.next_flow());
        let end = ended.clone();
        while let Some(op) = redo.pop() {
            draft = draft.decide(op).unwrap().0;
        }
        prop_assert_eq!((draft.next_block(), draft.next_flow()), (blocks, flows));
        prop_assert_eq!(draft.graph(), &end);
    }
}

/// Le parcours 1 de [`sample`], où une question (9) est citée par le message (10) qui la suit.
#[cfg(test)]
fn asking(answer: &str, text: &str) -> GraphDraft {
    let cites =
        BlockKind::Message { text: Texts::new(vec![(fr(), Message::parse(text).unwrap())]).unwrap(), next: Some(b(4)) };
    let mut draft = sample();
    for op in [
        GraphOp::NewBlock { flow: f(1), kind: question(answer, None, Some(b(4))) },
        GraphOp::NewBlock { flow: f(1), kind: cites },
        GraphOp::Link { from: b(9), exit: 0, to: Some(b(10)) },
        GraphOp::Link { from: b(2), exit: 0, to: Some(b(9)) },
    ] {
        draft = draft.decide(op).unwrap().0;
    }
    draft
}

#[cfg(test)]
fn app() -> FlowKind {
    FlowKind::Main(Trigger { channels: vec![Channel::App], paths: vec![], locales: vec![] })
}

#[test]
fn ac_p5_t12_copied_flow_has_its_own_blocks() {
    let draft = asking("Prénom", "Merci {{9}}.");
    let next = round_trip(&draft, GraphOp::CopyFlow { from: f(1), name: name("Application"), kind: app() });
    // Juste avant le parcours par défaut : ceux d'avant gardent leurs visiteurs.
    let ids: Vec<FlowId> = next.graph().flows().iter().map(|fl| fl.id).collect();
    assert_eq!(ids, [f(1), f(4), f(2), f(3)]);
    let source = draft.graph().flows().first().unwrap();
    assert_eq!(next.graph().flows().first(), Some(source), "l'original ne change pas");
    let copy = next.graph().flows().get(1).unwrap();
    assert_eq!((copy.name.as_str(), &copy.kind), ("Application", &app()));
    let answer = source.blocks.get(2).unwrap().kind.clone();
    let cites = BlockKind::Message {
        text: Texts::new(vec![(fr(), Message::parse("Merci {{15}}.").unwrap())]).unwrap(),
        next: Some(b(14)),
    };
    let expected = [
        block(11, BlockKind::Start { next: Some(b(12)) }),
        block(12, buttons(&[Some(15), Some(14)])),
        block(13, answer),
        block(14, BlockKind::Team),
        block(15, question("Prénom 2", Some(b(16)), Some(b(14)))),
        block(16, cites),
    ];
    assert_eq!(copy.blocks, expected);
    assert_eq!((next.next_block(), next.next_flow()), (17, 5));
}

#[cfg(test)]
fn last(draft: &GraphDraft, flow: usize) -> Block {
    draft.graph().flows().get(flow).and_then(|fl| fl.blocks.last()).unwrap().clone()
}

#[test]
fn ac_p5_t7_duplicated_block_keeps_its_ways() {
    let draft = asking("Prénom", "Merci {{9}}.");
    // Mêmes suites, rien n'y mène encore ; l'original et ce qui y menait ne changent pas.
    let next = round_trip(&draft, copy_of(&[2], None));
    assert_eq!(last(&next, 0), block(11, buttons(&[Some(9), Some(4)])));
    let kept = &next.graph().flows().first().unwrap().blocks;
    assert_eq!(kept.split_last().unwrap().1, draft.graph().flows().first().unwrap().blocks);
    assert_eq!((next.next_block(), next.next_flow()), (12, 4));
    // Une question copiée porte un autre nom ; un texte cite toujours la même réponse.
    let next = round_trip(&draft, copy_of(&[9], None));
    assert_eq!(last(&next, 0), block(11, question("Prénom 2", Some(b(10)), Some(b(4)))));
    let cites = draft.graph().flows().first().unwrap().blocks.last().unwrap().kind.clone();
    let next = round_trip(&draft, copy_of(&[10], None));
    assert_eq!(last(&next, 0), block(11, cites));
}

#[test]
fn ac_p5_t7_pasted_block_takes_the_exit() {
    let draft = sample();
    // Entre deux blocs, même d'un autre parcours : sa première suite mène là où menait la sortie, les autres se relient.
    let next = round_trip(&draft, copy_of(&[2], Some((b(5), 0))));
    assert_eq!(last(&next, 1), block(9, buttons(&[Some(6), None])));
    let start = next.graph().flows().get(1).and_then(|fl| fl.blocks.first()).unwrap();
    assert_eq!(start.kind, BlockKind::Start { next: Some(b(9)) });
    assert_eq!(next.graph().flows().first(), draft.graph().flows().first(), "l'original ne change pas");
    // Collé sur sa propre sortie : pas de boucle.
    let next = round_trip(&draft, copy_of(&[2], Some((b(2), 1))));
    assert_eq!(last(&next, 0), block(9, buttons(&[Some(4), None])));
}

#[test]
fn ac_p5_t7_copy_refused_where_it_has_no_place() {
    let goto = GraphOp::SetBlock { id: b(4), kind: BlockKind::GoTo { flow: f(3), exits: vec![Some(b(3))] } };
    let draft = sample().decide(goto).unwrap().0;
    let kind = FlowKind::Sub { exits: vec![name("Fini")] };
    let draft = draft.decide(GraphOp::NewFlow { name: name("Autre"), kind }).unwrap().0;
    let copy = |id, at| draft.decide(copy_of(&[id], at)).map(|_| ());
    // Une fin désigne une sortie de son sous-parcours : ailleurs, le même rang en serait une autre.
    assert_eq!(copy(8, Some((b(9), 0))), Err(GraphOpError::EndElsewhere));
    assert_eq!(copy(8, Some((b(5), 0))), Err(GraphOpError::EndElsewhere));
    assert_eq!(copy(8, None), Ok(()));
    assert_eq!(copy(8, Some((b(7), 0))), Err(GraphOpError::Ends));
    // Un seul niveau d'appel.
    assert_eq!(copy(4, Some((b(7), 0))), Err(GraphOpError::CallInSub));
    assert_eq!(copy(4, Some((b(5), 0))), Ok(()));
    // Un parcours n'a qu'un Début.
    assert_eq!(copy(1, None), Err(GraphOpError::Misplaced));
    assert_eq!(copy(1, Some((b(5), 0))), Err(GraphOpError::Misplaced));
    assert_eq!(copy(99, None), Err(GraphOpError::Unknown));
    assert_eq!(copy(2, Some((b(99), 0))), Err(GraphOpError::Unknown));
    assert_eq!(copy(2, Some((b(5), 1))), Err(GraphOpError::Exit));
    let full = GraphDraft::new(draft.graph().clone(), 0, u32::MAX, 9).unwrap();
    assert_eq!(full.decide(copy_of(&[2], None)), Err(GraphOpError::Exhausted));
}

#[test]
fn ac_p5_t7_copied_blocks_keep_their_links() {
    let draft = asking("Prénom", "Merci {{9}}.");
    // Boutons 2, question 9 et texte 10 : entre elles, les copies se mènent et se citent ; vers le reste, comme les originaux.
    let next = round_trip(&draft, copy_of(&[10, 2, 9], None));
    let blocks = &next.graph().flows().first().unwrap().blocks;
    let of = |id: u32| blocks.iter().find(|block| block.id == b(id)).map(|block| block.kind.clone()).unwrap();
    assert_eq!(of(11), buttons(&[Some(12), Some(4)]));
    assert_eq!(of(12), question("Prénom 2", Some(b(13)), Some(b(4))));
    assert_eq!(of(13).cited(), [b(12)].into());
    assert_eq!(next.next_block(), 14);
    // Collées : la sortie mène à la première, et la première sortie libre en suivant le chemin mène à l'ancienne suite.
    let next = round_trip(&draft, copy_of(&[2, 9, 10], Some((b(5), 0))));
    let blocks = &next.graph().flows().get(1).unwrap().blocks;
    let of = |id: u32| blocks.iter().find(|block| block.id == b(id)).map(|block| block.kind.clone()).unwrap();
    assert_eq!(of(5), BlockKind::Start { next: Some(b(11)) });
    assert_eq!(of(11), buttons(&[Some(12), Some(6)]));
    assert_eq!(of(12), question("Prénom 2", Some(b(13)), None));
}

#[test]
fn ac_p5_t7_pasted_blocks_never_lose_the_way() {
    // Une équipe finit la marche : collée entre deux blocs, elle laisserait l'ancienne suite sans chemin.
    let draft = sample();
    let paste = |ids: &[u32], at| draft.decide(copy_of(ids, Some(at))).map(|_| ());
    assert_eq!(paste(&[4], (b(5), 0)), Err(GraphOpError::Ends));
    assert_eq!(paste(&[2, 3, 4], (b(5), 0)), Err(GraphOpError::Ends));
    assert_eq!(paste(&[2, 4], (b(5), 0)), Ok(()));
    // Deux débuts : celui d'où l'on peut continuer, même rangé après.
    let two = draft.decide(GraphOp::NewBlock { flow: f(1), kind: message(None) }).unwrap().0;
    let next = round_trip(&two, copy_of(&[4, 9], Some((b(5), 0))));
    assert_eq!(last(&next, 1), block(11, message(Some(6))));
    // Sur une sortie libre, rien ne se perd.
    let free = draft.decide(GraphOp::Link { from: b(5), exit: 0, to: None }).unwrap().0;
    round_trip(&free, copy_of(&[2, 3, 4], Some((b(5), 0))));
    // Annuler le groupe est un geste de plus, comme un autre : un écran resté à l'état d'avant est vu.
    let (pasted, back) = free.decide(copy_of(&[2, 3, 4], Some((b(5), 0)))).unwrap();
    assert_eq!(pasted.decide(back).unwrap().0.revision(), free.revision() + 2);
    // Des blocs de deux parcours, ou aucun.
    assert_eq!(draft.decide(copy_of(&[2, 6], None)), Err(GraphOpError::Unknown));
    assert_eq!(draft.decide(copy_of(&[], None)), Err(GraphOpError::Unknown));
}

#[test]
fn ac_p5_t7_removed_blocks_leave_the_way_whole() {
    let mut draft = sample();
    for (from, exit) in [(1, 0), (9, 0), (10, 0)] {
        draft = draft.decide(GraphOp::InsertBlock { from: b(from), exit, kind: message(None) }).unwrap().0;
    }
    // Début 1 → 9 → 10 → 11 → Boutons 2 : sans 9, 10 et 11, le Début mène aux boutons.
    let next = round_trip(&draft, GraphOp::RemoveBlocks { ids: [b(10), b(9), b(11)].into() });
    assert_eq!(next.graph(), sample().graph());
    assert_eq!(next.revision(), draft.revision() + 1);
    // Avec les boutons, il n'y a plus une seule suite : le Début est à relier.
    let next = round_trip(&draft, GraphOp::RemoveBlocks { ids: [b(2), b(10), b(9), b(11)].into() });
    let start = next.graph().flows().first().and_then(|flow| flow.blocks.first()).unwrap();
    assert_eq!(start.kind, BlockKind::Start { next: None });
    let refused = |ids: &[u32]| {
        draft.decide(GraphOp::RemoveBlocks { ids: ids.iter().copied().map(b).collect() }).map(|_| ()).unwrap_err()
    };
    assert_eq!(refused(&[1, 2]), GraphOpError::Graph(GraphError::Start(f(1))));
    assert_eq!(refused(&[2, 6]), GraphOpError::Unknown);
    assert_eq!(refused(&[]), GraphOpError::Unknown);
}

#[test]
fn ac_p5_t7_unlinked_keeps_only_the_content() {
    assert_eq!(buttons(&[Some(3), Some(4)]).unlinked(), buttons(&[None, None]));
    assert_eq!(BlockKind::Team.unlinked(), BlockKind::Team);
}

#[test]
fn ac_p5_t12_copied_flow_calls_the_same_sub_flow() {
    let goto = BlockKind::GoTo { flow: f(3), exits: vec![Some(b(3))] };
    let (draft, _) = sample().decide(GraphOp::SetBlock { id: b(4), kind: goto }).unwrap();
    let next = round_trip(&draft, GraphOp::CopyFlow { from: f(1), name: name("Application"), kind: app() });
    let copy = next.graph().flows().get(1).unwrap();
    assert_eq!(copy.blocks.get(3), Some(&block(12, BlockKind::GoTo { flow: f(3), exits: vec![Some(b(11))] })));
}

#[test]
fn ac_p5_t12_copied_sub_flow_keeps_its_exits() {
    let sub = |exits: &[&str]| FlowKind::Sub { exits: exits.iter().map(|t| name(t)).collect() };
    let copy = |kind| GraphOp::CopyFlow { from: f(3), name: name("Autre"), kind };
    let next = round_trip(&sample(), copy(sub(&["Terminé"])));
    let added = next.graph().flows().last().unwrap();
    assert_eq!((added.id, &added.kind), (f(4), &sub(&["Terminé"])));
    assert_eq!(added.blocks.get(1), Some(&block(10, BlockKind::SubEnd { exit: 0 })));
    assert_eq!(sample().decide(copy(sub(&["Un", "Deux"]))), Err(GraphOpError::ExitCount));
    // Une fin n'a de sens que dans un sous-parcours.
    assert_eq!(sample().decide(copy(app())), Err(GraphOpError::Graph(GraphError::Exits(b(10)))));
}

#[test]
fn ac_p5_t12_copy_refused_without_effect() {
    let copy = |from: u32, kind| GraphOp::CopyFlow { from: f(from), name: name("Autre"), kind };
    let draft = sample();
    assert_eq!(draft.decide(copy(9, app())), Err(GraphOpError::Unknown));
    let second = draft.decide(copy(1, FlowKind::Default));
    assert_eq!(second, Err(GraphOpError::Graph(GraphError::DefaultMisplaced(f(4)))));
    let last = GraphDraft::new(draft.graph().clone(), 0, u32::MAX, 4).unwrap();
    assert_eq!(last.decide(copy(1, app())), Err(GraphOpError::Exhausted));
    let last = GraphDraft::new(draft.graph().clone(), 0, 9, u32::MAX).unwrap();
    assert_eq!(last.decide(copy(1, app())), Err(GraphOpError::Exhausted));
    // « {{9}} » devient « {{15}} » : un caractère de trop pour un texte à sa limite.
    let full = format!("{}{{{{9}}}}", "a".repeat(limits::BOT_MESSAGE_MAX_CHARS - 5));
    assert_eq!(asking("Prénom", &full).decide(copy(1, app())), Err(GraphOpError::CopyText(b(10))));
}

#[test]
fn ac_p5_t12_free_answer_name() {
    let taken = |names: &[&str]| names.iter().map(|t| (*t).to_owned()).collect();
    let free = |name: &str, names: &[&str]| AnswerName::free(name, &taken(names)).unwrap().as_str().to_owned();
    assert_eq!(free("Ville", &["prénom"]), "Ville");
    assert_eq!(free("Prénom", &["prénom"]), "Prénom 2");
    assert_eq!(free("Prénom", &["prénom", "prénom 2", "prénom 3"]), "Prénom 4");
    // Déjà à la limite : raccourci, sans blanc avant le numéro.
    let long = format!("{} b", "a".repeat(limits::BOT_ANSWER_NAME_MAX_CHARS - 2));
    let kept = format!("{} 2", "a".repeat(limits::BOT_ANSWER_NAME_MAX_CHARS - 2));
    assert_eq!(free(&long, &[&long]), kept);
    assert!(AnswerName::free(" ", &taken(&[])).is_err());
}

/// Un parcours par défaut : Début 1 → Boutons 2 → (Message 3 → Boutons 4 → (Message 5 | libre) | Équipe 6), 5 → Équipe 6.
#[cfg(test)]
fn nested() -> GraphDraft {
    let blocks = vec![
        block(1, BlockKind::Start { next: Some(b(2)) }),
        block(2, buttons(&[Some(3), Some(6)])),
        block(3, message(Some(4))),
        block(4, buttons(&[Some(5), None])),
        block(5, message(Some(6))),
        block(6, BlockKind::Team),
    ];
    let main = Flow { id: f(1), name: name("Accueil"), kind: FlowKind::Default, blocks };
    GraphDraft::new(Graph::new(vec![main]).unwrap(), 0, 7, 2).unwrap()
}

/// Les blocs choisis passent dans un sous-parcours, les mêmes ; à leur place, un bloc l'appelle, et chaque suite repart où elle allait.
#[test]
fn ac_p5_t7_chosen_blocks_become_a_sub_flow() {
    let draft = nested();
    let ids = |ids: &[u32]| ids.iter().copied().map(b).collect::<std::collections::BTreeSet<_>>();
    assert_eq!(draft.graph().ways_out(&ids(&[3, 4])), [Some(b(5)), None]);
    assert_eq!(draft.graph().ways_out(&ids(&[4, 5])), [None, Some(b(6))]);
    assert_eq!(draft.graph().ways_out(&ids(&[2, 3])), [Some(b(6)), Some(b(4))]);
    assert_eq!(draft.graph().ways_out(&ids(&[6])), []);
    let next = round_trip(&draft, into_sub(&[3, 4], &["Lu", "Rien"]));
    let [main, sub] = next.graph().flows() else { panic!("deux parcours") };
    let call = BlockKind::GoTo { flow: f(2), exits: vec![Some(b(5)), None] };
    assert_eq!(
        main.blocks,
        [
            block(1, BlockKind::Start { next: Some(b(2)) }),
            block(2, buttons(&[Some(10), Some(6)])),
            block(5, message(Some(6))),
            block(6, BlockKind::Team),
            block(10, call),
        ]
    );
    assert_eq!((sub.id, &sub.name), (f(2), &name("Compte")));
    assert_eq!(sub.kind, FlowKind::Sub { exits: vec![name("Lu"), name("Rien")] });
    assert_eq!(
        sub.blocks,
        [
            block(7, BlockKind::Start { next: Some(b(3)) }),
            block(3, message(Some(4))),
            block(4, buttons(&[Some(8), Some(9)])),
            block(8, BlockKind::SubEnd { exit: 0 }),
            block(9, BlockKind::SubEnd { exit: 1 }),
        ]
    );
    assert_eq!((next.next_block(), next.next_flow()), (11, 3));
    // Plusieurs chemins vers la même suite : une seule sortie. Plusieurs liens vers la même entrée : tous vers l'appel.
    let next = round_trip(&draft, into_sub(&[2, 3, 4, 5], &["Équipe", "Rien"]));
    assert_eq!(next.graph().ways_out(&ids(&[1])), [Some(b(10))]);
    let twice = draft.decide(GraphOp::Link { from: b(2), exit: 1, to: Some(b(3)) }).unwrap().0;
    let next = round_trip(&twice, into_sub(&[3], &["Suite"]));
    assert_eq!(next.graph().ways_out(&ids(&[2])), [Some(b(9))]);
    // Appelé ensuite d'ailleurs : le même sous-parcours, deux appels.
    let again = BlockKind::GoTo { flow: f(2), exits: vec![None] };
    let twice = round_trip(&next, GraphOp::InsertBlock { from: b(4), exit: 1, kind: again });
    let calls = twice.graph().flows().iter().flat_map(|flow| &flow.blocks).filter(|b| b.kind.called().is_some());
    assert_eq!(calls.count(), 2);
}

#[test]
fn ac_p5_t7_sub_flow_from_blocks_refused() {
    let draft = nested();
    for (ids, exits, why) in [
        // Le Début reste, et tous les blocs sont du même parcours.
        (&[1, 2][..], &["A", "B"][..], GraphOpError::Misplaced),
        (&[], &["A"], GraphOpError::Unknown),
        (&[3, 99], &["A"], GraphOpError::Unknown),
        // On y entre par deux blocs : l'un depuis le chemin, l'autre depuis un bloc resté dehors, ou depuis nulle part.
        (&[3, 5], &["A", "B"], GraphOpError::Entries),
        (&[4, 6], &["A", "B"], GraphOpError::Entries),
        // Un nom par sortie.
        (&[3, 4], &["A"], GraphOpError::ExitCount),
        (&[3, 4], &["A", "B", "C"], GraphOpError::ExitCount),
        // Tout s'y finit : rien ne suivrait.
        (&[6], &[], GraphOpError::Ends),
        (&[6], &["A"], GraphOpError::Ends),
    ] {
        assert_eq!(draft.decide(into_sub(ids, exits)), Err(why), "{ids:?} {exits:?}");
    }
    // Ni dans un sous-parcours, ni avec un appel : un seul niveau.
    let sub = sample().decide(GraphOp::NewBlock { flow: f(3), kind: BlockKind::Team }).unwrap().0;
    assert_eq!(sub.decide(into_sub(&[9], &["A"])), Err(GraphOpError::Misplaced));
    let call = BlockKind::GoTo { flow: f(3), exits: vec![None] };
    let calling = sample().decide(GraphOp::InsertBlock { from: b(1), exit: 0, kind: call }).unwrap().0;
    assert_eq!(calling.decide(into_sub(&[9], &["A"])), Err(GraphOpError::Misplaced));
    // Plus de sorties qu'un sous-parcours n'en peut avoir.
    let many: Vec<Option<u32>> = (3..12).map(Some).collect();
    let mut blocks = vec![block(1, BlockKind::Start { next: Some(b(2)) }), block(2, buttons(&many))];
    blocks.extend((3..13).map(|n| block(n, if n == 3 { buttons(&[Some(4), Some(12)]) } else { BlockKind::Team })));
    let main = Flow { id: f(1), name: name("Accueil"), kind: FlowKind::Default, blocks };
    let wide = GraphDraft::new(Graph::new(vec![main]).unwrap(), 0, 13, 2).unwrap();
    assert!(wide.decide(into_sub(&[2], &["A"; 9])).is_ok());
    let refused = Err(GraphOpError::Graph(GraphError::SubExits(f(2))));
    let ten = wide.decide(GraphOp::Link { from: b(2), exit: 1, to: None }).unwrap().0;
    let ten = ten.decide(GraphOp::Link { from: b(3), exit: 0, to: Some(b(4)) }).unwrap().0;
    assert_eq!(ten.decide(into_sub(&[2, 3], &["A"; 10])), refused);
}

/// Une question emporte son numéro : ce qui cite sa réponse, avant comme après, la cite toujours.
#[test]
fn ac_p5_t7_sub_flow_keeps_cited_answers() {
    let cites = |n: u32, next| BlockKind::Message {
        text: Texts::new(vec![(fr(), Message::parse(&format!("Merci {{{{{n}}}}}.")).unwrap())]).unwrap(),
        next,
    };
    let blocks = vec![
        block(1, BlockKind::Start { next: Some(b(2)) }),
        block(2, question("Prénom", Some(b(3)), Some(b(3)))),
        block(3, cites(2, Some(b(4)))),
        block(4, question("Ville", Some(b(5)), Some(b(5)))),
        block(5, cites(4, Some(b(6)))),
        block(6, BlockKind::Team),
    ];
    let main = Flow { id: f(1), name: name("Accueil"), kind: FlowKind::Default, blocks };
    let draft = GraphDraft::new(Graph::new(vec![main]).unwrap(), 0, 7, 2).unwrap();
    let next = round_trip(&draft, into_sub(&[3, 4], &["Suite"]));
    let asked = next.graph().asked_before();
    assert!(asked.get(&b(3)).unwrap().contains(&b(2)), "posée avant l'appel");
    assert!(asked.get(&b(5)).unwrap().contains(&b(4)), "posée dans le sous-parcours");
    assert_eq!(next.graph().answer_names(), draft.graph().answer_names());
}

proptest! {
    /// Faire un sous-parcours ne change rien au chemin du visiteur : chaque sortie mène au même bloc qu'avant.
    #[test]
    fn ac_p5_t7_sub_flow_changes_no_way(
        ops in proptest::collection::vec(any_op(), 0..12),
        ids in proptest::collection::btree_set((1u32..16).prop_map(b), 1..5),
    ) {
        let mut draft = sample();
        for op in ops {
            if let Ok((next, _)) = draft.decide(op) {
                draft = next;
            }
        }
        gathered(&draft, ids);
    }
}

/// La même règle sur chaque choix possible dans un parcours : assez aboutissent pour qu'elle ne passe pas à vide.
#[test]
fn ac_p5_t7_sub_flow_of_any_choice_changes_no_way() {
    let draft = nested();
    let choice = |bits: u32| (2..=6).filter(|n| bits >> n & 1 == 1).map(b).collect();
    let made = (0..128u32).step_by(4).filter(|bits| gathered(&draft, choice(*bits))).count();
    // Les dix suites de blocs qui se suivent de 2 à 5, et tous à la fois : il y reste une sortie libre.
    assert_eq!(made, 11);
}

/// Fait un sous-parcours de ces blocs et compare tous les pas possibles ; faux : refusé.
#[cfg(test)]
fn gathered(draft: &GraphDraft, ids: std::collections::BTreeSet<BlockId>) -> bool {
    let exits = vec![name("Suite"); draft.graph().ways_out(&ids).len()];
    let Ok((next, _)) = draft.decide(GraphOp::IntoSub { ids, name: name("Compte"), exits }) else { return false };
    for (was, is) in draft.graph().flows().iter().zip(next.graph().flows()) {
        assert_eq!(steps(draft.graph(), was), steps(next.graph(), is));
    }
    true
}

/// Chaque pas d'une marche depuis le Début : un bloc, le rang de sa sortie, le bloc suivant. Les appels et les fins de
/// sous-parcours se traversent sans se voir.
#[cfg(test)]
fn steps(graph: &Graph, flow: &Flow) -> std::collections::BTreeSet<(BlockId, usize, Option<BlockId>)> {
    let find = |id| graph.flows().iter().flat_map(|flow| &flow.blocks).find(|block| block.id == id).unwrap();
    // Le prochain bloc que l'on voit, et l'appel d'où il sera rendu.
    let land = |mut to: Option<BlockId>, mut call: Option<BlockId>| loop {
        let at = to?;
        to = match (&find(at).kind, call) {
            (BlockKind::GoTo { flow, .. }, _) if graph.flows().iter().any(|other| other.id == *flow) => {
                call = Some(at);
                graph.flows().iter().find(|other| other.id == *flow)?.blocks.first()?.kind.exits().first().copied()?
            }
            (BlockKind::SubEnd { exit }, Some(from)) => {
                call = None;
                find(from).kind.exits().get(*exit).copied().flatten()
            }
            _ => return Some((at, call)),
        };
    };
    let (mut todo, mut seen) = (vec![(flow.blocks.first().unwrap().id, None)], std::collections::BTreeSet::new());
    let mut steps = std::collections::BTreeSet::new();
    while let Some((id, call)) = todo.pop() {
        if !seen.insert((id, call)) {
            continue;
        }
        for (rank, to) in find(id).kind.exits().into_iter().enumerate() {
            let next = land(to, call);
            steps.insert((id, rank, next.map(|(id, _)| id)));
            todo.extend(next);
        }
    }
    steps
}
