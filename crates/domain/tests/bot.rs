//! P5-T1a : plan du bot et règles « bien formé » (BOT §3 et §4). Textes inventés.

use domain::bot::{BotError, Label, Line, Message, Outline, Texts, TopicId, TopicKind};
use domain::limits;
use domain::response::{AllowedLinks, ResponseError, ResponseText, TextKind};
use domain::{Locale, ResponseId};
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

fn welcome() -> Line {
    Line::Welcome { message: message("Bonjour, choisissez un thème.") }
}

fn theme(n: u32) -> Line {
    Line::Theme { id: id(n), label: label("Mon compte"), message: message("Quel est le souci ?") }
}

fn topic(n: u32) -> Line {
    Line::Topic { id: id(n), label: label("Changer d'adresse"), kind: TopicKind::Team }
}

fn answer(n: u32) -> Line {
    let response = ResponseId::parse("0193b5f0-0000-7000-8000-000000000001").ok();
    Line::Topic { id: id(n), label: label("Horaires faux"), kind: TopicKind::Answer(response) }
}

#[test]
fn ac_p5_t1_malformed_outline_rejected() {
    let cases: Vec<(Vec<Line>, BotError)> = vec![
        (vec![], BotError::Welcome),
        (vec![theme(1), topic(2)], BotError::Welcome),
        (vec![welcome(), theme(1), welcome()], BotError::Welcome),
        (vec![welcome(), topic(1)], BotError::Orphan),
        (vec![welcome(), theme(1), topic(1)], BotError::DuplicateId),
        (vec![welcome(), theme(1), topic(2), theme(2)], BotError::DuplicateId),
        (vec![welcome(), theme(1), topic(50)], BotError::Id),
        (vec![welcome(), theme(1), topic(51)], BotError::Id),
    ];
    for (lines, expected) in cases {
        assert_eq!(Outline::from_lines(lines, 50), Err(expected));
    }
    assert_eq!(TopicId::new(0), Err(BotError::Id));
    let mut themes = vec![welcome()];
    themes.extend((1..=10).map(theme));
    assert_eq!(Outline::from_lines(themes.clone(), 50), Err(BotError::TooManyThemes));
    themes.pop();
    let outline = Outline::from_lines(themes, 50).unwrap();
    assert_eq!(outline.themes().len(), limits::BOT_THEMES_MAX);

    let good = vec![welcome(), theme(1), topic(2), answer(3), theme(4), topic(5)];
    let outline = Outline::from_lines(good.clone(), 6).unwrap();
    assert_eq!(outline.lines(), good);
    assert_eq!(outline.next_id(), 6);
    assert_eq!(outline.themes().len(), 2);
    assert_eq!(outline.themes().first().map(|t| t.topics().len()), Some(2));
}

#[test]
fn ac_p5_t1_full_theme_refuses_tenth() {
    let mut lines = vec![welcome(), theme(1)];
    lines.extend((2..=10).map(topic));
    let nine = Outline::from_lines(lines.clone(), 100).unwrap();
    assert_eq!(nine.themes().first().map(|t| t.topics().len()), Some(limits::BOT_TOPICS_PER_THEME_MAX));
    lines.push(topic(11));
    assert_eq!(Outline::from_lines(lines.clone(), 100), Err(BotError::TooManyTopics));
    // Le dixième sujet passe dans un autre thème.
    lines.insert(lines.len() - 1, theme(12));
    assert!(Outline::from_lines(lines, 100).is_ok());
}

#[test]
fn ac_p5_t1_text_limits_exact_and_plus_one() {
    let too_long = BotError::Text(ResponseError::TooLong);
    assert!(Label::parse(&"a".repeat(limits::BOT_LABEL_MAX_CHARS)).is_ok());
    assert_eq!(Label::parse(&"a".repeat(limits::BOT_LABEL_MAX_CHARS + 1)), Err(too_long));
    // Les longueurs se comptent en caractères, pas en octets.
    assert!(Label::parse(&"ع".repeat(limits::BOT_LABEL_MAX_CHARS)).is_ok());
    assert!(Message::parse(&"é".repeat(limits::BOT_MESSAGE_MAX_CHARS)).is_ok());
    assert_eq!(Message::parse(&"é".repeat(limits::BOT_MESSAGE_MAX_CHARS + 1)), Err(too_long));
    assert_eq!((limits::BOT_LABEL_MAX_CHARS, limits::BOT_MESSAGE_MAX_CHARS), (60, 300));

    // Texte d'une réponse pour le bot : 1 200 caractères et 3 liens (bibliothèque de réponses).
    let allowed = AllowedLinks::parse(&["example.org/aide"]).unwrap();
    let answer = |text: &str| ResponseText::parse(text, TextKind::Common, &allowed);
    assert!(answer(&"a".repeat(limits::BOT_ANSWER_MAX_CHARS)).is_ok());
    assert_eq!(answer(&"a".repeat(limits::BOT_ANSWER_MAX_CHARS + 1)), Err(ResponseError::TooLong));
    let links =
        |n: usize| (1..=n).map(|i| format!("[Aide {i}](https://example.org/aide/{i})")).collect::<Vec<_>>().join(" ");
    assert!(answer(&links(limits::BOT_ANSWER_LINKS_MAX)).is_ok());
    assert_eq!(answer(&links(limits::BOT_ANSWER_LINKS_MAX + 1)), Err(ResponseError::TooManyLinks));
    assert_eq!((limits::BOT_ANSWER_MAX_CHARS, limits::BOT_ANSWER_LINKS_MAX), (1_200, 3));
}

