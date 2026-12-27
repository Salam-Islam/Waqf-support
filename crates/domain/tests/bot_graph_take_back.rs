//! P5-T6 : « Annuler ce changement ». Un bloc ou un parcours redevient ce qu'il est en ligne, en un seul geste. Textes inventés.

use domain::Locale;
use domain::bot::graph::{
    Block, BlockId, BlockKind, Button, Flow, FlowId, FlowKind, Graph, GraphChange, GraphDraft, GraphOp, Part,
    can_take_back, compare, take_back,
};
use domain::bot::{Label, Message, Texts};

#[cfg(test)]
fn id(n: u32) -> BlockId {
    BlockId::new(n).unwrap()
}

#[cfg(test)]
fn label(t: &str) -> Label {
    Label::parse(t).unwrap()
}

#[cfg(test)]
fn say(t: &str, next: Option<u32>) -> BlockKind {
    let text = Texts::new(vec![(Locale::parse("fr").unwrap(), Message::parse(t).unwrap())]).unwrap();
    BlockKind::Message { text, next: next.map(id) }
}

#[cfg(test)]
fn buttons(names: &[(&str, u32)]) -> BlockKind {
    let label = |t| Texts::new(vec![(Locale::parse("fr").unwrap(), label(t))]).unwrap();
    let buttons = names.iter().map(|(t, n)| Button { label: label(t), next: Some(id(*n)) }).collect();
    let BlockKind::Message { text, .. } = say("Un choix ?", None) else { unreachable!() };
    BlockKind::Buttons { text, buttons }
}

/// Début (1), choix (2) vers « Salut » (3) puis « Suite » (4) puis l'équipe (5), ou droit à l'équipe.
#[cfg(test)]
fn live() -> GraphDraft {
    let kinds = [
        BlockKind::Start { next: Some(id(2)) },
        buttons(&[("Aide", 3), ("Équipe", 5)]),
        say("Salut", Some(4)),
        say("Suite", Some(5)),
        BlockKind::Team,
    ];
    let blocks = (1..).zip(kinds).map(|(n, kind)| Block { id: id(n), kind }).collect();
    let flow = Flow { id: FlowId::new(1).unwrap(), name: label("Accueil"), kind: FlowKind::Default, blocks };
    let sub = |t| GraphOp::NewFlow { name: label(t), kind: FlowKind::Sub { exits: vec![label("Fin")] } };
    let draft = GraphDraft::new(Graph::new(vec![flow]).unwrap(), 0, 6, 2).unwrap();
    after(&draft, [sub("Un"), sub("Deux")])
}

#[cfg(test)]
fn after(draft: &GraphDraft, ops: impl IntoIterator<Item = GraphOp>) -> GraphDraft {
    ops.into_iter().fold(draft.clone(), |draft, op| draft.decide(op).unwrap().0)
}

/// Texte, sorte et suites d'un bloc, bloc inséré, retiré, contourné : la ligne s'annule et tout est comme en ligne.
#[test]
fn ac_p5_t6_one_change_goes_back_to_what_is_live() {
    let live = live();
    let flow = |n| FlowId::new(n).unwrap();
    let sub = FlowKind::Sub { exits: vec![label("Autre fin")] };
    let cases = [
        (Part::Block(id(3)), vec![GraphOp::SetBlock { id: id(3), kind: say("Bonjour", None) }], "set_block"),
        (Part::Block(id(2)), vec![GraphOp::SetBlock { id: id(2), kind: say("Plus de choix", Some(3)) }], "set_block"),
        (
            Part::Block(id(8)),
            vec![GraphOp::InsertBlock { from: id(3), exit: 0, kind: say("Au milieu", None) }],
            "remove_block",
        ),
        (Part::Block(id(4)), vec![GraphOp::RemoveBlock { id: id(4) }], "restore_block"),
        (Part::Block(id(4)), vec![GraphOp::BypassBlock { id: id(4), to: Some(id(5)) }], "restore_block"),
        (Part::Flow(flow(2)), vec![GraphOp::RemoveFlow { id: flow(2) }], "restore_flow"),
        (Part::Flow(flow(4)), vec![GraphOp::NewFlow { name: label("Trois"), kind: sub.clone() }], "remove_flow"),
        (Part::Flow(flow(3)), vec![GraphOp::MoveFlow { id: flow(3), to: 0 }], "move_flow"),
        (
            Part::Flow(flow(2)),
            vec![
                GraphOp::SetFlow {
                    id: flow(2),
                    name: label("Autre"),
                    kind: FlowKind::Sub { exits: vec![label("Fin")] },
                },
                GraphOp::MoveFlow { id: flow(2), to: 2 },
            ],
            "set_flow",
        ),
    ];
    for (part, ops, code) in cases {
        let draft = after(&live, ops.clone());
        assert_ne!(draft.graph(), live.graph(), "{ops:?}");
        let (back, said) = take_back(live.graph(), &draft, part).unwrap_or_else(|| panic!("{ops:?}"));
        assert_eq!(compare(live.graph(), back.graph()), [], "{ops:?}");
        assert_eq!((said.code(), back.revision()), (code, draft.revision() + 1), "{ops:?}");
        // Un numéro donné ne ressert jamais.
        assert_eq!((back.next_block(), back.next_flow()), (draft.next_block(), draft.next_flow()), "{ops:?}");
        assert_eq!(take_back(live.graph(), &back, part), None, "plus rien à annuler");
    }
}

