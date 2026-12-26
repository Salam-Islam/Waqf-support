//! P5-T1e4b : table d'écrans du graphe (BOT §9 et §16), compilée par le moteur de `walk` et suivie telle quelle par le
//! bouton public ; « Écrire à l'équipe » à un clic de tout écran, toute marche en avant finit, pas d'écran orphelin.
//! Textes inventés.

use domain::bot::graph::walk::{Arrival, Origin, Screen, Tap, start, step};
use domain::bot::graph::{
    AnswerKind, AnswerName, Block, BlockId, BlockKind, Button, Channel, Flow, FlowId, FlowKind, Graph, GraphDraft,
    GraphOp, Skip, Trigger, compile, compile_within,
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

/// La table et le moteur disent la même chose : le premier écran de chaque parcours, et pour chaque ligne exactement
/// les boutons offerts, menant chacun à l'écran que donne `step`, qui a lui-même sa ligne dans le même parcours.
#[cfg(test)]
fn agrees(graph: &Graph) {
    let table = compile(graph).unwrap();
    let roots: Vec<FlowId> =
        graph.flows().iter().filter(|fl| !matches!(fl.kind, FlowKind::Sub { .. })).map(|fl| fl.id).collect();
    assert_eq!(table.iter().map(|e| e.root).collect::<Vec<_>>(), roots);
    for entry in &table {
        assert_eq!(Some(entry.first.clone()), start(graph, entry.root));
        let screens: Vec<Screen> = entry.rows.iter().map(|r| r.screen).collect();
        assert_eq!(screens.first(), Some(&entry.first.screen));
        for (i, screen) in screens.iter().enumerate() {
            assert!(!screens.iter().skip(i + 1).any(|s| s == screen), "écran en double");
        }
        for row in &entry.rows {
            let all = (0..=limits::BOT_BUTTONS_MAX).map(Tap::Choice).chain([
                Tap::Received,
                Tap::Skipped,
                Tap::DontKnow,
                Tap::WriteTeam,
                Tap::Solved,
                Tap::Restart,
            ]);
            let want: Vec<(Tap, Arrival)> =
                all.filter_map(|t| step(graph, entry.root, row.screen, t).map(|a| (t, a))).collect();
            assert_eq!(row.taps, want);
            for (_, arrival) in &row.taps {
                assert!(screens.contains(&arrival.screen));
            }
        }
    }
}

#[test]
fn ac_p5_t1_graph_table_follows_engine() {
    let graph = sample();
    agrees(&graph);
    let table = compile(&graph).unwrap();
    let one = table.first().unwrap();
    // Parcours 1 : Boutons, Réponse, fin, Identifiant (appel 4), et les formulaires.
    assert_eq!(one.rows.iter().filter(|r| !matches!(r.screen, Screen::Team(_))).count(), 4);
    let two = table.get(1).unwrap();
    assert_eq!(two.first.passed, vec![b(7)]);
    assert!(two.rows.iter().all(|r| !matches!(r.screen, Screen::Team(Origin::Gap(_)))));
}

#[test]
fn ac_p5_t1_graph_table_bounded_for_wide_bot() {
    // 20 parcours de 30 blocs Boutons à 9 sorties, plus les Équipes : la table reste bornée.
    let mut flows = Vec::new();
    for fl in 1..=limits::BOT_FLOWS_MAX {
        let fl = u32::try_from(fl).unwrap();
        let base = fl * 100;
        let mut blocks = vec![block(base, BlockKind::Start { next: Some(b(base + 1)) })];
        blocks.push(block(base + 1, buttons(&(2..=10).map(|k| Some(base + k)).collect::<Vec<_>>())));
        blocks.extend((2..=10).map(|k| block(base + k, buttons(&[Some(base + 11), Some(base + 12)]))));
        blocks.push(block(base + 11, answer()));
        blocks.push(block(base + 12, BlockKind::Team));
        let kind = if fl == 20 {
            FlowKind::Default
        } else {
            FlowKind::Main(Trigger { channels: vec![], paths: vec![], locales: vec![] })
        };
        flows.push(flow(fl, kind, blocks));
    }
    let graph = Graph::new(flows).unwrap();
    agrees(&graph);
    let rows: usize = compile(&graph).unwrap().iter().map(|e| e.rows.len()).sum();
    assert!(rows <= limits::BOT_TABLE_ROWS_MAX, "{rows}");
}

/// Début → Boutons (9) → 9 Boutons (9) → 81 blocs `leaf(n)` : 92 blocs numérotés à partir de `base`.
#[cfg(test)]
fn fan(base: u32, leaf: impl Fn(u32) -> BlockKind) -> Vec<Block> {
    let mut blocks = vec![block(base, BlockKind::Start { next: Some(b(base + 1)) })];
    blocks.push(block(base + 1, buttons(&(2..11).map(|k| Some(base + k)).collect::<Vec<_>>())));
    for k in 0..9 {
        blocks.push(block(base + 2 + k, buttons(&(0..9).map(|j| Some(base + 11 + k * 9 + j)).collect::<Vec<_>>())));
    }
    blocks.extend((0..81).map(|j| block(base + 11 + j, leaf(base + 92))));
    blocks
}

#[test]
fn ac_p5_t1_graph_table_too_large_refused() {
    // Un sous-parcours de 91 écrans appelé depuis 81 blocs : plus de `BOT_TABLE_ROWS_MAX` lignes, refus sans boucle.
    let mut sub = fan(1000, |end| buttons(&[Some(end), Some(end)]));
    sub.push(block(1092, BlockKind::SubEnd { exit: 0 }));
    let mut main = fan(1, |team| BlockKind::GoTo { flow: f(9), exits: vec![Some(b(team))] });
    main.push(block(93, BlockKind::Team));
    let graph =
        Graph::new(vec![flow(1, FlowKind::Default, main), flow(9, FlowKind::Sub { exits: vec![name("Fin")] }, sub)])
            .unwrap();
    assert_eq!(compile(&graph), Err(domain::bot::graph::TableError::TooLarge));
    // Borne exacte : la table de l'exemple tient en ses lignes, pas en une de moins.
    let graph = sample();
    let rows: usize = compile(&graph).unwrap().iter().map(|e| e.rows.len()).sum();
    assert_eq!(compile_within(&graph, rows), compile(&graph));
    assert_eq!(compile_within(&graph, rows - 1), Err(domain::bot::graph::TableError::TooLarge));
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

/// Plus longue suite de boutons « en avant » (tout sauf « C'est réglé » et « Retour au début ») depuis `screen`.
#[cfg(test)]
fn longest(rows: &[domain::bot::graph::Row], screen: Screen, budget: usize) -> usize {
    assert!(budget > 0, "marche en avant sans fin");
    let Some(row) = rows.iter().find(|r| r.screen == screen) else { return 0 };
    row.taps
        .iter()
        .filter(|(t, _)| !matches!(t, Tap::Solved | Tap::Restart))
        .map(|(_, a)| 1 + longest(rows, a.screen, budget - 1))
        .max()
        .unwrap_or(0)
}

proptest! {
    /// Pour tout graphe bien formé obtenu par des gestes : table conforme au moteur, « Écrire à l'équipe » mène au
    /// formulaire depuis tout écran du bot, le formulaire n'a aucun bouton, toute marche en avant finit en
    /// `BOT_PATH_SCREENS_MAX` boutons au plus.
    #[test]
    fn ac_p5_t1_graph_table_human_exit(ops in proptest::collection::vec(any_op(), 0..25)) {
        let mut draft = GraphDraft::new(sample(), 0, 100, 10).unwrap();
        for op in ops {
            if let Ok((next, _)) = draft.decide(op) {
                draft = next;
            }
        }
        let graph = draft.graph();
        agrees(graph);
        for entry in compile(graph).unwrap() {
            for row in &entry.rows {
                let team = row.taps.iter().find(|(t, _)| *t == Tap::WriteTeam);
                let exit = matches!(team, Some((_, Arrival { screen: Screen::Team(_), .. })));
                let form = matches!(row.screen, Screen::Team(_));
                prop_assert_eq!(form, !exit);
                prop_assert!(!form || row.taps.is_empty());
            }
            prop_assert!(longest(&entry.rows, entry.first.screen, limits::BOT_PATH_SCREENS_MAX + 1) <= limits::BOT_PATH_SCREENS_MAX);
        }
    }
}
