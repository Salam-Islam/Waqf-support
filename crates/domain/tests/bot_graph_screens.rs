//! P5-T4a : écrans d'un parcours dans une langue (BOT §3 et §9, ADR 0024) : ce que la page publique montre, calculé en une
//! fois par le moteur de `walk`, avec un poids borné. Textes inventés.

use domain::bot::graph::walk::Origin;
use domain::bot::graph::{
    AnswerKind, AnswerName, Block, BlockId, BlockKind, Body, Button, Choice, Flow, FlowId, FlowKind, Go, Graph,
    ScreensError, Skip, View, screens,
};
use domain::bot::{Label, Message, Texts};
use domain::response::{AllowedLinks, ResponseText, TextKind};
use domain::{Locale, ResponseId, limits};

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
fn say(t: &str) -> Texts<Message> {
    Texts::new(vec![(fr(), Message::parse(t).unwrap())]).unwrap()
}

#[cfg(test)]
fn tap(t: &str, next: Option<u32>) -> Button {
    Button { label: Texts::new(vec![(fr(), Label::parse(t).unwrap())]).unwrap(), next: next.map(b) }
}

#[cfg(test)]
fn block(n: u32, kind: BlockKind) -> Block {
    Block { id: b(n), kind }
}

#[cfg(test)]
fn answer() -> BlockKind {
    BlockKind::Answer(ResponseId::parse("0193b5f0-0000-7000-8000-000000000001").unwrap())
}

#[cfg(test)]
fn flow(id: u32, kind: FlowKind, blocks: Vec<Block>) -> Flow {
    Flow { id: f(id), name: Label::parse("Parcours").unwrap(), kind, blocks }
}

#[cfg(test)]
fn text(t: &str) -> ResponseText {
    let allowed = AllowedLinks::parse(&["aide.example.org/articles"]).unwrap();
    ResponseText::parse(t, TextKind::Common, &allowed).unwrap()
}

/// Début 1 → Message 2 → Boutons 3 : « Compte » → Réponse 4 ; « Autre » → Message 5 → Équipe 6 ; « Équipe » → Équipe 6 ;
/// « Appel » → Aller à 7 → sous-parcours 9 (Début 90 → Message 91 → Fin) → Réponse 4.
#[cfg(test)]
fn sample() -> Graph {
    let choices = vec![tap("Compte", Some(4)), tap("Autre", Some(5)), tap("Équipe", Some(6)), tap("Appel", Some(7))];
    let main = vec![
        block(1, BlockKind::Start { next: Some(b(2)) }),
        block(2, BlockKind::Message { text: say("Bienvenue."), next: Some(b(3)) }),
        block(3, BlockKind::Buttons { text: say("Quel sujet ?"), buttons: choices }),
        block(4, answer()),
        block(5, BlockKind::Message { text: say("Dites-nous tout."), next: Some(b(6)) }),
        block(6, BlockKind::Team),
        block(7, BlockKind::GoTo { flow: f(9), exits: vec![Some(b(4))] }),
    ];
    let sub = vec![
        block(90, BlockKind::Start { next: Some(b(91)) }),
        block(91, BlockKind::Message { text: say("Avant tout."), next: Some(b(92)) }),
        block(92, BlockKind::SubEnd { exit: 0 }),
    ];
    let exits = vec![Label::parse("Fin").unwrap()];
    Graph::new(vec![flow(1, FlowKind::Default, main), flow(9, FlowKind::Sub { exits }, sub)]).unwrap()
}

#[cfg(test)]
fn shape(view: &View) -> Vec<(String, String)> {
    let name = |c: &Choice| match c {
        Choice::Own(label) => label.clone(),
        other => format!("{other:?}"),
    };
    let to = |g: &Go| match g {
        Go::Screen(i) => format!("#{i}"),
        Go::Form(Origin::Block(_)) => "form".to_owned(),
        Go::Form(Origin::WriteTeam(_)) => "form:write".to_owned(),
        Go::Form(Origin::DontKnow(_)) => "form:unknown".to_owned(),
        Go::Form(Origin::Solved(_)) => "form:solved".to_owned(),
        Go::Form(Origin::Gap(_)) => "form:gap".to_owned(),
    };
    view.choices.iter().map(|(c, g)| (name(c), to(g))).collect()
}

