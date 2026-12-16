//! P5-T1d : modifications pures du plan du bot (BOT §5 : décider, appliquer, sans texte libre dans l'événement).
//! Textes inventés.

use domain::Locale;
use domain::ResponseId;
use domain::bot::{
    BotError, Change, Draft, Edit, Label, Line, Message, MessageAt, Outline, Texts, TopicId, TopicKind, TopicMark, diff,
};
use domain::limits;
use proptest::prelude::*;

#[cfg(test)]
fn fr() -> Locale {
    Locale::parse("fr").unwrap()
}

#[cfg(test)]
fn label(text: &str) -> Texts<Label> {
    Texts::new(vec![(fr(), Label::parse(text).unwrap())]).unwrap()
}

#[cfg(test)]
fn message(text: &str) -> Texts<Message> {
    Texts::new(vec![(fr(), Message::parse(text).unwrap())]).unwrap()
}

#[cfg(test)]
fn id(n: u32) -> TopicId {
    TopicId::new(n).unwrap()
}

#[cfg(test)]
fn response() -> TopicKind {
    TopicKind::Answer(ResponseId::parse("0193b5f0-0000-7000-8000-000000000001").unwrap())
}

/// Accueil ; thème 1 (sujets 2 et 3) ; thème 4 (sujet 5) ; prochain identifiant 6.
#[cfg(test)]
fn draft() -> Draft {
    let lines = vec![
        Line::Welcome { message: message("Bonjour.") },
        Line::Theme { id: id(1), label: label("Compte"), message: message("Quel souci ?") },
        Line::Topic { id: id(2), label: label("Connexion"), kind: TopicKind::Team, mark: TopicMark::Ordinary },
        Line::Topic { id: id(3), label: label("Adresse"), kind: TopicKind::Unanswered, mark: TopicMark::Ordinary },
        Line::Theme { id: id(4), label: label("Écran"), message: message("Lequel ?") },
        Line::Topic { id: id(5), label: label("Horaires"), kind: TopicKind::Team, mark: TopicMark::Ordinary },
    ];
    Draft::new(Outline::from_lines(lines, 6).unwrap(), 7)
}

/// Les identifiants du plan, dans l'ordre, avec leur thème (`0` pour un thème).
fn shape(draft: &Draft) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for theme in draft.outline().themes() {
        out.push((theme.id.get(), 0));
        out.extend(theme.topics().iter().map(|t| (t.id.get(), theme.id.get())));
    }
    out
}

