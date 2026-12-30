//! P5-T10b : disposition automatique d'un parcours (« Ranger », BOT §16, ADR 0019 §3) : en couches de gauche à droite,
//! déterministe, sans chevauchement. Textes inventés.

use domain::bot::graph::layout::{Cell, layout};
use domain::bot::graph::{
    AnswerKind, AnswerName, Block, BlockId, BlockKind, Button, Channel, Flow, FlowId, FlowKind, Graph, GraphDraft,
    GraphOp, Skip, Trigger,
};
use domain::bot::{Label, Message, Texts};
use domain::{Locale, ResponseId};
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
fn text() -> Texts<Message> {
    Texts::new(vec![(fr(), Message::parse("Bonjour.").unwrap())]).unwrap()
}

#[cfg(test)]
fn block(n: u32, kind: BlockKind) -> Block {
    Block { id: b(n), kind }
}

#[cfg(test)]
fn buttons(targets: &[Option<u32>]) -> BlockKind {
    let label = Texts::new(vec![(fr(), name("Choix"))]).unwrap();
    BlockKind::Buttons {
        text: text(),
        buttons: targets.iter().map(|t| Button { label: label.clone(), next: t.map(b) }).collect(),
    }
}

#[cfg(test)]
fn answer() -> BlockKind {
    BlockKind::Answer(ResponseId::parse("0193b5f0-0000-7000-8000-000000000001").unwrap())
}

#[cfg(test)]
fn flow(id: u32, kind: FlowKind, blocks: Vec<Block>) -> Flow {
    Flow { id: f(id), name: name("Parcours"), kind, blocks }
}

/// Parcours 1 (site) : Début 1 → Boutons 2 → (Réponse 3 | Aller à 4 → sous-parcours 9 → Équipe 5). Parcours 2
/// (défaut) : Début 6 → Message 7 → Aller à 8 → sous-parcours 9 → Réponse 10. Sous-parcours 9 : Début 90 →
/// Identifiant 91 → (Fin 92 | Fin 92).
#[cfg(test)]
fn sample() -> Graph {
    Graph::new(vec![
        flow(
            1,
            FlowKind::Main(Trigger { channels: vec![Channel::Site], paths: vec![], locales: vec![] }),
            vec![
                block(1, BlockKind::Start { next: Some(b(2)) }),
                block(2, buttons(&[Some(3), Some(4)])),
                block(3, answer()),
                block(4, BlockKind::GoTo { flow: f(9), exits: vec![Some(b(5))] }),
                block(5, BlockKind::Team),
            ],
        ),
        flow(
            2,
            FlowKind::Default,
            vec![
                block(6, BlockKind::Start { next: Some(b(7)) }),
                block(7, BlockKind::Message { text: text(), next: Some(b(8)) }),
                block(8, BlockKind::GoTo { flow: f(9), exits: vec![Some(b(10))] }),
                block(10, answer()),
            ],
        ),
        flow(
            9,
            FlowKind::Sub { exits: vec![name("Fin")] },
            vec![
                block(90, BlockKind::Start { next: Some(b(91)) }),
                block(91, question("Numéro", Some(b(92)), Some(b(92)))),
                block(92, BlockKind::SubEnd { exit: 0 }),
            ],
        ),
    ])
    .unwrap()
}

#[cfg(test)]
fn any_op() -> impl Strategy<Value = GraphOp> {
    let id = || prop_oneof![1u32..11, 90u32..93, 100u32..110];
    let kind = (0usize..6, proptest::option::of(id()), proptest::option::of(id())).prop_map(|(k, x, y)| match k {
        0 => BlockKind::Message { text: text(), next: x.map(b) },
        1 => BlockKind::Team,
        2 => buttons(&[x, y]),
        3 => answer(),
        4 => BlockKind::GoTo { flow: f(9), exits: vec![x.map(b)] },
        _ => question(&format!("Réponse {x:?} {y:?}"), x.map(b), y.map(b)),
    });
    prop_oneof![
        (prop_oneof![Just(1u32), Just(2), Just(9)], kind.clone())
            .prop_map(|(fl, kind)| GraphOp::NewBlock { flow: f(fl), kind }),
        (id(), kind).prop_map(|(n, kind)| GraphOp::SetBlock { id: b(n), kind }),
        (id(), 0usize..3, proptest::option::of(id())).prop_map(|(n, e, t)| GraphOp::Link {
            from: b(n),
            exit: e,
            to: t.map(b)
        }),
        id().prop_map(|n| GraphOp::RemoveBlock { id: b(n) }),
    ]
}

#[cfg(test)]
fn place(column: usize, row: usize) -> Cell {
    Cell { column, row }
}