#[cfg(test)]
fn pairs(rows: &[(&str, &str)]) -> Vec<(String, String)> {
    rows.iter().map(|(a, z)| ((*a).to_owned(), (*z).to_owned())).collect()
}

/// Chaque écran une fois, le premier en tête, avec ses messages traversés et ses boutons fixes ; un message avant l'équipe
/// se lit avant le formulaire ; « Retour au début » ne se montre pas sur le premier écran.
#[test]
fn ac_p5_t4_screens_follow_the_walk() {
    let answer = text("Voici **comment**.\n- un\n- deux");
    let page = screens(&sample(), f(1), &fr(), |_| Some(&answer)).unwrap();
    let views = page.views();
    let bodies: Vec<&Body> = views.iter().map(|v| &v.body).collect();
    assert!(matches!(bodies[0], Body::Question(t) if t == "Quel sujet ?"));
    assert!(matches!(bodies[1], Body::Answer(blocks) if blocks.len() == 2));
    assert!(matches!(bodies[2], Body::Team));
    assert!(matches!(bodies[3], Body::Answer(_)));
    assert!(matches!(bodies[4], Body::Solved));
    assert_eq!(views.len(), 5);
    let said: Vec<Vec<&str>> = views.iter().map(|v| v.said.iter().map(String::as_str).collect()).collect();
    assert_eq!(said, [vec!["Bienvenue."], vec![], vec!["Dites-nous tout."], vec!["Avant tout."], vec![]]);
    assert_eq!(
        shape(&views[0]),
        pairs(&[
            ("Compte", "#1"),
            ("Autre", "#2"),
            ("Équipe", "form"),
            ("Appel", "#3"),
            ("DontKnow", "form:unknown"),
            ("WriteTeam", "form:write"),
        ])
    );
    let last = [("Solved", "#4"), ("WriteTeam", "form:write"), ("Restart", "#0")];
    assert_eq!(shape(&views[1]), pairs(&last));
    assert_eq!(shape(&views[2]), pairs(&[("WriteTeam", "form"), ("Restart", "#0")]));
    assert_eq!(shape(&views[3]), pairs(&last));
    assert_eq!(shape(&views[4]), pairs(&[("WriteTeam", "form:solved"), ("Restart", "#0")]));
}

/// Un parcours dont le premier écran est l'équipe a quand même un écran, sans « Retour au début ».
#[test]
fn ac_p5_t4_team_first_has_one_screen() {
    let blocks = vec![block(1, BlockKind::Start { next: Some(b(2)) }), block(2, BlockKind::Team)];
    let graph = Graph::new(vec![flow(1, FlowKind::Default, blocks)]).unwrap();
    let page = screens(&graph, f(1), &fr(), |_| None).unwrap();
    assert_eq!(page.views().len(), 1);
    assert_eq!(shape(&page.views()[0]), pairs(&[("WriteTeam", "form")]));
}