#[test]
fn ac_p5_t1_edits_apply() {
    let start = draft();
    let ar = Locale::parse("ar").unwrap();

    let d = start.decide(Edit::SetLabel { id: id(2), locale: ar, label: Label::parse("الدخول").unwrap() }).unwrap();
    assert_eq!(d.revision(), 8);
    let topic = d.outline().themes().first().and_then(|t| t.topics().first()).unwrap();
    assert_eq!(topic.label.get(&ar).map(Label::as_str), Some("الدخول"));
    assert_eq!(topic.label.get(&fr()).map(Label::as_str), Some("Connexion"));

    let d = start
        .decide(Edit::SetMessage { at: MessageAt::Welcome, locale: fr(), message: Message::parse("Salam.").unwrap() })
        .unwrap();
    assert_eq!(d.outline().welcome().get(&fr()).map(Message::as_str), Some("Salam."));
    let d = start
        .decide(Edit::SetMessage {
            at: MessageAt::Theme(id(4)),
            locale: fr(),
            message: Message::parse("Quel écran ?").unwrap(),
        })
        .unwrap();
    assert_eq!(
        d.outline().themes().get(1).and_then(|t| t.message.get(&fr())).map(Message::as_str),
        Some("Quel écran ?")
    );

    let d = start.decide(Edit::SetKind { id: id(3), kind: response() }).unwrap();
    assert_eq!(d.outline().themes().first().and_then(|t| t.topics().get(1)).map(|t| t.kind.clone()), Some(response()));

    let d = start.decide(Edit::AddTheme { label: label("Autre"), message: message("Dites-nous.") }).unwrap();
    assert_eq!(shape(&d).last(), Some(&(6, 0)));
    assert_eq!(d.outline().next_id(), 7);
    let d = d.decide(Edit::AddTopic { theme: id(1), label: label("Mot de passe"), kind: TopicKind::Team }).unwrap();
    assert_eq!(shape(&d), [(1, 0), (2, 1), (3, 1), (7, 1), (4, 0), (5, 4), (6, 0)]);
    assert_eq!((d.outline().next_id(), d.revision()), (8, 9));

    let d = start.decide(Edit::Remove { id: id(3) }).unwrap();
    assert_eq!(shape(&d), [(1, 0), (2, 1), (4, 0), (5, 4)]);
    let d = d.decide(Edit::Remove { id: id(5) }).unwrap().decide(Edit::Remove { id: id(4) }).unwrap();
    assert_eq!(shape(&d), [(1, 0), (2, 1)]);
    // Un identifiant retiré n'est jamais rendu.
    let d = d.decide(Edit::AddTopic { theme: id(1), label: label("Neuf"), kind: TopicKind::Team }).unwrap();
    assert_eq!(shape(&d), [(1, 0), (2, 1), (6, 1)]);

    let d = start.decide(Edit::MoveDown { id: id(2) }).unwrap();
    assert_eq!(shape(&d), [(1, 0), (3, 1), (2, 1), (4, 0), (5, 4)]);
    let d = start.decide(Edit::MoveUp { id: id(3) }).unwrap();
    assert_eq!(shape(&d), [(1, 0), (3, 1), (2, 1), (4, 0), (5, 4)]);
    let d = start.decide(Edit::MoveUp { id: id(4) }).unwrap();
    assert_eq!(shape(&d), [(4, 0), (5, 4), (1, 0), (2, 1), (3, 1)]);
    let d = start.decide(Edit::MoveDown { id: id(1) }).unwrap();
    assert_eq!(shape(&d), [(4, 0), (5, 4), (1, 0), (2, 1), (3, 1)]);
    let d = start.decide(Edit::MoveTo { id: id(2), theme: id(4) }).unwrap();
    assert_eq!(shape(&d), [(1, 0), (3, 1), (4, 0), (5, 4), (2, 4)]);

    // L'événement ne porte qu'un code et une cible, jamais un texte.
    assert_eq!(Edit::Remove { id: id(3) }.code(), "remove");
    assert_eq!(Edit::Remove { id: id(3) }.target(), Some(id(3)));
    assert_eq!(Edit::AddTheme { label: label("Autre"), message: message("Dites.") }.target(), None);
}

