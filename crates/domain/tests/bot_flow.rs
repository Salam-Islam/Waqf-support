//! P5-T1c : moteur du parcours du bot et table d'écrans (BOT §3 et §9), preuve K10 en complément
//! (`kani_bot_outline_human_exit`). Textes inventés.

use domain::Locale;
use domain::ResponseId;
use domain::bot::{Label, Line, Message, Outline, Texts, TopicId, TopicKind};
use domain::bot_flow::{Button, Node, NodeKind, Origin, Screen, buttons, compile, step};
use domain::limits;
use proptest::prelude::*;

#[cfg(test)]
fn texts_label() -> Texts<Label> {
    Texts::new(vec![(Locale::parse("fr").unwrap(), Label::parse("Sujet").unwrap())]).unwrap()
}

#[cfg(test)]
fn texts_message() -> Texts<Message> {
    Texts::new(vec![(Locale::parse("fr").unwrap(), Message::parse("Choisissez.").unwrap())]).unwrap()
}

/// Plan bien formé : pour chaque thème, la liste des sortes de ses sujets (0 réponse, 1 sans réponse, 2 équipe).
#[cfg(test)]
fn outline(themes: &[Vec<u8>]) -> Outline {
    let mut lines = vec![Line::Welcome { message: texts_message() }];
    let mut n = 0;
    let mut next = || {
        n += 1;
        TopicId::new(n).unwrap()
    };
    for topics in themes {
        lines.push(Line::Theme { id: next(), label: texts_label(), message: texts_message() });
        for kind in topics {
            let kind = match kind {
                0 => TopicKind::Answer(ResponseId::parse("0193b5f0-0000-7000-8000-000000000001").unwrap()),
                1 => TopicKind::Unanswered,
                _ => TopicKind::Team,
            };
            lines.push(Line::Topic { id: next(), label: texts_label(), kind });
        }
    }
    Outline::from_lines(lines, n + 1).unwrap()
}

fn any_outline() -> impl Strategy<Value = Outline> {
    prop::collection::vec(
        prop::collection::vec(0_u8..3, 0..=limits::BOT_TOPICS_PER_THEME_MAX),
        0..=limits::BOT_THEMES_MAX,
    )
    .prop_map(|themes| outline(&themes))
}

#[cfg(test)]
fn id(n: u32) -> TopicId {
    TopicId::new(n).unwrap()
}

/// Tout bouton possible pour des identifiants de 1 à `max`.
fn every_button(max: u32) -> Vec<Button> {
    let mut all = vec![Button::DontKnow, Button::Back, Button::WriteTeam, Button::Solved, Button::Restart];
    for n in 1..=max {
        all.extend([Button::Theme(id(n)), Button::Topic(id(n))]);
    }
    all
}

fn fixed(screen: Screen) -> Vec<Button> {
    match screen {
        Screen::Welcome => vec![Button::DontKnow, Button::WriteTeam],
        Screen::Theme(_) => vec![Button::DontKnow, Button::Back, Button::WriteTeam],
        Screen::Answer(_) => vec![Button::Solved, Button::WriteTeam, Button::Restart],
        Screen::Solved(_) => vec![Button::WriteTeam, Button::Restart],
        Screen::Team(_) => vec![],
    }
}

fn forward(button: Button) -> bool {
    matches!(button, Button::Theme(_) | Button::Topic(_) | Button::DontKnow | Button::WriteTeam)
}

#[test]
fn ac_p5_t1_engine_walkthrough() {
    // Thème 1 : réponse 2, sans réponse 3, équipe 4. Thème 5 : vide.
    let plan = outline(&[vec![0, 1, 2], vec![]]);
    let nodes = plan.nodes();
    assert_eq!(
        nodes.iter().map(|n| n.kind).collect::<Vec<_>>(),
        [NodeKind::Theme, NodeKind::Answer, NodeKind::Unanswered, NodeKind::Team, NodeKind::Theme]
    );
    assert_eq!(
        buttons(&nodes, Screen::Welcome),
        [Button::Theme(id(1)), Button::Theme(id(5)), Button::DontKnow, Button::WriteTeam]
    );
    assert_eq!(
        buttons(&nodes, Screen::Theme(id(1))),
        [
            Button::Topic(id(2)),
            Button::Topic(id(3)),
            Button::Topic(id(4)),
            Button::DontKnow,
            Button::Back,
            Button::WriteTeam
        ]
    );
    let go = |screen, button| step(&nodes, screen, button);
    assert_eq!(go(Screen::Welcome, Button::Theme(id(1))), Some(Screen::Theme(id(1))));
    assert_eq!(go(Screen::Theme(id(1)), Button::Topic(id(2))), Some(Screen::Answer(id(2))));
    assert_eq!(go(Screen::Theme(id(1)), Button::Topic(id(3))), Some(Screen::Team(Origin::Topic(id(3)))));
    assert_eq!(go(Screen::Theme(id(1)), Button::Topic(id(4))), Some(Screen::Team(Origin::Topic(id(4)))));
    assert_eq!(go(Screen::Theme(id(1)), Button::DontKnow), Some(Screen::Team(Origin::DontKnow(Some(id(1))))));
    assert_eq!(go(Screen::Welcome, Button::DontKnow), Some(Screen::Team(Origin::DontKnow(None))));
    assert_eq!(go(Screen::Theme(id(1)), Button::WriteTeam), Some(Screen::Team(Origin::Theme(id(1)))));
    assert_eq!(go(Screen::Welcome, Button::WriteTeam), Some(Screen::Team(Origin::Home)));
    assert_eq!(go(Screen::Answer(id(2)), Button::Solved), Some(Screen::Solved(id(2))));
    assert_eq!(go(Screen::Solved(id(2)), Button::WriteTeam), Some(Screen::Team(Origin::Topic(id(2)))));
    assert_eq!(go(Screen::Solved(id(2)), Button::Restart), Some(Screen::Welcome));
    assert_eq!(go(Screen::Theme(id(5)), Button::Back), Some(Screen::Welcome));
    // Hors du plan, ou bouton absent de l'écran : rien.
    assert_eq!(go(Screen::Theme(id(5)), Button::Topic(id(2))), None);
    assert_eq!(go(Screen::Welcome, Button::Topic(id(2))), None);
    assert_eq!(go(Screen::Answer(id(3)), Button::Solved), None);
    assert_eq!(go(Screen::Theme(id(2)), Button::Back), None);
    assert_eq!(go(Screen::Team(Origin::Home), Button::Restart), None);
    assert_eq!(go(Screen::Welcome, Button::Theme(id(9))), None);
    assert_eq!(compile(&nodes).len(), 1 + 2 + 2 + 2 + 2 * 2 + 3);
}