/// Les autres changements restent, même sur les blocs voisins.
#[test]
fn ac_p5_t6_other_changes_are_left_alone() {
    let live = live();
    // La sortie a été reliée ailleurs depuis le retrait : elle y reste.
    let ops = [
        GraphOp::BypassBlock { id: id(3), to: Some(id(4)) },
        GraphOp::NewBlock { flow: FlowId::new(1).unwrap(), kind: say("Ailleurs", Some(4)) },
        GraphOp::Link { from: id(2), exit: 0, to: Some(id(8)) },
        GraphOp::SetBlock { id: id(4), kind: say("Autre suite", Some(5)) },
    ];
    let (back, _) = take_back(live.graph(), &after(&live, ops), Part::Block(id(3))).unwrap();
    let kind = |draft: &GraphDraft, n: u32| {
        draft.graph().flows().iter().flat_map(|f| &f.blocks).find(|b| b.id == id(n)).map(|b| b.kind.clone())
    };
    assert_eq!(kind(&back, 3), Some(say("Salut", Some(4))));
    assert_eq!(kind(&back, 4), Some(say("Autre suite", Some(5))));
    assert_eq!(kind(&back, 2), Some(buttons(&[("Aide", 8), ("Équipe", 5)])));
    // Un bouton de plus : les rangs ne se répondent plus, rien n'est relié à la place de la personne.
    let three = buttons(&[("Nouveau", 5), ("Aide", 4), ("Équipe", 5)]);
    let ops =
        [GraphOp::BypassBlock { id: id(3), to: Some(id(4)) }, GraphOp::SetBlock { id: id(2), kind: three.clone() }];
    let (back, _) = take_back(live.graph(), &after(&live, ops), Part::Block(id(3))).unwrap();
    assert_eq!(kind(&back, 2), Some(three));
}

/// Une suite vers un bloc encore retiré attend le retour de ce bloc ; ce qui n'a pas changé ne s'annule pas.
#[test]
fn ac_p5_t6_change_that_depends_on_another_waits() {
    let live = live();
    let draft =
        after(&live, [GraphOp::RemoveBlock { id: id(4) }, GraphOp::SetBlock { id: id(3), kind: say("Bonjour", None) }]);
    assert_eq!(take_back(live.graph(), &draft, Part::Block(id(3))), None);
    let (draft, _) = take_back(live.graph(), &draft, Part::Block(id(4))).unwrap();
    let (draft, _) = take_back(live.graph(), &draft, Part::Block(id(3))).unwrap();
    assert_eq!(draft.graph(), live.graph());
    for part in [
        Part::Block(id(2)),
        Part::Block(id(99)),
        Part::Flow(FlowId::new(1).unwrap()),
        Part::Flow(FlowId::new(99).unwrap()),
    ] {
        assert_eq!(take_back(live.graph(), &draft, part), None, "{part:?}");
    }
}

#[cfg(test)]
fn exits(draft: &GraphDraft, n: u32) -> Vec<Option<BlockId>> {
    draft.graph().flows().iter().flat_map(|f| &f.blocks).find(|b| b.id == id(n)).unwrap().kind.exits()
}

/// Deux blocs ajoutés, ou retirés, à la suite : dans les deux ordres, le chemin reste fermé et tout finit comme en ligne.
#[test]
fn ac_p5_t6_neighbours_go_back_in_any_order() {
    let live = live();
    let insert = |from| GraphOp::InsertBlock { from: id(from), exit: 0, kind: say("Ajout", None) };
    let added = after(&live, [insert(3), insert(8)]);
    let take = |draft: &GraphDraft, n| take_back(live.graph(), draft, Part::Block(id(n))).unwrap().0;
    let first = take(&added, 8);
    assert_eq!((exits(&first, 3), exits(&first, 9)), (vec![Some(id(9))], vec![Some(id(4))]));
    let second = take(&added, 9);
    assert_eq!((exits(&second, 3), exits(&second, 8)), (vec![Some(id(8))], vec![Some(id(4))]));
    assert_eq!((take(&first, 9).graph(), take(&second, 8).graph()), (live.graph(), live.graph()));

    let bypass = |n, to| GraphOp::BypassBlock { id: id(n), to: Some(id(to)) };
    let gone = after(&live, [bypass(3, 4), bypass(4, 5)]);
    assert_eq!(exits(&gone, 2), [Some(id(5)), Some(id(5))]);
    // 3 menait à 4 : 4 revient d'abord.
    assert_eq!(take_back(live.graph(), &gone, Part::Block(id(3))), None);
    let back = take(&take(&gone, 4), 3);
    let left = compare(live.graph(), back.graph());
    // L'ordre dans la liste ne se voit pas.
    assert!(left.iter().all(|c| matches!(c, GraphChange::BlockOrder(_))), "{left:?}");
}

