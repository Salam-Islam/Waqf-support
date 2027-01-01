//! P5-T3b4b2 : annuler un écart remet la valeur de la version en ligne. Textes inventés.

use domain::Locale;
use domain::bot::graph::{
    Block, BlockId, BlockKind, Button, Flow, FlowId, FlowKind, Graph, GraphChange, GraphDraft, GraphOp, TextOf,
    compare, undo,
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
fn message(t: &str) -> Texts<Message> {
    Texts::new(vec![(Locale::parse("fr").unwrap(), Message::parse(t).unwrap())]).unwrap()
}

/// Un bloc Boutons vers un message (3) et l'équipe (4) ; `first` est le libellé du premier bouton.
#[cfg(test)]
fn buttons(first: &str) -> BlockKind {
    let button =
        |t, n| Button { label: Texts::new(vec![(Locale::parse("fr").unwrap(), label(t))]).unwrap(), next: Some(id(n)) };
    BlockKind::Buttons { text: message("Un choix ?"), buttons: vec![button(first, 3), button("Équipe", 4)] }
}

#[cfg(test)]
fn live() -> GraphDraft {
    let kinds = [
        BlockKind::Start { next: Some(id(2)) },
        buttons("Aide"),
        BlockKind::Message { text: message("Salut"), next: Some(id(4)) },
        BlockKind::Team,
    ];
    let blocks = (1..).zip(kinds).map(|(n, kind)| Block { id: id(n), kind }).collect();
    let flow = Flow { id: FlowId::new(1).unwrap(), name: label("Accueil"), kind: FlowKind::Default, blocks };
    GraphDraft::new(Graph::new(vec![flow]).unwrap(), 0, 5, 2).unwrap()
}

/// Chaque écart d'un geste s'annule jusqu'à retrouver exactement la version en ligne.
#[test]
fn ac_p5_t3_undo_returns_to_live_value() {
    let live = live();
    let flow = live.graph().flows()[0].id;
    let ops = [
        GraphOp::SetBlock { id: id(2), kind: buttons("Autre libellé") },
        GraphOp::NewBlock { flow, kind: BlockKind::Team },
        GraphOp::RemoveBlock { id: id(3) },
        GraphOp::SetBlock { id: id(3), kind: BlockKind::Message { text: message("Bonjour"), next: None } },
        GraphOp::Link { from: id(2), exit: 0, to: None },
        GraphOp::SetFlow { id: flow, name: label("Autre nom"), kind: live.graph().flows()[0].kind.clone() },
        GraphOp::NewFlow { name: label("Suite"), kind: FlowKind::Sub { exits: vec![label("Fin")] } },
    ];
    for op in ops {
        let mut draft = live.decide(op.clone()).unwrap().0;
        for _ in 0..4 {
            // Un lien vers un bloc retiré ne s'annule qu'après le retour du bloc : on prend le premier geste accepté.
            let changes = compare(live.graph(), draft.graph());
            let next = changes.iter().find_map(|c| draft.decide(undo(live.graph(), draft.graph(), *c)?).ok());
            let Some((after, _)) = next else { break };
            draft = after;
        }
        assert_eq!(draft.graph(), live.graph(), "{op:?}");
    }
    assert_eq!(undo(live.graph(), live.graph(), GraphChange::FlowAdded(FlowId::new(9).unwrap())), None);
}

/// Le geste rendu est exactement l'inverse du changement : bloc relié là où il l'était, parcours remis à son rang, un
/// seul texte remplacé.
#[test]
fn ac_p5_t3_undo_is_the_exact_inverse() {
    let live = live();
    let sub = |t| GraphOp::NewFlow { name: label(t), kind: FlowKind::Sub { exits: vec![label("Fin")] } };
    let live = live.decide(sub("Un")).unwrap().0.decide(sub("Deux")).unwrap().0;
    let flow = |n| FlowId::new(n).unwrap();
    for (op, change) in [
        (GraphOp::RemoveBlock { id: id(3) }, GraphChange::BlockRemoved(id(3))),
        (GraphOp::RemoveFlow { id: flow(3) }, GraphChange::FlowRemoved(flow(3))),
        (GraphOp::MoveFlow { id: flow(3), to: 1 }, GraphChange::FlowMoved(flow(3))),
    ] {
        let (draft, inverse) = live.decide(op).unwrap();
        assert_eq!(undo(live.graph(), draft.graph(), change), Some(inverse));
    }
    assert_eq!(undo(live.graph(), live.graph(), GraphChange::BlockOrder(flow(1))), None);
}

/// Un texte s'annule seul : l'autre langue et les suites changées depuis restent ; une langue absente en ligne repart.
#[test]
fn ac_p5_t3_undo_restores_one_text_only() {
    let live = live();
    let (fr, en) = (Locale::parse("fr").unwrap(), Locale::parse("en").unwrap());
    let two = |t| Texts::new(vec![(fr, Message::parse(t).unwrap()), (en, Message::parse("Hi").unwrap())]).unwrap();
    let edit = |id, kind| live.decide(GraphOp::SetBlock { id, kind }).unwrap().0;
    let text = |block, locale| GraphChange::Text { block, at: TextOf::Block, locale };
    let draft = edit(id(3), BlockKind::Message { text: two("Bonjour"), next: None });
    let kind = BlockKind::Message { text: two("Salut"), next: None };
    assert_eq!(undo(live.graph(), draft.graph(), text(id(3), fr)), Some(GraphOp::SetBlock { id: id(3), kind }));
    let kind = BlockKind::Message { text: message("Bonjour"), next: None };
    assert_eq!(undo(live.graph(), draft.graph(), text(id(3), en)), Some(GraphOp::SetBlock { id: id(3), kind }));
    let BlockKind::Buttons { buttons: exits, .. } = buttons("Aide") else { panic!("boutons attendus") };
    let draft = edit(id(2), BlockKind::Buttons { text: message("Autre question ?"), buttons: exits });
    let back = GraphOp::SetBlock { id: id(2), kind: buttons("Aide") };
    assert_eq!(undo(live.graph(), draft.graph(), text(id(2), fr)), Some(back));
}

/// Le bloc remis ne se relie qu'aux sorties qui y menaient et sont encore libres : un lien refait depuis est gardé.
#[test]
fn ac_p5_t3_undo_keeps_exits_linked_since() {
    let live = live();
    let relink = |exit, to: Option<u32>| {
        let draft = live.decide(GraphOp::RemoveBlock { id: id(3) }).unwrap().0;
        let draft = draft.decide(GraphOp::Link { from: id(2), exit, to: to.map(id) }).unwrap().0;
        match undo(live.graph(), draft.graph(), GraphChange::BlockRemoved(id(3))) {
            Some(GraphOp::RestoreBlock { relink, .. }) => relink,
            other => panic!("restauration attendue : {other:?}"),
        }
    };
    assert_eq!(relink(0, Some(4)), []);
    // Sortie libérée depuis, mais qui menait à un autre bloc.
    assert_eq!(relink(1, None), [(id(2), 0)]);
}

/// Un parcours déplacé ou retiré retrouve son rang parmi ceux qui restent : l'écart visé disparaît toujours, même quand
/// d'autres parcours ont été ajoutés, retirés ou déplacés.
#[test]
fn ac_p5_t3_undo_flow_rank_among_shared() {
    let sub = |t| GraphOp::NewFlow { name: label(t), kind: FlowKind::Sub { exits: vec![label("Fin")] } };
    let run =
        |from: &GraphDraft, ops: &[GraphOp]| ops.iter().fold(from.clone(), |d, op| d.decide(op.clone()).unwrap().0);
    let flow = |n| FlowId::new(n).unwrap();
    let live = run(&live(), &[sub("Un"), sub("Deux"), sub("Trois")]);
    let moves = |id, to| GraphOp::MoveFlow { id: flow(id), to };
    for ops in [
        vec![sub("Neuf"), moves(5, 1), moves(3, 2)],
        vec![GraphOp::RemoveFlow { id: flow(2) }, moves(4, 1)],
        vec![GraphOp::RemoveFlow { id: flow(2) }, GraphOp::RemoveFlow { id: flow(3) }],
        vec![moves(4, 1), moves(3, 2)],
    ] {
        let draft = run(&live, &ops);
        for change in compare(live.graph(), draft.graph()) {
            if matches!(change, GraphChange::FlowMoved(_) | GraphChange::FlowRemoved(_)) {
                let back = undo(live.graph(), draft.graph(), change).unwrap();
                let after = draft.decide(back).unwrap().0;
                assert!(!compare(live.graph(), after.graph()).contains(&change), "{change:?} après {ops:?}");
            }
        }
    }
}

/// Annuler des suites garde les textes corrigés depuis ; un bouton de plus oblige à reprendre tout le bloc.
#[test]
fn ac_p5_t3_undo_links_keeps_texts() {
    let live = live();
    let BlockKind::Buttons { text, buttons: mut list } = buttons("Corrigé") else { panic!("boutons attendus") };
    list[0].next = None;
    let edit = |buttons| {
        let kind = BlockKind::Buttons { text: text.clone(), buttons };
        live.decide(GraphOp::SetBlock { id: id(2), kind }).unwrap().0
    };
    let back = |draft: &GraphDraft| undo(live.graph(), draft.graph(), GraphChange::Links(id(2)));
    assert_eq!(back(&edit(list.clone())), Some(GraphOp::SetBlock { id: id(2), kind: buttons("Corrigé") }));
    list.push(list[1].clone());
    assert_eq!(back(&edit(list)), Some(GraphOp::SetBlock { id: id(2), kind: buttons("Aide") }));
}

/// Un bouton retiré devant : annuler le libellé d'un suivant touche ce bouton-là, pas celui qui a pris son rang, et
/// laisse le bouton retiré ; annuler la suite remet tout le bloc.
#[test]
fn ac_p5_t18_undo_finds_the_button_again() {
    let menu = |labels: &[&str]| {
        let said = |t: &&str| Texts::new(vec![(Locale::parse("fr").unwrap(), label(t))]).unwrap();
        let buttons = labels.iter().map(|t| Button { label: said(t), next: Some(id(4)) }).collect();
        BlockKind::Buttons { text: message("Un choix ?"), buttons }
    };
    let set = |draft: &GraphDraft, kind| draft.decide(GraphOp::SetBlock { id: id(2), kind }).unwrap().0;
    let live = set(&live(), menu(&["Compte", "Horaires", "Son", "Autre"]));
    let draft = set(&live, menu(&["Compte", "Audio", "Autre"]));
    // Deux libellés ont disparu, un est venu : le premier des deux est tenu pour réécrit, l'autre pour retiré.
    let changes = compare(live.graph(), draft.graph());
    let text =
        |rank| GraphChange::Text { block: id(2), at: TextOf::Button(rank), locale: Locale::parse("fr").unwrap() };
    assert_eq!(changes, [GraphChange::Links(id(2)), text(1)]);
    let back = |draft: &GraphDraft, change| undo(live.graph(), draft.graph(), change);
    let kind = menu(&["Compte", "Horaires", "Autre"]);
    assert_eq!(back(&draft, text(1)), Some(GraphOp::SetBlock { id: id(2), kind }));
    let draft = set(&live, menu(&["Horaires", "Son", "Reste"]));
    let kind = menu(&["Horaires", "Son", "Autre"]);
    assert_eq!(back(&draft, text(3)), Some(GraphOp::SetBlock { id: id(2), kind }));
    // Le bouton retiré n'a plus de libellé à reprendre.
    assert_eq!(back(&draft, text(0)), None);
    let whole = GraphOp::SetBlock { id: id(2), kind: menu(&["Compte", "Horaires", "Son", "Autre"]) };
    assert_eq!(back(&draft, GraphChange::Links(id(2))), Some(whole));
}

/// Entre un bouton retiré et un bouton réécrit qui se touchent, où mène chacun dit lequel est lequel : le libellé repris ne
/// va pas sur un bouton qui mène ailleurs.
#[test]
fn ac_p5_t18_undo_follows_where_a_button_leads() {
    let fr = Locale::parse("fr").unwrap();
    let menu = |list: &[(&str, u32)]| {
        let button =
            |(t, n): &(&str, u32)| Button { label: Texts::new(vec![(fr, label(t))]).unwrap(), next: Some(id(*n)) };
        BlockKind::Buttons { text: message("Un choix ?"), buttons: list.iter().map(button).collect() }
    };
    let set = |draft: &GraphDraft, kind| draft.decide(GraphOp::SetBlock { id: id(2), kind }).unwrap().0;
    let live = set(&live(), menu(&[("Compte", 4), ("Horaires", 4), ("Son", 3)]));
    let draft = set(&live, menu(&[("Compte", 4), ("Audio", 3)]));
    let text = GraphChange::Text { block: id(2), at: TextOf::Button(2), locale: fr };
    assert_eq!(compare(live.graph(), draft.graph()), [GraphChange::Links(id(2)), text]);
    let kind = menu(&[("Compte", 4), ("Son", 3)]);
    assert_eq!(undo(live.graph(), draft.graph(), text), Some(GraphOp::SetBlock { id: id(2), kind }));
}
