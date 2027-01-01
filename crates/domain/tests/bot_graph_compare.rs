//! P5-T1e7 : comparaison de deux graphes du bot (BOT §6 et §16), en codes et identifiants seulement. Textes inventés.

use domain::bot::graph::Filing;
use domain::bot::graph::{
    AnswerKind, AnswerName, Block, BlockId, BlockKind, Button, Channel, Flow, FlowId, FlowKind, Graph, GraphChange,
    GraphDraft, GraphOp, Skip, TextOf, Trigger, became, compare,
};
use domain::bot::{Label, Message, Texts};
use domain::{Locale, ResponseId, TagId};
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
fn ar() -> Locale {
    Locale::parse("ar").unwrap()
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
fn text(t: &str) -> Texts<Message> {
    Texts::new(vec![(fr(), Message::parse(t).unwrap())]).unwrap()
}

#[cfg(test)]
fn label(t: &str) -> Texts<Label> {
    Texts::new(vec![(fr(), name(t))]).unwrap()
}

#[cfg(test)]
fn block(n: u32, kind: BlockKind) -> Block {
    Block { id: b(n), kind }
}

#[cfg(test)]
fn buttons(targets: &[Option<u32>]) -> BlockKind {
    BlockKind::Buttons {
        text: text("Que voulez-vous ?"),
        buttons: targets.iter().map(|t| Button { label: label("Choix"), next: t.map(b) }).collect(),
    }
}

#[cfg(test)]
fn answer(n: u32) -> BlockKind {
    BlockKind::Answer(ResponseId::parse(&format!("0193b5f0-0000-7000-8000-{n:012}")).unwrap())
}

#[cfg(test)]
fn site() -> FlowKind {
    FlowKind::Main(Trigger { channels: vec![Channel::Site], paths: vec![], locales: vec![] })
}

/// Parcours 1 (site) : Début 1 → Boutons 2 → (Réponse 3 | Équipe 4). Parcours 2 (défaut) : Début 5 → Message 6 → Équipe 7.
#[cfg(test)]
fn flows() -> Vec<Flow> {
    vec![
        Flow {
            id: f(1),
            name: name("Site"),
            kind: site(),
            blocks: vec![
                block(1, BlockKind::Start { next: Some(b(2)) }),
                block(2, buttons(&[Some(3), Some(4)])),
                block(3, answer(1)),
                block(4, BlockKind::Team),
            ],
        },
        Flow {
            id: f(2),
            name: name("Tout le reste"),
            kind: FlowKind::Default,
            blocks: vec![
                block(5, BlockKind::Start { next: Some(b(6)) }),
                block(6, BlockKind::Message { text: text("Bonjour."), next: Some(b(7)) }),
                block(7, BlockKind::Team),
            ],
        },
    ]
}

#[cfg(test)]
fn changed(edit: impl Fn(&mut Vec<Flow>)) -> Vec<GraphChange> {
    let before = Graph::new(flows()).unwrap();
    let mut after = flows();
    edit(&mut after);
    compare(&before, &Graph::new(after).unwrap())
}

#[cfg(test)]
fn kind_of(all: &mut [Flow], id: u32) -> &mut BlockKind {
    &mut all.iter_mut().flat_map(|f| f.blocks.iter_mut()).find(|x| x.id == b(id)).unwrap().kind
}

#[test]
#[cfg(test)]
fn ac_p5_t1_graph_compare_blocks() {
    assert_eq!(changed(|_| {}), []);
    // Texte d'un message dans une langue ajoutée, libellé d'un bouton, lien.
    assert_eq!(
        changed(|all| {
            *kind_of(all, 6) = BlockKind::Message {
                text: Texts::new(vec![
                    (fr(), Message::parse("Bonjour.").unwrap()),
                    (ar(), Message::parse("مرحبا.").unwrap()),
                ])
                .unwrap(),
                next: Some(b(7)),
            };
        }),
        [GraphChange::Text { block: b(6), at: TextOf::Block, locale: ar() }]
    );
    assert_eq!(
        changed(|all| {
            if let BlockKind::Buttons { buttons, .. } = kind_of(all, 2)
                && let Some(second) = buttons.get_mut(1)
            {
                second.label = label("Autre");
                second.next = Some(b(3));
            }
        }),
        [GraphChange::Links(b(2)), GraphChange::Text { block: b(2), at: TextOf::Button(1), locale: fr() },]
    );
    // Autre réponse ; autre sorte ; bloc ajouté et retiré.
    assert_eq!(changed(|all| *kind_of(all, 3) = answer(2)), [GraphChange::Kind(b(3))]);
    assert_eq!(
        changed(|all| *kind_of(all, 7) = BlockKind::Message { text: text("Fin."), next: None }),
        [GraphChange::Kind(b(7)), GraphChange::Links(b(7))]
    );
    assert_eq!(
        changed(|all| {
            *kind_of(all, 6) = BlockKind::Message { text: text("Bonjour."), next: Some(b(8)) };
            if let Some(second) = all.get_mut(1) {
                second.blocks.retain(|x| x.id != b(7));
                second.blocks.push(block(8, BlockKind::Team));
            }
        }),
        [GraphChange::Links(b(6)), GraphChange::BlockAdded(b(8)), GraphChange::BlockRemoved(b(7))]
    );
    // Demande d'identifiant changée.
    let ask = |code: &str| question(code, Some(b(7)), None);
    let before = {
        let mut all = flows();
        *kind_of(&mut all, 6) = ask("numero");
        Graph::new(all).unwrap()
    };
    let mut all = flows();
    *kind_of(&mut all, 6) = ask("autre");
    assert_eq!(compare(&before, &Graph::new(all).unwrap()), [GraphChange::Kind(b(6))]);
}

#[test]
#[cfg(test)]
fn ac_p5_t1_graph_compare_flows() {
    // Priorité : un parcours à déclencheur passe après un autre.
    let third = |all: &mut Vec<Flow>| {
        all.insert(
            1,
            Flow {
                id: f(3),
                name: name("Appli"),
                kind: FlowKind::Main(Trigger { channels: vec![Channel::App], paths: vec![], locales: vec![] }),
                blocks: vec![block(9, BlockKind::Start { next: Some(b(10)) }), block(10, BlockKind::Team)],
            },
        );
    };
    assert_eq!(changed(third), [GraphChange::FlowAdded(f(3))]);
    let before = {
        let mut all = flows();
        third(&mut all);
        Graph::new(all).unwrap()
    };
    let mut swapped = flows();
    third(&mut swapped);
    swapped.swap(0, 1);
    assert_eq!(
        compare(&before, &Graph::new(swapped).unwrap()),
        [GraphChange::FlowMoved(f(3)), GraphChange::FlowMoved(f(1))]
    );
    assert_eq!(compare(&before, &Graph::new(flows()).unwrap()), [GraphChange::FlowRemoved(f(3))]);
    // Nom, déclencheur, ordre des blocs.
    assert_eq!(
        changed(|all| {
            if let Some(first) = all.first_mut() {
                first.name = name("Site web");
                first.kind =
                    FlowKind::Main(Trigger { channels: vec![Channel::Site], paths: vec![], locales: vec![fr()] });
                first.blocks.swap(2, 3);
            }
        }),
        [GraphChange::FlowName(f(1)), GraphChange::FlowKind(f(1)), GraphChange::BlockOrder(f(1))]
    );
}

#[cfg(test)]
fn tag(n: u32) -> TagId {
    TagId::parse(&format!("0193b5f0-0000-7000-8000-0000000000b{n}")).unwrap()
}

#[cfg(test)]
fn sub(exits: &[&str]) -> FlowKind {
    FlowKind::Sub { exits: exits.iter().map(|e| name(e)).collect() }
}

/// `flows()` plus : Message 6 → Marquer 8 → Aller à 9 (sous-parcours 3) → Équipe 7 ; sous-parcours 3 : Début 10 →
/// Fin 11 (sortie 0).
#[cfg(test)]
fn with_sub() -> Vec<Flow> {
    let mut all = flows();
    *kind_of(&mut all, 6) = BlockKind::Message { text: text("Bonjour."), next: Some(b(8)) };
    if let Some(default) = all.get_mut(1) {
        default.blocks.push(block(8, BlockKind::Mark { set: Filing::Tag(tag(1)), next: Some(b(9)) }));
        default.blocks.push(block(9, BlockKind::GoTo { flow: f(3), exits: vec![Some(b(7))] }));
    }
    all.push(Flow {
        id: f(3),
        name: name("Identifiant"),
        kind: sub(&["Fini"]),
        blocks: vec![block(10, BlockKind::Start { next: Some(b(11)) }), block(11, BlockKind::SubEnd { exit: 0 })],
    });
    all
}

#[test]
#[cfg(test)]
fn ac_p5_t1_graph_compare_sub_flows() {
    let before = Graph::new(with_sub()).unwrap();
    let after = |edit: &dyn Fn(&mut Vec<Flow>)| {
        let mut all = with_sub();
        edit(&mut all);
        compare(&before, &Graph::new(all).unwrap())
    };
    assert_eq!(after(&|_| {}), []);
    // Autre étiquette ; sortie renommée ; deux sorties : l'appel et la fin changent avec.
    assert_eq!(
        after(&|all| *kind_of(all, 8) = BlockKind::Mark { set: Filing::Tag(tag(2)), next: Some(b(9)) }),
        [GraphChange::Kind(b(8))]
    );
    assert_eq!(
        after(&|all| if let Some(s) = all.get_mut(2) {
            s.kind = sub(&["Terminé"]);
        }),
        [GraphChange::FlowKind(f(3))]
    );
    assert_eq!(
        after(&|all| {
            *kind_of(all, 9) = BlockKind::GoTo { flow: f(3), exits: vec![Some(b(7)), Some(b(7))] };
            *kind_of(all, 11) = BlockKind::SubEnd { exit: 1 };
            if let Some(s) = all.get_mut(2) {
                s.kind = sub(&["Fini", "Abandon"]);
            }
        }),
        [GraphChange::Links(b(9)), GraphChange::FlowKind(f(3)), GraphChange::Kind(b(11))]
    );
    // Appel d'un autre sous-parcours.
    assert_eq!(
        after(&|all| {
            *kind_of(all, 9) = BlockKind::GoTo { flow: f(4), exits: vec![Some(b(7))] };
            all.push(Flow {
                id: f(4),
                name: name("Autre"),
                kind: sub(&["Fini"]),
                blocks: vec![
                    block(12, BlockKind::Start { next: Some(b(13)) }),
                    block(13, BlockKind::SubEnd { exit: 0 }),
                ],
            });
        }),
        [GraphChange::Kind(b(9)), GraphChange::FlowAdded(f(4))]
    );
    // Un bouton de plus : liens seulement, pas de libellé.
    assert_eq!(after(&|all| *kind_of(all, 2) = buttons(&[Some(3), Some(4), Some(4)])), [GraphChange::Links(b(2))]);
}

#[cfg(test)]
fn any_kind() -> impl Strategy<Value = BlockKind> {
    let id = || prop_oneof![1u32..12, 20u32..26];
    let target = || proptest::option::of(id());
    (0usize..8, target(), proptest::collection::vec(target(), 1..4), any::<bool>(), 1u32..3).prop_map(
        |(k, x, list, flag, r)| match k {
            0 => BlockKind::Message {
                text: if flag {
                    Texts::new(vec![(fr(), Message::parse("Oui.").unwrap()), (ar(), Message::parse("نعم.").unwrap())])
                        .unwrap()
                } else {
                    text("Non.")
                },
                next: x.map(b),
            },
            1 => BlockKind::Team,
            2 => BlockKind::Buttons {
                text: text("Que voulez-vous ?"),
                buttons: list
                    .iter()
                    .enumerate()
                    .map(|(i, t)| Button {
                        label: label(if flag && i == 0 { "Autre" } else { "Choix" }),
                        next: t.map(b),
                    })
                    .collect(),
            },
            3 => answer(r),
            4 => {
                let mut kind =
                    question(&format!("Réponse {x:?} {r}"), x.map(b), list.first().copied().flatten().map(b));
                if let BlockKind::Question { answer, text: own, fallback, skipped, .. } = &mut kind {
                    if flag {
                        (*answer, *skipped) = (AnswerKind::Date, Skip::Never);
                    }
                    (*own, *fallback) = (text("Oui."), label(if r == 1 { "Choix" } else { "Autre" }));
                }
                kind
            }
            5 => BlockKind::Mark { set: Filing::Tag(tag(r)), next: x.map(b) },
            6 => BlockKind::GoTo { flow: f(2 + r), exits: list.iter().map(|t| t.map(b)).collect() },
            _ => BlockKind::SubEnd { exit: list.len() - 1 },
        },
    )
}

#[cfg(test)]
fn any_op() -> impl Strategy<Value = GraphOp> {
    let id = || prop_oneof![1u32..12, 20u32..26];
    let flow = || (1u32..6).prop_map(f);
    let kind = || {
        prop_oneof![
            Just(site()),
            Just(FlowKind::Main(Trigger { channels: vec![Channel::App], paths: vec![], locales: vec![] })),
            Just(FlowKind::Default),
            Just(sub(&["Fini"])),
            Just(sub(&["Fini", "Abandon"])),
        ]
    };
    let title = || prop_oneof![Just(name("Un")), Just(name("Deux"))];
    prop_oneof![
        (flow(), any_kind()).prop_map(|(flow, kind)| GraphOp::NewBlock { flow, kind }),
        (id(), any_kind()).prop_map(|(n, kind)| GraphOp::SetBlock { id: b(n), kind }),
        (id(), 0usize..3, proptest::option::of(id())).prop_map(|(n, e, t)| GraphOp::Link {
            from: b(n),
            exit: e,
            to: t.map(b)
        }),
        id().prop_map(|n| GraphOp::RemoveBlock { id: b(n) }),
        (title(), kind()).prop_map(|(name, kind)| GraphOp::NewFlow { name, kind }),
        (flow(), title(), kind()).prop_map(|(id, name, kind)| GraphOp::SetFlow { id, name, kind }),
        flow().prop_map(|id| GraphOp::RemoveFlow { id }),
        (flow(), 0usize..4).prop_map(|(id, to)| GraphOp::MoveFlow { id, to }),
    ]
}

/// Un geste de l'éditeur, ou une retouche du bloc de ce numéro qui garde sa sorte et ses liens : autre texte du bloc,
/// libellé du premier bouton échangé.
#[cfg(test)]
#[derive(Debug, Clone)]
enum Gesture {
    Op(GraphOp),
    Retouch(u32),
}

#[cfg(test)]
fn any_gesture() -> impl Strategy<Value = Gesture> {
    prop_oneof![3 => any_op().prop_map(Gesture::Op), 1 => (1u32..12).prop_map(Gesture::Retouch)]
}

#[cfg(test)]
fn retouched(kind: &BlockKind) -> Option<BlockKind> {
    let swap = |t: &Texts<Message>| if t == &text("Non.") { text("Oui.") } else { text("Non.") };
    match kind {
        BlockKind::Message { text, next } => Some(BlockKind::Message { text: swap(text), next: *next }),
        BlockKind::Buttons { text, buttons } => {
            let mut buttons = buttons.clone();
            if let Some(first) = buttons.first_mut() {
                first.label = if first.label == label("Choix") { label("Autre") } else { label("Choix") };
            }
            Some(BlockKind::Buttons { text: swap(text), buttons })
        }
        _ => None,
    }
}

#[cfg(test)]
fn grown(draft: GraphDraft, gestures: Vec<Gesture>) -> GraphDraft {
    let mut draft = draft;
    for gesture in gestures {
        let op = match gesture {
            Gesture::Op(op) => op,
            Gesture::Retouch(n) => {
                let found = draft.graph().flows().iter().flat_map(|fl| &fl.blocks).find(|bl| bl.id == b(n));
                match found.and_then(|bl| retouched(&bl.kind)) {
                    Some(kind) => GraphOp::SetBlock { id: b(n), kind },
                    None => continue,
                }
            }
        };
        if let Ok((next, _)) = draft.decide(op) {
            draft = next;
        }
    }
    draft
}

proptest! {
    /// Pour un graphe obtenu par des gestes et un second obtenu par d'autres gestes à partir du premier : aucun écart si et seulement s'ils sont égaux ; chaque
    /// écart nomme un parcours ou un bloc de l'un des deux graphes ; comparer un graphe à lui-même ne donne rien.
    #[test]
    fn ac_p5_t1_graph_compare_empty_iff_equal(
        first in proptest::collection::vec(any_gesture(), 0..25),
        second in proptest::collection::vec(any_gesture(), 0..25),
    ) {
        let x = grown(GraphDraft::new(Graph::new(with_sub()).unwrap(), 0, 20, 4).unwrap(), first);
        let y = grown(x.clone(), second);
        let (x, y) = (x.graph().clone(), y.graph().clone());
        prop_assert!(compare(&x, &x).is_empty());
        let changes = compare(&x, &y);
        prop_assert_eq!(changes.is_empty(), x == y);
        let flow_in = |g: &Graph, id: FlowId| g.flows().iter().any(|fl| fl.id == id);
        // Parcours qui porte le bloc : un bloc passé d'un parcours à l'autre compte comme retiré puis ajouté.
        let home = |g: &Graph, id: BlockId| g.flows().iter().find(|fl| fl.blocks.iter().any(|bl| bl.id == id)).map(|fl| fl.id);
        for change in changes {
            let known = match change {
                GraphChange::FlowAdded(id) | GraphChange::FlowMoved(id) | GraphChange::FlowName(id)
                | GraphChange::FlowKind(id) | GraphChange::BlockOrder(id) => flow_in(&y, id),
                GraphChange::FlowRemoved(id) => flow_in(&x, id) && !flow_in(&y, id),
                GraphChange::BlockRemoved(id) => home(&x, id).is_some() && home(&x, id) != home(&y, id),
                GraphChange::BlockAdded(id) => home(&y, id).is_some() && home(&x, id) != home(&y, id),
                GraphChange::Kind(id) | GraphChange::Links(id)
                | GraphChange::Text { block: id, .. } => home(&x, id).is_some() && home(&x, id) == home(&y, id),
            };
            prop_assert!(known, "{change:?}");
        }
    }
}

/// Un bloc Boutons par libellé, chacun vers l'équipe, à la place du bloc 2.
#[cfg(test)]
fn menu(labels: &[&str]) -> Graph {
    let mut all = flows();
    let buttons = labels.iter().map(|said| Button { label: label(said), next: Some(b(4)) }).collect();
    *kind_of(&mut all, 2) = BlockKind::Buttons { text: text("Que voulez-vous ?"), buttons };
    Graph::new(all).unwrap()
}

/// Un bouton retiré ou ajouté au milieu ne fait pas passer les suivants pour changés ; un libellé vraiment réécrit garde
/// son écart, au rang qu'il a dans le premier graphe.
#[test]
fn ac_p5_t18_removed_button_is_one_change() {
    let said = |rank| GraphChange::Text { block: b(2), at: TextOf::Button(rank), locale: fr() };
    let links = GraphChange::Links(b(2));
    let (all, less) = (menu(&["Compte", "Horaires", "Son", "Autre"]), menu(&["Compte", "Son", "Autre"]));
    assert_eq!(compare(&all, &less), [links]);
    assert_eq!(compare(&less, &all), [links]);
    assert_eq!(compare(&all, &menu(&["Compte", "Son", "Reste"])), [links, said(3)]);
    assert_eq!(compare(&less, &menu(&["Compte", "Neuf", "Audio", "Autre"])), [links, said(1)]);
    // Autant de boutons : rang par rang.
    assert_eq!(compare(&less, &menu(&["Son", "Compte", "Autre"])), [said(0), said(1)]);
}

#[test]
fn ac_p5_t18_each_button_is_found_again() {
    let buttons = |letters: &str| -> Vec<Button> {
        letters.chars().map(|letter| Button { label: label(&letter.to_string()), next: Some(b(3)) }).collect()
    };
    for (old, new, wanted) in [
        ("ab", "xy", vec![0, 1]),
        ("ab", "xab", vec![1, 2]),
        ("ab", "axb", vec![0, 2]),
        // Un bloc d'une autre sorte n'a pas de bouton.
        ("ab", "", vec![0, 1]),
        ("abc", "bc", vec![2, 0, 1]),
        ("abc", "ac", vec![0, 3, 1]),
        ("abc", "xy", vec![0, 1, 4]),
        ("aqb", "azwb", vec![0, 1, 3]),
        ("abcz", "acy", vec![0, 4, 1, 2]),
        // Deux du même nom : le premier reste le premier.
        ("aab", "ab", vec![0, 3, 1]),
        // Déplacé : on garde ce qui en retrouve le plus.
        ("ab", "bax", vec![3, 0]),
        ("abc", "cxab", vec![2, 3, 6]),
        ("ab", "baa", vec![3, 0]),
        ("axb", "bayz", vec![4, 5, 0]),
        ("aa", "bac", vec![0, 1]),
    ] {
        assert_eq!(became(&buttons(old), &buttons(new)), wanted, "{old} > {new}");
    }
}