/// Un bloc ajouté s'en va : ce qui y menait retrouve sa cible en ligne, ou suit le chemin si elle n'est plus là ou si les boutons
/// ont changé ; un bloc à plusieurs suites n'en choisit aucune.
#[test]
fn ac_p5_t6_added_block_leaves_its_links_where_they_belong() {
    let live = live();
    let insert = |kind| GraphOp::InsertBlock { from: id(3), exit: 0, kind };
    let link = |from, exit, to: u32| GraphOp::Link { from: id(from), exit, to: Some(id(to)) };
    let take = |draft: &GraphDraft| take_back(live.graph(), draft, Part::Block(id(8))).unwrap().0;
    // Sa suite a changé : la cible en ligne gagne.
    let moved = after(&live, [insert(say("Ajout", None)), link(8, 0, 5)]);
    assert_eq!(exits(&take(&moved), 3), [Some(id(4))]);
    // La cible en ligne a été retirée depuis.
    let gone = after(&moved, [GraphOp::RemoveBlock { id: id(4) }]);
    assert_eq!(exits(&take(&gone), 3), [Some(id(5))]);
    let three = buttons(&[("Nouveau", 8), ("Aide", 3), ("Équipe", 5)]);
    let more = after(&live, [insert(say("Ajout", None)), GraphOp::SetBlock { id: id(2), kind: three }]);
    assert_eq!(exits(&take(&more), 2), [Some(id(4)), Some(id(3)), Some(id(5))]);
    let choice = after(
        &live,
        [
            GraphOp::NewBlock { flow: FlowId::new(1).unwrap(), kind: buttons(&[("Un", 4), ("Deux", 5)]) },
            GraphOp::SetBlock { id: id(2), kind: buttons(&[("Nouveau", 8), ("Aide", 3), ("Équipe", 5)]) },
        ],
    );
    assert_eq!(exits(&take(&choice), 2), [None, Some(id(3)), Some(id(5))]);
    // Une sortie libre en ligne le redevient.
    let free = after(&live, [GraphOp::Link { from: id(3), exit: 0, to: None }]);
    let filled = after(&free, [insert(say("Ajout", None)), link(8, 0, 5)]);
    assert_eq!(exits(&take_back(free.graph(), &filled, Part::Block(id(8))).unwrap().0, 3), [None]);
}

/// Pas de bouton là où le geste serait toujours refusé.
#[test]
fn ac_p5_t6_no_offer_that_is_always_refused() {
    let live = live();
    let flow = |n| FlowId::new(n).unwrap();
    let can = |draft: &GraphDraft, part| can_take_back(live.graph(), draft.graph(), part);
    let sub = |t, exits: &[&str]| (label(t), FlowKind::Sub { exits: exits.iter().map(|e| label(e)).collect() });
    // Les blocs d'un parcours retiré ou ajouté suivent le parcours. Le Début du parcours 2 est le bloc 6.
    let gone = after(&live, [GraphOp::RemoveFlow { id: flow(2) }]);
    assert_eq!((can(&gone, Part::Flow(flow(2))), can(&gone, Part::Block(id(6)))), (true, false));
    let (name, kind) = sub("Trois", &["Fin"]);
    let new = after(&live, [GraphOp::NewFlow { name, kind }]);
    assert_eq!((can(&new, Part::Flow(flow(4))), can(&new, Part::Block(id(8)))), (true, false));
    let edited = after(
        &live,
        [GraphOp::InsertBlock { from: id(3), exit: 0, kind: say("Ajout", None) }, GraphOp::RemoveBlock { id: id(4) }],
    );
    for part in [Part::Block(id(2)), Part::Block(id(4)), Part::Block(id(8)), Part::Flow(flow(1)), Part::Flow(flow(2))] {
        assert!(can(&edited, part), "{part:?}");
    }
    assert!(!can(&edited, Part::Block(id(99))) && !can(&edited, Part::Flow(flow(99))));
    // Un import a changé le nombre de sorties, ou déplacé un bloc dans un autre parcours.
    let more = after(&live, [GraphOp::NewExit { flow: flow(2), name: label("Autre") }]);
    assert!(!can(&more, Part::Flow(flow(2))));
    let mut flows = live.graph().flows().to_vec();
    let start = flows[1].blocks[0].id;
    let (a, b) = (flows[1].blocks.clone(), flows[2].blocks.clone());
    (flows[1].blocks, flows[2].blocks) = (b, a);
    let swapped = GraphDraft::new(Graph::new(flows).unwrap(), 9, 8, 4).unwrap();
    assert!(!can(&swapped, Part::Block(start)));
}