#[test]
fn ac_p5_t10_layout_sample() {
    let graph = sample();
    // Les boutons rangent leurs suites dans leur ordre ; une colonne par pas depuis le Début.
    let main = layout(&graph, f(1)).unwrap();
    assert_eq!(
        main,
        [(b(1), place(0, 0)), (b(2), place(1, 0)), (b(3), place(2, 0)), (b(4), place(2, 1)), (b(5), place(3, 0)),]
    );
    let sub = layout(&graph, f(9)).unwrap();
    assert_eq!(sub, [(b(90), place(0, 0)), (b(91), place(1, 0)), (b(92), place(2, 0))]);
    assert_eq!(layout(&graph, f(5)), None);
}

#[test]
fn ac_p5_t10_layout_longest_walk_and_unreached() {
    // Un bloc atteint par deux chemins de longueurs différentes se range après le plus long ; un bloc non atteint, juste
    // avant sa suite et sous les blocs atteints ; sans suite, dans la première colonne, sous le Début.
    let graph = Graph::new(vec![flow(
        1,
        FlowKind::Default,
        vec![
            block(1, BlockKind::Start { next: Some(b(2)) }),
            block(2, buttons(&[Some(4), Some(3)])),
            block(3, BlockKind::Message { text: text(), next: Some(b(4)) }),
            block(4, BlockKind::Team),
            block(5, BlockKind::Message { text: text(), next: Some(b(4)) }),
            block(6, BlockKind::Message { text: text(), next: Some(b(5)) }),
            block(7, BlockKind::Team),
            block(8, BlockKind::Message { text: text(), next: None }),
        ],
    )])
    .unwrap();
    assert_eq!(
        layout(&graph, f(1)).unwrap(),
        [
            (b(1), place(0, 0)),
            (b(2), place(1, 0)),
            (b(3), place(2, 0)),
            (b(4), place(3, 0)),
            (b(5), place(2, 1)),
            (b(6), place(1, 1)),
            (b(7), place(0, 1)),
            (b(8), place(0, 2)),
        ]
    );
}

#[test]
fn ac_p5_t10_layout_rows_follow_parents() {
    // Les suites suivent l'ordre des boutons, puis la rangée de leur parent, pas l'ordre du parcours.
    let graph = Graph::new(vec![flow(
        1,
        FlowKind::Default,
        vec![
            block(1, BlockKind::Start { next: Some(b(2)) }),
            block(2, buttons(&[Some(4), Some(3)])),
            block(3, BlockKind::Message { text: text(), next: Some(b(5)) }),
            block(4, BlockKind::Message { text: text(), next: Some(b(6)) }),
            block(5, BlockKind::Team),
            block(6, BlockKind::Team),
        ],
    )])
    .unwrap();
    assert_eq!(
        layout(&graph, f(1)).unwrap(),
        [
            (b(1), place(0, 0)),
            (b(2), place(1, 0)),
            (b(3), place(2, 1)),
            (b(4), place(2, 0)),
            (b(5), place(3, 1)),
            (b(6), place(3, 0)),
        ]
    );
}

proptest! {
    /// Pour tout graphe bien formé obtenu par des gestes, chaque parcours : chaque bloc a une place, une seule, sans
    /// chevauchement ; le Début en haut à gauche ; tout lien va vers une colonne plus à droite ; rangées serrées ; même
    /// résultat à chaque appel.
    #[test]
    fn ac_p5_t10_layout_any_graph(ops in proptest::collection::vec(any_op(), 0..25)) {
        let mut draft = GraphDraft::new(sample(), 0, 100, 10).unwrap();
        for op in ops {
            if let Ok((next, _)) = draft.decide(op) {
                draft = next;
            }
        }
        let graph = draft.graph();
        for fl in graph.flows() {
            let places = layout(graph, fl.id).unwrap();
            prop_assert_eq!(Some(places.clone()), layout(graph, fl.id));
            let ids: Vec<BlockId> = places.iter().map(|(id, _)| *id).collect();
            prop_assert_eq!(ids, fl.blocks.iter().map(|x| x.id).collect::<Vec<_>>());
            prop_assert_eq!(places.first().map(|(_, c)| *c), Some(place(0, 0)));
            for (i, (_, cell)) in places.iter().enumerate() {
                prop_assert!(!places.iter().skip(i + 1).any(|(_, other)| other == cell), "chevauchement");
                prop_assert!(cell.column < fl.blocks.len());
                if cell.row > 0 {
                    prop_assert!(places.iter().any(|(_, c)| c.column == cell.column && c.row == cell.row - 1));
                }
            }
            let at = |id: BlockId| places.iter().find(|(x, _)| *x == id).map(|(_, c)| *c);
            for x in &fl.blocks {
                for target in x.kind.exits().into_iter().flatten() {
                    prop_assert!(at(target).unwrap().column > at(x.id).unwrap().column);
                }
            }
        }
    }
}
