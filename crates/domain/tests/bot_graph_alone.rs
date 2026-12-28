//! P5-T6 : une correction seule, ou un sujet retiré, à partir de la version en ligne. Textes inventés.

use domain::Locale;
use domain::bot::graph::{
    Block, BlockId, BlockKind, Button, Flow, FlowId, FlowKind, Graph, GraphChange, TextOf, compare, correct, withdraw,
};
use domain::bot::{Label, Message, Texts};

#[cfg(test)]
fn id(n: u32) -> BlockId {
    BlockId::new(n).unwrap()
}

#[cfg(test)]
fn lang(code: &str) -> Locale {
    Locale::parse(code).unwrap()
}

#[cfg(test)]
fn text(entries: &[(&str, &str)]) -> Texts<Message> {
    Texts::new(entries.iter().map(|(l, t)| (lang(l), Message::parse(t).unwrap())).collect()).unwrap()
}

#[cfg(test)]
fn say(entries: &[(&str, &str)], next: u32) -> BlockKind {
    BlockKind::Message { text: text(entries), next: Some(id(next)) }
}

#[cfg(test)]
fn buttons(names: &[(&str, u32)]) -> BlockKind {
    let label = |t| Texts::new(vec![(lang("fr"), Label::parse(t).unwrap())]).unwrap();
    let buttons = names.iter().map(|(t, n)| Button { label: label(t), next: Some(id(*n)) }).collect();
    BlockKind::Buttons { text: text(&[("fr", "Un choix ?")]), buttons }
}

/// Début (1), choix (2) vers « Salut » (3) puis « Suite » (4) puis l'équipe (5), ou droit à l'équipe.
#[cfg(test)]
fn graph(changed: &[(u32, BlockKind)]) -> Graph {
    let kinds = [
        BlockKind::Start { next: Some(id(2)) },
        buttons(&[("Aide", 3), ("Équipe", 5)]),
        say(&[("fr", "Salut"), ("ar", "سلام")], 4),
        say(&[("fr", "Suite")], 5),
        BlockKind::Team,
    ];
    let kind = |n: u32, kind| changed.iter().find(|(id, _)| *id == n).map_or(kind, |(_, new)| new.clone());
    let blocks = (1..).zip(kinds).map(|(n, k)| Block { id: id(n), kind: kind(n, k) }).collect();
    let flow =
        Flow { id: FlowId::new(1).unwrap(), name: Label::parse("Accueil").unwrap(), kind: FlowKind::Default, blocks };
    Graph::new(vec![flow]).unwrap()
}

fn alone(live: &Graph, draft: &Graph, id: BlockId) -> Option<Graph> {
    correct(live, draft, &compare(live, draft), id)
}

/// Les textes du bloc choisi, dans toutes ses langues ; ses suites et les autres blocs restent ceux de la version en ligne.
#[test]
fn ac_p5_t6_only_the_texts_of_this_block_are_corrected() {
    let live = graph(&[]);
    let draft = graph(&[(3, say(&[("fr", "Bonjour"), ("en", "Hello")], 5)), (4, say(&[("fr", "Autre")], 5))]);
    let next = alone(&live, &draft, id(3)).unwrap();
    assert_eq!(next, graph(&[(3, say(&[("fr", "Bonjour"), ("en", "Hello")], 4))]));

    let named = graph(&[(2, buttons(&[("Coup de main", 3), ("Équipe", 5)]))]);
    let text = GraphChange::Text { block: id(2), at: TextOf::Button(0), locale: lang("fr") };
    assert_eq!(compare(&live, &alone(&live, &named, id(2)).unwrap()), [text]);
}

/// Rien à corriger seul : même texte, suites seules, autre sorte, boutons reliés ailleurs, bloc ajouté ou retiré.
#[test]
fn ac_p5_t6_what_is_more_than_a_text_is_not_corrected_alone() {
    let live = graph(&[]);
    for (n, kind) in [
        (3, say(&[("fr", "Salut"), ("ar", "سلام")], 4)),
        (3, say(&[("fr", "Salut"), ("ar", "سلام")], 5)),
        (4, BlockKind::Team),
        (2, buttons(&[("Coup de main", 5), ("Équipe", 3)])),
        (2, buttons(&[("Coup de main", 3), ("Équipe", 5), ("Autre", 5)])),
    ] {
        assert_eq!(alone(&live, &graph(&[(n, kind.clone())]), id(n)), None, "{kind:?}");
    }
    assert_eq!(alone(&live, &live, id(9)), None);
}

/// Le sujet reste à sa place et mène à l'équipe ; ce qui ne menait qu'à lui part avec.
#[test]
fn ac_p5_t6_withdrawn_subject_leads_to_the_team() {
    let gone = withdraw(&graph(&[]), id(3)).unwrap();
    assert_eq!(
        compare(&graph(&[]), &gone),
        [GraphChange::Kind(id(3)), GraphChange::Links(id(3)), GraphChange::BlockRemoved(id(4))]
    );
    assert!(gone.flows().iter().flat_map(|f| &f.blocks).any(|b| b.id == id(3) && b.kind == BlockKind::Team));

    let whole = withdraw(&graph(&[]), id(2)).unwrap();
    let left: Vec<BlockId> = whole.flows().iter().flat_map(|f| &f.blocks).map(|b| b.id).collect();
    assert_eq!(left, [id(1), id(2)]);
}

#[test]
fn ac_p5_t6_start_team_and_unknown_blocks_are_not_withdrawn() {
    for n in [1, 5, 9] {
        assert_eq!(withdraw(&graph(&[]), id(n)), None, "{n}");
    }
    let end = Block { id: id(8), kind: BlockKind::SubEnd { exit: 0 } };
    let start = Block { id: id(7), kind: BlockKind::Start { next: Some(id(8)) } };
    let kind = FlowKind::Sub { exits: vec![Label::parse("Fin").unwrap()] };
    let sub = Flow { id: FlowId::new(2).unwrap(), name: Label::parse("Sous").unwrap(), kind, blocks: vec![start, end] };
    let flows = graph(&[]).flows().iter().cloned().chain([sub]).collect();
    assert_eq!(withdraw(&Graph::new(flows).unwrap(), id(8)), None);
}

/// Un sujet du second parcours : seul son parcours change.
#[test]
fn ac_p5_t6_subject_withdrawn_in_its_own_flow() {
    let block = |n, kind| Block { id: id(n), kind };
    let kinds = [
        (7, BlockKind::Start { next: Some(id(8)) }),
        (8, say(&[("fr", "Ici")], 9)),
        (9, BlockKind::SubEnd { exit: 0 }),
    ];
    let sub = Flow {
        id: FlowId::new(2).unwrap(),
        name: Label::parse("Sous").unwrap(),
        kind: FlowKind::Sub { exits: vec![Label::parse("Fin").unwrap()] },
        blocks: kinds.into_iter().map(|(n, kind)| block(n, kind)).collect(),
    };
    let live = Graph::new(graph(&[]).flows().iter().cloned().chain([sub]).collect()).unwrap();
    let gone = withdraw(&live, id(8)).unwrap();
    assert_eq!(
        compare(&live, &gone),
        [GraphChange::Kind(id(8)), GraphChange::Links(id(8)), GraphChange::BlockRemoved(id(9))]
    );
}