#[test]
fn ac_p5_t1_edit_refusals() {
    let start = draft();
    let refused = [
        (Edit::SetLabel { id: id(9), locale: fr(), label: Label::parse("X").unwrap() }, BotError::Unknown),
        (
            Edit::SetMessage { at: MessageAt::Theme(id(2)), locale: fr(), message: Message::parse("X").unwrap() },
            BotError::Unknown,
        ),
        (Edit::SetKind { id: id(1), kind: TopicKind::Team }, BotError::Unknown),
        (Edit::AddTopic { theme: id(2), label: label("X"), kind: TopicKind::Team }, BotError::Unknown),
        (Edit::Remove { id: id(1) }, BotError::NotEmpty),
        (Edit::Remove { id: id(9) }, BotError::Unknown),
        (Edit::MoveUp { id: id(2) }, BotError::Edge),
        (Edit::MoveDown { id: id(3) }, BotError::Edge),
        (Edit::MoveUp { id: id(1) }, BotError::Edge),
        (Edit::MoveDown { id: id(4) }, BotError::Edge),
        (Edit::MoveTo { id: id(2), theme: id(1) }, BotError::AlreadyThere),
        (Edit::MoveTo { id: id(2), theme: id(5) }, BotError::Unknown),
        (Edit::MoveTo { id: id(1), theme: id(4) }, BotError::Unknown),
        (Edit::SetLabel { id: id(2), locale: fr(), label: Label::parse("حساب").unwrap() }, BotError::Script),
    ];
    for (edit, expected) in refused {
        let code = edit.code();
        assert_eq!(start.decide(edit), Err(expected), "{code}");
    }
    let full = Draft::new(draft().outline().clone(), u64::MAX);
    assert_eq!(full.decide(Edit::Remove { id: id(3) }), Err(BotError::Exhausted));
    let lines = vec![
        Line::Welcome { message: message("Bonjour.") },
        Line::Theme { id: id(u32::MAX - 1), label: label("A"), message: message("B") },
    ];
    let no_ids = Draft::new(Outline::from_lines(lines, u32::MAX).unwrap(), 0);
    assert_eq!(no_ids.decide(Edit::AddTheme { label: label("C"), message: message("D") }), Err(BotError::Exhausted));
    // Un plan sans thème dont le prochain identifiant vaut 0 attribue 1.
    let empty = Draft::new(Outline::from_lines(vec![Line::Welcome { message: message("Bonjour.") }], 0).unwrap(), 0);
    let first = empty.decide(Edit::AddTheme { label: label("C"), message: message("D") }).unwrap();
    assert_eq!((shape(&first), first.outline().next_id()), (vec![(1, 0)], 2));
}

#[test]
fn ac_p5_t1_edit_full_theme_refuses_tenth() {
    let mut d = draft();
    for _ in 0..7 {
        d = d.decide(Edit::AddTopic { theme: id(1), label: label("Encore"), kind: TopicKind::Team }).unwrap();
    }
    assert_eq!(d.outline().themes().first().map(|t| t.topics().len()), Some(limits::BOT_TOPICS_PER_THEME_MAX));
    let add = Edit::AddTopic { theme: id(1), label: label("Dixième"), kind: TopicKind::Team };
    assert_eq!(d.decide(add), Err(BotError::TooManyTopics));
    assert_eq!(d.decide(Edit::MoveTo { id: id(5), theme: id(1) }), Err(BotError::TooManyTopics));
    for _ in 0..7 {
        d = d.decide(Edit::AddTheme { label: label("Thème"), message: message("Lequel ?") }).unwrap();
    }
    assert_eq!(
        d.decide(Edit::AddTheme { label: label("Dixième"), message: message("?") }),
        Err(BotError::TooManyThemes)
    );
}

#[test]
fn ac_p5_t1_mark_set_and_compared() {
    let d = draft();
    let marked = d.decide(Edit::SetMark { id: id(3), mark: TopicMark::CatchAll }).unwrap();
    let marks: Vec<TopicMark> =
        marked.outline().themes().iter().flat_map(domain::bot::Theme::topics).map(|t| t.mark).collect();
    assert_eq!(marks, [TopicMark::Ordinary, TopicMark::CatchAll, TopicMark::Ordinary]);
    assert_eq!(diff(d.outline(), marked.outline()), [Change::Mark(id(3))]);
    assert_eq!(Edit::SetMark { id: id(3), mark: TopicMark::Sensitive }.code(), "set_mark");
    assert_eq!(Edit::SetMark { id: id(3), mark: TopicMark::Sensitive }.target(), Some(id(3)));
    // Un thème ne porte pas de marque ; un sujet ajouté est ordinaire.
    assert_eq!(d.decide(Edit::SetMark { id: id(1), mark: TopicMark::Sensitive }).err(), Some(BotError::Unknown));
    let added = d.decide(Edit::AddTopic { theme: id(4), label: label("Autre"), kind: TopicKind::Team }).unwrap();
    assert!(
        added.outline().themes().iter().flat_map(domain::bot::Theme::topics).all(|t| t.mark == TopicMark::Ordinary)
    );
}

