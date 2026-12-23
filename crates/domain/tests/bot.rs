//! P5-T1a : plan du bot et règles « bien formé » (BOT §3 et §4). Textes inventés.

use domain::bot::{BotError, Label, Line, Message, Outline, StopReason, Texts, TopicId, TopicKind, TopicMark};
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
    Line::Topic { id: id(n), label: label("Changer d'adresse"), kind: TopicKind::Team, mark: TopicMark::Ordinary }
}

fn answer(n: u32) -> Line {
    let kind =
        ResponseId::parse("0193b5f0-0000-7000-8000-000000000001").map_or(TopicKind::Unanswered, TopicKind::Answer);
    Line::Topic { id: id(n), label: label("Horaires faux"), kind, mark: TopicMark::Ordinary }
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
    // Le plus grand plan : 9 thèmes de 9 sujets, 91 lignes, sous `BOT_LINES_MAX`.
    let mut largest = vec![welcome()];
    for t in 0..9 {
        largest.push(theme(t * 10 + 1));
        largest.extend((2..=10).map(|n| topic(t * 10 + n)));
    }
    assert_eq!(largest.len(), 91);
    assert!(largest.len() <= limits::BOT_LINES_MAX);
    assert_eq!(Outline::from_lines(largest.clone(), 91).map(|o| o.lines()), Ok(largest));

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

/// La relecture lit au plus un texte par sujet et par langue servie : le plus grand plan possible, tout en réponses, dans
/// le plus de langues, atteint exactement `BOT_CITED_TEXTS_MAX`, jamais plus.
#[test]
fn ac_p5_t3_cited_texts_cover_largest_bot() {
    let mut largest = vec![welcome()];
    for t in 0..9 {
        largest.push(theme(t * 10 + 1));
        largest.extend((2..=10).map(|n| answer(t * 10 + n)));
    }
    let outline = Outline::from_lines(largest, 91).unwrap();
    let topics: usize = outline.themes().iter().map(|t| t.topics().len()).sum();
    assert_eq!(topics * limits::BOT_LANGUAGES_MAX, limits::BOT_CITED_TEXTS_MAX);
    assert_eq!(limits::BOT_CITED_TEXTS_MAX, 81 * 30);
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
        ("Mon\ncompte", BotError::NotOneLine),
        ("Mon\tcompte", BotError::NotOneLine),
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
    // 31 langues servies par le bot (latines, puis arabes avec un texte latin) : une de trop.
    let codes = "fr en es de it pt nl tr id ms sq bs sw ha so wo ff ro pl sv da no fi cs hr sl az uz ar fa ur";
    let many: Vec<(Locale, Label)> = codes.split(' ').map(|c| (Locale::parse(c).unwrap(), text())).collect();
    assert_eq!(many.len(), limits::BOT_LANGUAGES_MAX + 1);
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

/// Lecture de référence des règles de BOT §4, écrite sans l'implémentation : première règle violée, ligne par ligne
/// (sorte de la ligne, puis identifiant).
fn reference(lines: &[Line], next: u32) -> Result<(), BotError> {
    let Some((Line::Welcome { .. }, rest)) = lines.split_first() else { return Err(BotError::Welcome) };
    let (mut themes, mut topics, mut ids) = (0, 0, Vec::new());
    for line in rest {
        let id = match line {
            Line::Welcome { .. } => return Err(BotError::Welcome),
            Line::Theme { id, .. } => {
                themes += 1;
                topics = 0;
                if themes > limits::BOT_THEMES_MAX {
                    return Err(BotError::TooManyThemes);
                }
                id.get()
            }
            Line::Topic { id, .. } => {
                topics += 1;
                if themes == 0 {
                    return Err(BotError::Orphan);
                }
                if topics > limits::BOT_TOPICS_PER_THEME_MAX {
                    return Err(BotError::TooManyTopics);
                }
                id.get()
            }
        };
        if id >= next {
            return Err(BotError::Id);
        }
        if ids.contains(&id) {
            return Err(BotError::DuplicateId);
        }
        ids.push(id);
    }
    Ok(())
}

proptest! {
    #[test]
    fn prop_bot_outline_always_well_formed((lines, next) in any_lines()) {
        let outline = Outline::from_lines(lines.clone(), next);
        prop_assert_eq!(outline.as_ref().map(|_| ()).map_err(|e| *e), reference(&lines, next));
        if let Ok(outline) = outline {
            prop_assert_eq!(outline.lines(), lines.clone());
            prop_assert_eq!(outline.next_id(), next);
        }
    }
}

/// Lignes utiles d'un fichier d'exemples : ni vide ni commentaire, découpées sur les tabulations.
#[cfg(test)]
fn cases(file: &str) -> Vec<Vec<&str>> {
    file.lines().filter(|l| !l.is_empty() && !l.starts_with('#')).map(|l| l.split('\t').collect()).collect()
}

#[test]
fn ac_p5_t1_length_counts_code_points() {
    let file = include_str!("../../../fixtures/bot/lengths.txt");
    let all = cases(file);
    assert!(all.len() >= 10);
    for case in all {
        let (expected, text) = (case[0].parse::<usize>().unwrap(), case[1]);
        assert_eq!(domain::bot::length(text), expected, "{}", case[2]);
    }
    // 60 « é » écrits avec l'accent combinant (120 points de code saisis) tiennent dans un bouton.
    assert!(Label::parse(&"e\u{301}".repeat(limits::BOT_LABEL_MAX_CHARS)).is_ok());
    assert!(Label::parse(&"e\u{301}".repeat(limits::BOT_LABEL_MAX_CHARS + 1)).is_err());
    // Le texte enregistré est la forme normalisée.
    assert_eq!(Label::parse("e\u{301}te\u{301}").map(|l| l.as_str().to_owned()), Ok("été".to_owned()));
    assert_eq!(Message::parse("\u{212B}").map(|m| m.as_str().to_owned()), Ok("Å".to_owned()));
    // Les signes diacritiques se comptent lettre et signes séparés (NFD), que la saisie soit composée ou non.
    assert!(Label::parse("a\u{301}\u{302}\u{303}\u{304}").is_ok());
    assert!(Label::parse("\u{E1}\u{302}\u{303}\u{304}").is_ok());
    let too_many = Err(BotError::Text(ResponseError::TooManyMarks));
    assert_eq!(Label::parse("a\u{301}\u{302}\u{303}\u{304}\u{305}"), too_many);
    assert_eq!(Label::parse("\u{E1}\u{302}\u{303}\u{304}\u{305}"), too_many);
    assert_eq!(Label::parse("\u{1EA5}\u{303}\u{304}\u{305}"), too_many);
}

#[test]
fn ac_p5_t1_forbidden_chars_rejected() {
    let file = include_str!("../../../fixtures/bot/scripts.txt");
    let all = cases(file);
    assert!(all.len() >= 10);
    for case in all {
        let (verdict, locale, text, note) = (case[0], Locale::parse(case[1]).unwrap(), case[2], case[3]);
        let label = Texts::new(vec![(locale, Label::parse(text).unwrap())]);
        let message = Texts::new(vec![(locale, Message::parse(text).unwrap())]);
        match verdict {
            "admis" => assert!(label.is_ok() && message.is_ok(), "{note}"),
            _ => assert!(matches!(label, Err(BotError::Script)) && matches!(message, Err(BotError::Script)), "{note}"),
        }
    }
}

#[test]
fn ac_p5_t1_contact_in_text_rejected() {
    let refused = [
        ("ｗｗｗ．example．org", ResponseError::WebAddress),
        ("ｅｘａｍｐｌｅ．ｃｏｍ", ResponseError::WebAddress),
        ("aide＠example.org", ResponseError::EmailAddress),
        ("aide﹫example.org", ResponseError::EmailAddress),
        ("𝟎𝟔𝟏𝟐𝟑𝟒𝟓𝟔", ResponseError::Number),
        ("۰۶ ۱۲ ۳۴ ۵۶", ResponseError::Number),
        ("０６－１２－３４－５６", ResponseError::Number),
        ("①②③④⑤⑥⑦", ResponseError::Number),
        ("https：／／x", ResponseError::WebAddress),
        // Seule la forme NFKC les ramène à des lettres et des points ordinaires.
        ("ⓔⓧⓐⓜⓟⓛⓔ․ⓒⓞⓜ", ResponseError::WebAddress),
        ("exemple·com", ResponseError::WebAddress),
        ("ⓦⓦⓦ.exemple", ResponseError::WebAddress),
    ];
    for (text, expected) in refused {
        assert_eq!(Message::parse(text), Err(BotError::Text(expected)), "{text:?}");
        assert_eq!(Label::parse(text), Err(BotError::Text(expected)), "{text:?}");
    }
    assert!(Message::parse("Six chiffres : 123456").is_ok());
}

#[test]
fn ac_p5_t2_file_limit_is_512_kib() {
    // BOT §8 : un fichier d'échange de plus de 512 Kio est refusé en bloc (lecture dans `kb::bot_format`).
    assert_eq!(limits::BOT_FILE_MAX_BYTES, 512 * 1024);
}

/// Motif d'arrêt du bot (BOT §7) : liste fermée, code relu à l'identique, rien d'autre.
#[test]
fn ac_p5_t3_stop_reason_closed_list() {
    for reason in [StopReason::AccountAtRisk, StopReason::WrongAnswer, StopReason::Broken, StopReason::Other] {
        assert_eq!(StopReason::parse(reason.code()), Some(reason));
    }
    // Les codes stockés : ceux du CHECK de la migration 0044.
    let codes: Vec<&str> = [StopReason::AccountAtRisk, StopReason::WrongAnswer, StopReason::Broken, StopReason::Other]
        .map(StopReason::code)
        .to_vec();
    assert_eq!(codes, ["account_at_risk", "wrong_answer", "broken", "other"]);
    assert_eq!(StopReason::parse("un motif libre"), None);
    assert_eq!(StopReason::parse(""), None);
}

/// Valeurs de BOT §4 et §16 : table d'écrans d'une langue, adresse de la page visitée.
#[test]
fn ac_p5_t3_table_and_page_limits_match_docs() {
    assert_eq!((limits::BOT_TABLE_MAX_BYTES, limits::BOT_VISIT_PAGE_MAX_BYTES), (262_144, 8_192));
}