proptest! {
    #[test]
    fn prop_bot_every_screen_has_fixed_buttons(plan in any_outline()) {
        let nodes = plan.nodes();
        let themes: Vec<Button> = nodes.iter().filter(|n| n.kind == NodeKind::Theme).map(|n| Button::Theme(n.id)).collect();
        for row in compile(&nodes) {
            let shown: Vec<Button> = row.buttons.iter().map(|(b, _)| *b).collect();
            let (content, rest): (Vec<Button>, Vec<Button>) =
                shown.iter().partition(|b| matches!(b, Button::Theme(_) | Button::Topic(_)));
            prop_assert_eq!(rest, fixed(row.screen));
            let expected = match row.screen {
                Screen::Welcome => themes.clone(),
                Screen::Theme(t) => topics_of(&nodes, t),
                _ => vec![],
            };
            prop_assert_eq!(content, expected);
        }
    }

    #[test]
    fn prop_bot_step_total(plan in any_outline(), n in 0_u32..120, pick in 0_u8..5, b in 0_usize..300) {
        let nodes = plan.nodes();
        let table = compile(&nodes);
        let screen = match (pick, TopicId::new(n)) {
            (_, Err(_)) | (0, _) => Screen::Welcome,
            (1, Ok(t)) => Screen::Theme(t),
            (2, Ok(t)) => Screen::Answer(t),
            (3, Ok(t)) => Screen::Solved(t),
            (_, Ok(t)) => Screen::Team(Origin::Topic(t)),
        };
        let all = every_button(110);
        let button = all[b % all.len()];
        if let Some(next) = step(&nodes, screen, button) {
            prop_assert!(table.iter().any(|row| row.screen == next));
        }
    }

    #[test]
    fn prop_bot_screens_match_step(plan in any_outline()) {
        let nodes = plan.nodes();
        let table = compile(&nodes);
        let max = nodes.iter().map(|n| n.id.get()).max().unwrap_or(0) + 1;
        let mut seen = Vec::new();
        for row in &table {
            prop_assert!(!seen.contains(&row.screen));
            seen.push(row.screen);
            for button in every_button(max) {
                let listed = row.buttons.iter().find(|(b, _)| *b == button).map(|(_, s)| *s);
                prop_assert_eq!(listed, step(&nodes, row.screen, button));
                if let Some(target) = listed {
                    prop_assert!(table.iter().any(|r| r.screen == target));
                }
            }
        }
    }

    #[test]
    fn prop_bot_tree_human_exit(plan in any_outline()) {
        let nodes = plan.nodes();
        for row in compile(&nodes) {
            let exit = step(&nodes, row.screen, Button::WriteTeam);
            match row.screen {
                Screen::Team(_) => prop_assert_eq!(exit, None),
                _ => prop_assert!(matches!(exit, Some(Screen::Team(_)))),
            }
        }
        // Toute marche en avant depuis l'accueil atteint une réponse ou le formulaire en 3 clics au plus.
        let mut frontier = vec![Screen::Welcome];
        for _ in 0..3 {
            let mut next = Vec::new();
            for screen in frontier {
                for button in buttons(&nodes, screen).into_iter().filter(|b| forward(*b)) {
                    match step(&nodes, screen, button) {
                        Some(Screen::Answer(_) | Screen::Team(_)) => {}
                        Some(other) => next.push(other),
                        None => prop_assert!(false, "bouton montré sans écran suivant"),
                    }
                }
            }
            frontier = next;
        }
        prop_assert!(frontier.is_empty());
    }
}

fn topics_of(nodes: &[Node], theme: TopicId) -> Vec<Button> {
    let start = nodes.iter().position(|n| n.id == theme).map_or(nodes.len(), |at| at + 1);
    nodes.iter().skip(start).take_while(|n| n.kind != NodeKind::Theme).map(|n| Button::Topic(n.id)).collect()
}
