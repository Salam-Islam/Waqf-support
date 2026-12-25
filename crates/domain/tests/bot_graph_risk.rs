//! P5-T3b4c (X48) : codes de risque de l'alerte d'une mise en ligne. Textes inventés.

use domain::bot::graph::risk::{Risk, Shown, risks};
use domain::bot::graph::{Block, BlockId, BlockKind, Button, Flow, FlowId, FlowKind, Graph, GraphDraft, GraphOp};
use domain::bot::{Label, Message, Texts};
use domain::{Locale, ResponseId};

#[cfg(test)]
fn l(code: &str) -> Locale {
    Locale::parse(code).unwrap()
}

/// Un message, puis un bloc Boutons de deux boutons ; textes en français et en anglais.
#[cfg(test)]
fn graph(message: [&str; 2], button: [&str; 2]) -> Graph {
    let b = |n| BlockId::new(n).unwrap();
    let both = |t: [&str; 2]| {
        Texts::new(vec![(l("fr"), Message::parse(t[0]).unwrap()), (l("en"), Message::parse(t[1]).unwrap())]).unwrap()
    };
    let label =
        Texts::new(vec![(l("fr"), Label::parse(button[0]).unwrap()), (l("en"), Label::parse(button[1]).unwrap())]);
    let kinds = [
        BlockKind::Start { next: Some(b(2)) },
        BlockKind::Message { text: both(message), next: Some(b(3)) },
        BlockKind::Buttons {
            text: both(["Un choix ?", "A choice?"]),
            buttons: vec![
                Button { label: label.unwrap(), next: Some(b(4)) },
                Button { label: Texts::new(vec![(l("fr"), Label::parse("Non").unwrap())]).unwrap(), next: Some(b(4)) },
            ],
        },
        BlockKind::Team,
    ];
    let blocks = (1..).zip(kinds).map(|(n, kind)| Block { id: b(n), kind }).collect();
    let name = Label::parse("Accueil").unwrap();
    Graph::new(vec![Flow { id: FlowId::new(1).unwrap(), name, kind: FlowKind::Default, blocks }]).unwrap()
}

/// Codes et langues, en texte, du passage de l'un à l'autre.
#[cfg(test)]
fn found(before: Option<&Shown<'_>>, after: &Shown<'_>) -> (Vec<&'static str>, Vec<String>) {
    let out = risks(before, after, l("fr"));
    (out.codes.iter().map(|c| c.as_str()).collect(), out.languages.iter().map(|l| l.as_str().to_owned()).collect())
}

#[cfg(test)]
fn of_messages(before: [&str; 2], after: [&str; 2]) -> (Vec<&'static str>, Vec<String>) {
    let (a, b) = (graph(before, ["Oui", "Yes"]), graph(after, ["Oui", "Yes"]));
    let languages = [l("fr"), l("en")];
    let shown = |graph| Shown { graph, languages: &languages, responses: &[], official: &[] };
    found(Some(&shown(&a)), &shown(&b))
}

#[cfg(test)]
fn list(of: &[&str]) -> Vec<String> {
    of.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn ac_p5_t3_risk_translation_without_french() {
    let base = ["Bonjour", "Hello"];
    assert_eq!(of_messages(base, base), (vec![], vec![]));
    assert_eq!(of_messages(base, ["Bonjour", "Hi"]), (vec!["translation_only"], list(&["en"])));
    assert_eq!(of_messages(base, ["Salut", "Hi"]), (vec![], list(&["en", "fr"])));
    assert_eq!(of_messages(base, ["Salut", "Hello"]), (vec![], list(&["fr"])));
    // Un bouton compte comme un message.
    let (a, b) = (graph(base, ["Oui", "Yes"]), graph(base, ["Oui", "Yeah"]));
    let languages = [l("fr"), l("en")];
    let shown = |graph| Shown { graph, languages: &languages, responses: &[], official: &[] };
    assert_eq!(found(Some(&shown(&a)), &shown(&b)), (vec!["translation_only"], list(&["en"])));
}

#[test]
fn ac_p5_t3_risk_digits_added_or_moved() {
    let fr = |before, after| of_messages([before, "Hello"], [after, "Hello"]).0;
    assert_eq!(fr("Appelez", "Appelez le 12"), ["digits"]);
    assert_eq!(fr("Le 12 34", "Le 34 12"), ["digits"]);
    assert_eq!(fr("Le 12", "Le 13"), ["digits"]);
    assert_eq!(fr("Le 12 34", "Le 34"), [""; 0]);
    assert_eq!(fr("Le 12", "Au 12"), [""; 0]);
}

#[test]
fn ac_p5_t3_risk_link_and_languages() {
    let id = ResponseId::parse("00000000-0000-4000-8000-000000000001").unwrap();
    let g = graph(["Bonjour", "Hello"], ["Oui", "Yes"]);
    let (one, two) = ([l("fr")], [l("fr"), l("en")]);
    let texts = |t: &str| vec![(id, vec![(l("fr"), t.to_owned())])];
    let (a, b, c) = (
        texts("Voir [aide](https://a.example/x)."),
        texts("Voir [aide](https://b.example/x)."),
        texts("Lire [aide](https://a.example/x)."),
    );
    let shown = |languages, responses| Shown { graph: &g, languages, responses, official: &[] };
    assert_eq!(found(Some(&shown(&one, &a)), &shown(&one, &b)), (vec!["link"], list(&["fr"])));
    assert_eq!(found(Some(&shown(&one, &a)), &shown(&one, &c)), (vec![], list(&["fr"])));
    assert_eq!(found(Some(&shown(&one, &a)), &shown(&one, &[])), (vec!["link"], list(&["fr"])));
    // Langue servie ajoutée ou retirée, puis première version : tout y est neuf.
    assert_eq!(found(Some(&shown(&one, &a)), &shown(&two, &a)), (vec![], list(&["en"])));
    assert_eq!(found(Some(&shown(&two, &a)), &shown(&one, &a)), (vec![], list(&["en"])));
    assert_eq!(found(None, &shown(&one, &a)), (vec!["link", "structure"], list(&["fr"])));
    // Français non servi : une traduction changée ne dit rien de lui.
    let en = [l("en")];
    let said = |t: &str| vec![(id, vec![(l("en"), t.to_owned())])];
    let (read, see) = (said("Read"), said("See"));
    assert_eq!(found(Some(&shown(&en, &read)), &shown(&en, &see)), (vec![], list(&["en"])));
    assert_eq!(Risk::Uncompared.as_str(), "uncompared");
}

/// Une suite changée sans aucun texte se signale ; un nom interne de parcours, non.
#[test]
fn ac_p5_t3_risk_structure_without_text() {
    let draft = GraphDraft::new(graph(["Bonjour", "Hello"], ["Oui", "Yes"]), 0, 5, 2).unwrap();
    let languages = [l("fr")];
    let shown = |graph| Shown { graph, languages: &languages, responses: &[], official: &[] };
    let id = BlockId::new(2).unwrap();
    let moved = draft.decide(GraphOp::Link { from: id, exit: 0, to: BlockId::new(4).ok() }).unwrap().0;
    assert_eq!(found(Some(&shown(draft.graph())), &shown(moved.graph())), (vec!["structure"], vec![]));
    let (flow, name) = (FlowId::new(1).unwrap(), Label::parse("Autre nom").unwrap());
    let named = draft.decide(GraphOp::SetFlow { id: flow, name, kind: FlowKind::Default }).unwrap().0;
    assert_eq!(found(Some(&shown(draft.graph())), &shown(named.graph())), (vec![], vec![]));
}
