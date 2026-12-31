//! P5-T4a : écrans d'un parcours dans une langue (BOT §3 et §9, ADR 0024) : ce que la page publique montre, calculé en une
//! fois par le moteur de `walk`, avec un poids borné. Textes inventés.

use domain::bot::graph::trail::replay;
use domain::bot::graph::walk::{Origin, Screen, Tap};
use domain::bot::graph::{
    AnswerKind, AnswerName, Block, BlockId, BlockKind, Body, Button, Choice, Flow, FlowId, FlowKind, Go, Graph, Said,
    ScreensError, Skip, View, Word, screens,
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

/// Un texte sans réponse du visiteur : ce qu'il lit, les réponses citées entre crochets.
#[cfg(test)]
fn read_said(said: &Said) -> String {
    let Said::Text(text) = said else { panic!("un message") };
    read(text)
}

#[cfg(test)]
fn read(words: &[Word]) -> String {
    let word = |word: &Word| match word {
        Word::Text(text) => text.clone(),
        Word::Answer { ask, answer, fallback } => format!("[{} {answer:?} {fallback}]", ask.get()),
    };
    words.iter().map(word).collect()
}

#[cfg(test)]
fn shape(view: &View) -> Vec<(String, String)> {
    let name = |c: &Choice| match c {
        Choice::Own(_, label) => label.clone(),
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
    assert!(matches!(bodies[0], Body::Buttons(t) if read(t) == "Quel sujet ?"));
    assert!(matches!(bodies[1], Body::Answer(_, blocks) if blocks.len() == 2));
    assert!(matches!(bodies[2], Body::Team));
    assert!(matches!(bodies[3], Body::Answer(..)));
    assert!(matches!(bodies[4], Body::Solved));
    assert_eq!(views.len(), 5);
    let said: Vec<Vec<String>> = views.iter().map(|v| v.said.iter().map(read_said).collect()).collect();
    assert_eq!(
        said,
        [vec!["Bienvenue."], vec![], vec!["Dites-nous tout."], vec!["Avant tout."], vec![]] as [Vec<&str>; 5]
    );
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
    assert_eq!(shape(&views[2]), pairs(&[("Form", "form"), ("Restart", "#0")]));
    assert_eq!(shape(&views[3]), pairs(&last));
    assert_eq!(shape(&views[4]), pairs(&[("WriteTeam", "form:solved"), ("Restart", "#0")]));
}

/// P5-T8a : chaque écran dit le bloc que ses chiffres comptent ; après « C'est réglé », la réponse quittée.
#[test]
fn ac_p5_t8_screen_names_its_block() {
    let answer = text("Voici.");
    let page = screens(&sample(), f(1), &fr(), |_| Some(&answer)).unwrap();
    let blocks: Vec<u32> = page.views().iter().map(|view| view.block.get()).collect();
    assert_eq!(blocks, [3, 4, 6, 4, 4]);
}

/// Chaque écran dit de quels blocs il est fait, dans l'ordre où le visiteur les lit ; « C'est réglé » n'en a pas.
#[test]
fn ac_p5_t7_screen_names_its_blocks() {
    let answer = text("Voici.");
    let page = screens(&sample(), f(1), &fr(), |_| Some(&answer)).unwrap();
    let blocks: Vec<Vec<u32>> = page.views().iter().map(|v| v.blocks.iter().map(|id| id.get()).collect()).collect();
    assert_eq!(blocks, [vec![2, 3], vec![4], vec![5], vec![91, 4], vec![]] as [Vec<u32>; 5]);
}

/// Une réponse porte le nom du bouton qui y mène, même après un message, dans la langue de la page ; deux libellés, ou un
/// chemin sans bouton : aucun nom, jamais celui d'un bouton qu'il n'a pas touché.
#[test]
fn ac_p5_t9_answer_named_after_its_button() {
    let said = text("Voilà.");
    let names = |graph: &Graph| -> Vec<Option<String>> {
        let page = screens(graph, f(1), &fr(), |_| Some(&said)).unwrap();
        let name = |view: &View| match &view.body {
            Body::Answer(name, _) => Some(name.clone()),
            _ => None,
        };
        page.views().iter().filter_map(name).collect()
    };
    let button = |label: &str| Some(label.to_owned());
    assert_eq!(names(&sample()), [button("Compte"), button("Appel")]);
    let two = |first: &str, second: &str| {
        let buttons = vec![tap(first, Some(3)), tap(second, Some(3))];
        let main = vec![
            block(1, BlockKind::Start { next: Some(b(2)) }),
            block(2, BlockKind::Buttons { text: say("Quoi ?"), buttons }),
            block(3, answer()),
        ];
        Graph::new(vec![flow(1, FlowKind::Default, main)]).unwrap()
    };
    assert_eq!(names(&two("Heures", "Heures")), [button("Heures")]);
    assert_eq!(names(&two("Heures", "Dates")), [None]);
    // Un mot qui ne dit rien sans sa question n'est pas un titre (P1-T22t) : quatre signes en font un, trois non.
    for (short, name) in [("Non", None), ("Oui", None), ("Dons", button("Dons"))] {
        assert_eq!(names(&two(short, short)), [name], "{short}");
    }
    // Un bouton et une question mènent à la même réponse : la question n'a pas de libellé.
    let ask = BlockKind::Question {
        name: AnswerName::parse("Ville").unwrap(),
        answer: AnswerKind::ShortText,
        text: say("Quelle ville ?"),
        fallback: Texts::new(Vec::new()).unwrap(),
        received: Some(b(3)),
        skipped: Skip::To(None),
    };
    let main = vec![
        block(1, BlockKind::Start { next: Some(b(2)) }),
        block(
            2,
            BlockKind::Buttons { text: say("Quoi ?"), buttons: vec![tap("Heures", Some(3)), tap("Dates", Some(4))] },
        ),
        block(3, answer()),
        block(4, ask),
    ];
    assert_eq!(names(&Graph::new(vec![flow(1, FlowKind::Default, main)]).unwrap()), [None]);
    let alone = vec![block(1, BlockKind::Start { next: Some(b(2)) }), block(2, answer())];
    assert_eq!(names(&Graph::new(vec![flow(1, FlowKind::Default, alone)]).unwrap()), [None]);
}

/// Un parcours dont le premier écran est l'équipe a quand même un écran, sans « Retour au début ».
#[test]
fn ac_p5_t4_team_first_has_one_screen() {
    let blocks = vec![block(1, BlockKind::Start { next: Some(b(2)) }), block(2, BlockKind::Team)];
    let graph = Graph::new(vec![flow(1, FlowKind::Default, blocks)]).unwrap();
    let page = screens(&graph, f(1), &fr(), |_| None).unwrap();
    assert_eq!(page.views().len(), 1);
    assert_eq!(shape(&page.views()[0]), pairs(&[("Form", "form")]));
}

/// Rien de partiel : texte absent, réponse absente, question sans intitulé, parcours inconnu ou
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

/// Début 1 → Question 2 (obligatoire) → Question 3 (à passer) → Message 4 → Boutons 5, qui citent l'une et l'autre → Équipe 6.
#[cfg(test)]
fn asking() -> Graph {
    let ask = |name: &str, answer, title: &str, word: &str, received, skipped| BlockKind::Question {
        name: AnswerName::parse(name).unwrap(),
        answer,
        text: say(title),
        fallback: Texts::new(if word.is_empty() { vec![] } else { vec![(fr(), Label::parse(word).unwrap())] }).unwrap(),
        received: Some(b(received)),
        skipped,
    };
    let blocks = vec![
        block(1, BlockKind::Start { next: Some(b(2)) }),
        block(2, ask("Prénom", AnswerKind::ShortText, "Votre prénom ?", "ami", 3, Skip::Never)),
        block(3, ask("Numéro", AnswerKind::Identifier, "{{2}}, quel numéro ?", "", 4, Skip::To(Some(b(5))))),
        block(4, BlockKind::Message { text: say("Numéro {{3}} noté."), next: Some(b(5)) }),
        block(
            5,
            BlockKind::Buttons {
                text: say("Et ensuite, {{2}} ?"),
                buttons: vec![tap("A", Some(6)), tap("B", Some(6))],
            },
        ),
        block(6, BlockKind::Team),
    ];
    Graph::new(vec![flow(1, FlowKind::Default, blocks)]).unwrap()
}

/// Une question est un écran, avec son bloc et sa forme ; chaque réponse citée garde sa place et son mot de remplacement.
/// « Passer » ne se montre que s'il est permis, et l'équipe reste joignable de partout.
#[test]
fn ac_p5_t15_question_has_a_screen() {
    let page = screens(&asking(), f(1), &fr(), |_| None).unwrap();
    let views = page.views();
    let bodies: Vec<(u32, String)> = views
        .iter()
        .map(|view| match &view.body {
            Body::Question { id, answer, text } => (id.get(), format!("{answer:?} {}", read(text))),
            Body::Buttons(text) => (0, read(text)),
            other => panic!("{other:?}"),
        })
        .collect();
    let seen = |id, text: &str| (id, text.to_owned());
    assert_eq!(
        bodies,
        [
            seen(2, "ShortText Votre prénom ?"),
            seen(3, "Identifier [2 ShortText ami], quel numéro ?"),
            seen(0, "Et ensuite, [2 ShortText ami] ?"),
            seen(0, "Et ensuite, [2 ShortText ami] ?"),
        ]
    );
    assert_eq!(views[2].said.iter().map(read_said).collect::<Vec<_>>(), ["Numéro [3 Identifier ] noté."]);
    assert_eq!(shape(&views[0]), pairs(&[("Received", "#1"), ("WriteTeam", "form:write")]));
    let second = [("Received", "#2"), ("Skipped", "#3"), ("WriteTeam", "form:write"), ("Restart", "#0")];
    assert_eq!(shape(&views[1]), pairs(&second));
}

/// Citer une question qui n'existe pas refuse la page : rien n'est montré à moitié.
#[test]
fn ac_p5_t15_unknown_question_never_shown() {
    for text in [say("Bonjour {{9}}."), say("{{3}} ?")] {
        let blocks = vec![
            block(1, BlockKind::Start { next: Some(b(2)) }),
            block(2, BlockKind::Message { text, next: Some(b(3)) }),
            block(3, BlockKind::Team),
        ];
        let graph = Graph::new(vec![flow(1, FlowKind::Default, blocks)]).unwrap();
        assert_eq!(screens(&graph, f(1), &fr(), |_| None).err(), Some(ScreensError::Unshowable(b(2))));
    }
}

/// Une réponse citée compte à sa longueur maximale, selon sa forme ; un mot de remplacement plus long, à la sienne.
#[test]
fn ac_p5_t15_cited_answer_weighs_its_longest() {
    let bytes = [
        (AnswerKind::ShortText, 480),
        (AnswerKind::LongText, 4_000),
        (AnswerKind::Number, 10),
        (AnswerKind::Identifier, 10),
        (AnswerKind::Date, 10),
        (AnswerKind::Email, 254),
    ];
    for (kind, most) in bytes {
        assert_eq!(kind.max_bytes(), most, "{kind:?}");
    }
    let weigh = |kind, end: &str| {
        let mut flows = asking().flows().to_vec();
        if let BlockKind::Question { answer, .. } = &mut flows[0].blocks[1].kind {
            *answer = kind;
        }
        flows[0].blocks[4].kind =
            BlockKind::Buttons { text: say(end), buttons: vec![tap("A", Some(6)), tap("B", Some(6))] };
        screens(&Graph::new(flows).unwrap(), f(1), &fr(), |_| None).unwrap().weight()
    };
    // Montré sur deux écrans : après la réponse, et après « Passer ».
    let place = |kind| weigh(kind, "x{{2}}") - weigh(kind, "x");
    assert_eq!(place(AnswerKind::LongText) - place(AnswerKind::ShortText), 2 * (4_000 - 480));
    assert!(place(AnswerKind::Date) >= 2 * 10);
}

/// La page écrit chaque sortie par son code, et la suite rejouée par le serveur mène au même endroit.
#[test]
fn ac_p5_t15_every_exit_has_its_code() {
    let codes = |view: &View| view.choices.iter().map(|(choice, _)| choice.code()).collect::<Vec<_>>();
    let some = |codes: &[&str]| codes.iter().map(|c| (*c != "-").then(|| (*c).to_owned())).collect::<Vec<_>>();
    let asking = asking();
    let page = screens(&asking, f(1), &fr(), |_| None).unwrap();
    assert_eq!(codes(&page.views()[0]), some(&["r", "w"]));
    assert_eq!(codes(&page.views()[1]), some(&["r", "p", "w", "-"]));
    assert_eq!(codes(&page.views()[2]), some(&["0", "1", "d", "w", "-"]));
    let words = text("Voici");
    let page = screens(&sample(), f(1), &fr(), |_| Some(&words)).unwrap();
    assert_eq!(codes(&page.views()[1]), some(&["s", "w", "-"]));
    // L'écran de l'équipe y est déjà : son bouton n'ajoute rien à la suite.
    assert_eq!(codes(&page.views()[2]), some(&["-", "-"]));
    assert_eq!(Tap::Restart.code(), None);
}

/// Chaque lien de la page, suivi jusqu'au bout : la suite rejouée par le serveur mène au même écran, ou au même départ vers
/// le formulaire.
#[test]
fn ac_p5_t15_page_links_replay_to_the_same_place() {
    let words = text("Voici");
    for graph in [asking(), sample()] {
        let page = screens(&graph, f(1), &fr(), |_| Some(&words)).unwrap();
        let reach = |taps: &[Tap]| replay(&graph, f(1), taps).unwrap().screen;
        let mut known = std::collections::BTreeMap::from([(0, reach(&[]))]);
        let mut todo = vec![(0, vec![])];
        while let Some((rank, taps)) = todo.pop() {
            for (choice, go) in &page.views()[rank].choices {
                let Some(tap) = choice.tap() else {
                    let here = known[&rank];
                    assert!(match go {
                        Go::Screen(to) => *to == 0,
                        Go::Form(origin) => here == Screen::Team(*origin),
                    });
                    continue;
                };
                let next = [taps.clone(), vec![tap]].concat();
                match go {
                    Go::Screen(0) if tap == Tap::Restart => assert_eq!(choice.code(), None),
                    Go::Screen(to) => {
                        let at = reach(&next);
                        if *known.entry(*to).or_insert(at) == at && next.len() <= page.views().len() {
                            todo.push((*to, next));
                        } else {
                            panic!("écran {to} : {at:?} au lieu de {:?}", known[to]);
                        }
                    }
                    Go::Form(origin) => assert_eq!(reach(&next), Screen::Team(*origin)),
                }
            }
        }
        assert_eq!(known.len(), page.views().len());
    }
}