#[test]
fn ac_p5_t1_bot_text_rules() {
    let refused = [
        ("", BotError::Text(ResponseError::Empty)),
        ("   ", BotError::Text(ResponseError::Empty)),
        ("Mon\ncompte", BotError::LineBreak),
        ("Mon\tcompte", BotError::LineBreak),
        ("Mon\u{202E}compte", BotError::Text(ResponseError::ForbiddenChar)),
        ("Mon\u{200B}compte", BotError::Text(ResponseError::ForbiddenChar)),
        ("a\u{301}\u{301}\u{301}\u{301}\u{301}", BotError::Text(ResponseError::TooManyMarks)),
        ("Écrire à aide@example.org", BotError::Text(ResponseError::EmailAddress)),
        ("Voir www.example.org", BotError::Text(ResponseError::WebAddress)),
        ("Voir example.org", BotError::Text(ResponseError::WebAddress)),
        ("Appeler le 06 12 34 56 78", BotError::Text(ResponseError::Number)),
        ("Appeler le ٠٦١٢٣٤٥٦٧٨", BotError::Text(ResponseError::Number)),
    ];
    for (text, expected) in refused {
        assert_eq!(Label::parse(text), Err(expected), "{text:?}");
    }
    assert!(Label::parse("حسابي").is_ok());
    assert!(Label::parse("Horaires de l'an 2026").is_ok());
    // Un message peut tenir sur plusieurs lignes, pas un bouton.
    let two_lines = Message::parse("Bonjour.\r\nChoisissez un thème.").unwrap();
    assert_eq!(two_lines.as_str(), "Bonjour.\nChoisissez un thème.");
    assert_eq!(Message::parse("Bonjour\u{202E}"), Err(BotError::Text(ResponseError::ForbiddenChar)));
    assert_eq!(Message::parse("aide@example.org"), Err(BotError::Text(ResponseError::EmailAddress)));

    // Une langue au plus une fois, et au plus BOT_LANGUAGES_MAX langues.
    let text = || Label::parse("Compte").unwrap();
    assert_eq!(Texts::new(vec![(fr(), text()), (fr(), text())]), Err(BotError::Languages));
    let ar = Locale::parse("ar").unwrap();
    let both = Texts::new(vec![(fr(), text()), (ar, Label::parse("حسابي").unwrap())]).unwrap();
    assert_eq!(both.get(&ar).map(Label::as_str), Some("حسابي"));
    assert_eq!(both.entries().first().map(|(l, _)| *l), Some(ar));
    let many: Vec<(Locale, Label)> = (0..=limits::BOT_LANGUAGES_MAX)
        .map(|i| {
            let code = [b'a' + u8::try_from(i / 26).unwrap(), b'a' + u8::try_from(i % 26).unwrap()];
            (Locale::parse(std::str::from_utf8(&code).unwrap()).unwrap(), text())
        })
        .collect();
    assert_eq!(Texts::new(many.clone()), Err(BotError::Languages));
    assert!(Texts::new(many.into_iter().skip(1).collect()).is_ok());
}

/// Un plan tiré parmi des plans valides (accueil, thèmes et sujets numérotés à la suite), auquel on applique parfois
/// une corruption : accueil retiré ou répété, identifiant en double, identifiant trop grand.
#[cfg(test)]
fn any_lines() -> impl Strategy<Value = (Vec<Line>, u32)> {
    (prop::collection::vec(0_u8..4, 0..50), 0_u8..6, any::<prop::sample::Index>()).prop_map(
        |(kinds, corruption, at)| {
            let mut lines = vec![welcome()];
            for (n, kind) in (1_u32..).zip(kinds) {
                lines.push(match kind {
                    0 => theme(n),
                    1 => answer(n),
                    _ => topic(n),
                });
            }
            let next = u32::try_from(lines.len()).unwrap();
            let at = at.index(lines.len());
            match corruption {
                1 => drop(lines.remove(0)),
                2 => lines.insert(at, welcome()),
                3 if at > 0 => {
                    if let Some(line) = lines.get_mut(at) {
                        *line = topic(1);
                    }
                }
                4 => return (lines, next.saturating_sub(1).max(1)),
                _ => {}
            }
            (lines, next)
        },
    )
}

/// Lecture de référence des règles de BOT §4, écrite sans l'implémentation.
fn reference_ok(lines: &[Line], next: u32) -> bool {
    let Some((Line::Welcome { .. }, rest)) = lines.split_first() else { return false };
    let (mut themes, mut topics, mut ids) = (0, 0, Vec::new());
    for line in rest {
        match line {
            Line::Welcome { .. } => return false,
            Line::Theme { id, .. } => {
                themes += 1;
                topics = 0;
                ids.push(id.get());
            }
            Line::Topic { id, .. } => {
                topics += 1;
                if themes == 0 || topics > limits::BOT_TOPICS_PER_THEME_MAX {
                    return false;
                }
                ids.push(id.get());
            }
        }
        if themes > limits::BOT_THEMES_MAX {
            return false;
        }
    }
    let count = ids.len();
    ids.sort_unstable();
    ids.dedup();
    ids.len() == count && ids.iter().all(|i| *i < next)
}

proptest! {
    #[test]
    fn prop_bot_outline_always_well_formed((lines, next) in any_lines()) {
        let outline = Outline::from_lines(lines.clone(), next);
        prop_assert_eq!(outline.is_ok(), reference_ok(&lines, next));
        if let Ok(outline) = outline {
            prop_assert_eq!(outline.lines(), lines.clone());
            prop_assert!(lines.len() <= limits::BOT_LINES_MAX);
            prop_assert_eq!(outline.next_id(), next);
        }
    }
}