/// Rien de partiel : texte absent, réponse absente, demande d'identifiant (sans configuration), parcours inconnu ou
/// sous-parcours refusent tout l'affichage.
#[test]
fn ac_p5_t4_screens_all_or_nothing() {
    let (graph, words) = (sample(), text("Bonjour"));
    let en = Locale::parse("en").unwrap();
    assert_eq!(screens(&graph, f(1), &en, |_| Some(&words)).err(), Some(ScreensError::Unshowable(b(2))));
    assert_eq!(screens(&graph, f(1), &fr(), |_| None).err(), Some(ScreensError::Unshowable(b(4))));
    assert_eq!(screens(&graph, f(9), &fr(), |_| Some(&words)).err(), Some(ScreensError::NoFlow));
    assert_eq!(screens(&graph, f(8), &fr(), |_| Some(&words)).err(), Some(ScreensError::NoFlow));
    let ask = question("Numéro", Some(b(3)), Some(b(3)));
    let blocks = vec![block(1, BlockKind::Start { next: Some(b(2)) }), block(2, ask), block(3, BlockKind::Team)];
    let graph = Graph::new(vec![flow(1, FlowKind::Default, blocks)]).unwrap();
    assert_eq!(screens(&graph, f(1), &fr(), |_| None).err(), Some(ScreensError::Unshowable(b(2))));
    let short = Texts::new(vec![(en, Label::parse("Yes").unwrap())]).unwrap();
    let buttons = vec![tap("Oui", Some(3)), Button { label: short, next: Some(b(3)) }];
    let blocks = vec![
        block(1, BlockKind::Start { next: Some(b(2)) }),
        block(2, BlockKind::Buttons { text: say("Alors ?"), buttons }),
        block(3, BlockKind::Team),
    ];
    let graph = Graph::new(vec![flow(1, FlowKind::Default, blocks)]).unwrap();
    assert_eq!(screens(&graph, f(1), &fr(), |_| None).err(), Some(ScreensError::Unshowable(b(2))));
}

/// Le poids compte chaque texte tel qu'il s'écrit dans la page (caractères échappés, retours à la ligne, mise en forme).
#[test]
fn ac_p5_t4_weight_counts_what_is_written() {
    let weigh = |t: &str| {
        let words = text(t);
        screens(&sample(), f(1), &fr(), |_| Some(&words)).unwrap().weight()
    };
    // La réponse s'affiche sur deux écrans (avec et sans message avant elle).
    let base = weigh("a");
    assert_eq!(weigh("ab") - base, 2);
    assert_eq!(weigh("aé") - base, 4);
    for special in ['&', '<', '>', '"', '\''] {
        assert_eq!(weigh(&format!("a{special}")) - base, 10, "{special}");
    }
    assert!(weigh("a\nb") - base >= 2 * (1 + "<br>".len()));
    assert!(weigh("a **b**") - base >= 2 * " <strong>b</strong>".len());
    let link = "<a href=\"https://aide.example.org/articles/b\" target=\"_blank\" rel=\"noopener noreferrer\">b</a>";
    assert!(weigh("a [b](https://aide.example.org/articles/b)") - base >= 2 * (1 + link.len()));
}

/// Au plafond exact, la page passe ; un octet de plus, elle est refusée avant d'être finie.
#[test]
fn ac_p5_t4_page_weight_bounded() {
    let graph = |fill: usize| {
        let mut blocks = vec![block(1, BlockKind::Start { next: Some(b(2)) })];
        // Neuf listes de neuf réponses.
        let lists: Vec<Button> = (0..9).map(|k| tap("Liste", Some(10 + k))).collect();
        blocks.push(block(2, BlockKind::Buttons { text: say(&"m".repeat(fill)), buttons: lists }));
        for k in 0..9_u32 {
            let own = (0..9).map(|j| tap("Sujet", Some(100 + 9 * k + j))).collect();
            blocks.push(block(10 + k, BlockKind::Buttons { text: say("Lequel ?"), buttons: own }));
            blocks.extend((0..9).map(|j| block(100 + 9 * k + j, answer())));
        }
        Graph::new(vec![flow(1, FlowKind::Default, blocks)]).unwrap()
    };
    let weigh = |fill: usize, words: &ResponseText| {
        screens(&graph(fill), f(1), &fr(), |_| Some(words)).map(|page| page.weight())
    };
    // 81 réponses de même longueur : la question complète à l'octet près.
    let small = weigh(1, &text("a")).unwrap();
    let left = limits::BOT_TABLE_MAX_BYTES - small;
    let each = 1 + left / 81;
    let words = text(&format!("{}{}", "🕌".repeat(each / 4), "a".repeat(each % 4)));
    let fill = 1 + left % 81;
    assert_eq!(weigh(fill, &words), Ok(limits::BOT_TABLE_MAX_BYTES));
    assert_eq!(weigh(fill + 1, &words), Err(ScreensError::TooLarge));
}
