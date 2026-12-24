//! P5-T3b4b2 : annuler un écart remet la valeur de la version en ligne. Textes inventés.

use domain::Locale;
use domain::bot::graph::{
    Block, BlockId, BlockKind, Button, Flow, FlowId, FlowKind, Graph, GraphChange, GraphDraft, GraphOp, compare, undo,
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