/// Une modification tirée au hasard, cibles parmi des identifiants petits (dont certains absents).
#[cfg(test)]
fn any_edit() -> impl Strategy<Value = Edit> {
    let n = 1_u32..20;
    prop_oneof![
        n.clone().prop_map(|i| Edit::SetLabel { id: id(i), locale: fr(), label: Label::parse("Nouveau").unwrap() }),
        n.clone().prop_map(|i| Edit::SetKind { id: id(i), kind: TopicKind::Team }),
        n.clone().prop_map(|i| Edit::SetKind { id: id(i), kind: response() }),
        n.clone().prop_map(|i| Edit::SetMark { id: id(i), mark: TopicMark::Sensitive }),
        Just(Edit::SetMessage { at: MessageAt::Welcome, locale: fr(), message: Message::parse("Salam.").unwrap() }),
        n.clone().prop_map(|i| Edit::SetMessage {
            at: MessageAt::Theme(id(i)),
            locale: fr(),
            message: Message::parse("Quoi ?").unwrap()
        }),
        Just(Edit::AddTheme { label: label("Thème"), message: message("Lequel ?") }),
        n.clone().prop_map(|i| Edit::AddTopic { theme: id(i), label: label("Sujet"), kind: TopicKind::Unanswered }),
        n.clone().prop_map(|i| Edit::Remove { id: id(i) }),
        n.clone().prop_map(|i| Edit::MoveUp { id: id(i) }),
        n.clone().prop_map(|i| Edit::MoveDown { id: id(i) }),
        (n.clone(), n).prop_map(|(i, t)| Edit::MoveTo { id: id(i), theme: id(t) }),
    ]
}

proptest! {
    #[test]
    fn prop_bot_edit_revision_plus_one(edits in prop::collection::vec(any_edit(), 0..40)) {
        let mut d = draft();
        for edit in edits {
            let before = d.clone();
            if let Ok(next) = d.decide(edit) {
                prop_assert_eq!(next.revision(), before.revision() + 1);
                // Toujours bien formé : relu par le seul constructeur.
                let reread = Outline::from_lines(next.outline().lines(), next.outline().next_id());
                prop_assert_eq!(reread.as_ref(), Ok(next.outline()));
                d = next;
            }
        }
    }

    #[test]
    fn prop_bot_node_ids_stable(edits in prop::collection::vec(any_edit(), 0..40)) {
        let mut d = draft();
        let mut retired: Vec<u32> = Vec::new();
        for edit in edits {
            let (code, target) = (edit.code(), edit.target().map(TopicId::get));
            let Ok(next) = d.decide(edit) else { continue };
            let ids = |draft: &Draft| {
                let mut list: Vec<u32> = shape(draft).into_iter().map(|(n, _)| n).collect();
                list.sort_unstable();
                list
            };
            let (old, new) = (ids(&d), ids(&next));
            let mut expected = old.clone();
            match code {
                "add_theme" | "add_topic" => {
                    expected.push(d.outline().next_id());
                    expected.sort_unstable();
                }
                "remove" => expected.retain(|n| Some(*n) != target),
                _ => {}
            }
            // Un geste ne renumérote rien : il ajoute exactement le prochain identifiant ou retire exactement sa cible.
            prop_assert_eq!(&new, &expected);
            prop_assert!(new.iter().all(|n| !retired.contains(n)), "identifiant rendu");
            retired.extend(old.iter().filter(|o| !new.contains(o)));
            d = next;
        }
    }
}

#[test]
fn ac_p5_t1_diff_lists_every_change() {
    use domain::bot::TextAt;
    let start = draft();
    let ar = Locale::parse("ar").unwrap();
    let after = start
        .decide(Edit::SetMessage { at: MessageAt::Welcome, locale: ar, message: Message::parse("أهلا").unwrap() })
        .and_then(|d| d.decide(Edit::MoveUp { id: id(3) }))
        .and_then(|d| d.decide(Edit::SetLabel { id: id(3), locale: fr(), label: Label::parse("Courriel").unwrap() }))
        .and_then(|d| d.decide(Edit::SetKind { id: id(2), kind: response() }))
        .and_then(|d| {
            d.decide(Edit::SetMessage {
                at: MessageAt::Theme(id(4)),
                locale: fr(),
                message: Message::parse("Quoi ?").unwrap(),
            })
        })
        .and_then(|d| d.decide(Edit::Remove { id: id(5) }))
        .and_then(|d| d.decide(Edit::AddTopic { theme: id(4), label: label("Neuf"), kind: TopicKind::Team }))
        .unwrap();
    assert_eq!(
        diff(start.outline(), after.outline()),
        [
            Change::Text { at: TextAt::Welcome, locale: ar },
            Change::Moved(id(3)),
            Change::Text { at: TextAt::Label(id(3)), locale: fr() },
            Change::Moved(id(2)),
            Change::Kind(id(2)),
            Change::Text { at: TextAt::Message(id(4)), locale: fr() },
            Change::Added(id(6)),
            Change::Removed(id(5)),
        ]
    );
    // Un sujet changé de thème est déplacé ; ses anciens voisins, eux, ne bougent pas les uns par rapport aux autres.
    let moved = start.decide(Edit::MoveTo { id: id(2), theme: id(4) }).unwrap();
    assert_eq!(diff(start.outline(), moved.outline()), [Change::Moved(id(2))]);
    // Un sujet descendu de deux places dans un thème de trois : l'ordre de chacun parmi ses voisins a changé.
    let three = start.decide(Edit::AddTopic { theme: id(1), label: label("Trois"), kind: TopicKind::Team }).unwrap();
    let down = three.decide(Edit::MoveDown { id: id(2) }).and_then(|d| d.decide(Edit::MoveDown { id: id(2) })).unwrap();
    assert_eq!(shape(&down), [(1, 0), (3, 1), (6, 1), (2, 1), (4, 0), (5, 4)]);
    assert_eq!(
        diff(three.outline(), down.outline()),
        [Change::Moved(id(3)), Change::Moved(id(6)), Change::Moved(id(2))]
    );
    // Deux versions quelconques où le même identifiant change de sorte : sorte et libellé signalés.
    let topic = Outline::from_lines(
        vec![
            Line::Welcome { message: message("Bonjour.") },
            Line::Theme { id: id(1), label: label("Compte"), message: message("?") },
            Line::Topic { id: id(2), label: label("X"), kind: TopicKind::Team, mark: TopicMark::Ordinary },
        ],
        3,
    )
    .unwrap();
    let theme = Outline::from_lines(
        vec![
            Line::Welcome { message: message("Bonjour.") },
            Line::Theme { id: id(1), label: label("Compte"), message: message("?") },
            Line::Theme { id: id(2), label: label("Y"), message: message("?") },
        ],
        3,
    )
    .unwrap();
    assert_eq!(
        diff(&topic, &theme),
        [Change::Moved(id(2)), Change::Text { at: TextAt::Label(id(2)), locale: fr() }, Change::Kind(id(2))]
    );
    let themes = start.decide(Edit::MoveDown { id: id(1) }).unwrap();
    assert_eq!(diff(start.outline(), themes.outline()), [Change::Moved(id(4)), Change::Moved(id(1))]);
}

proptest! {
    #[test]
    fn prop_bot_diff_of_same_is_empty(edits in prop::collection::vec(any_edit(), 0..30)) {
        use domain::bot::diff;
        let start = draft();
        let mut d = start.clone();
        for edit in edits {
            if let Ok(next) = d.decide(edit) {
                d = next;
            }
        }
        prop_assert!(diff(d.outline(), d.outline()).is_empty());
        // Deux plans différents donnent toujours au moins une différence, dans les deux sens.
        let differ = d.outline().lines() != start.outline().lines();
        prop_assert_eq!(!diff(start.outline(), d.outline()).is_empty(), differ);
        prop_assert_eq!(!diff(d.outline(), start.outline()).is_empty(), differ);
    }
}
