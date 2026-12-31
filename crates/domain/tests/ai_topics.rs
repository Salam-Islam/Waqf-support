//! P6-T10 : sujets réservés par l'organisation, tels que tapés puis gardés.

use domain::ai_topics::{Topics, TopicsError};
use domain::limits;

fn lines(text: &str) -> Result<Vec<String>, TopicsError> {
    Topics::parse(text).map(|topics| topics.lines())
}

/// Une ligne se relit à l'identique une fois gardée ; répétitions et blancs en trop partent.
#[test]
fn ac_p6_t10_topic_typed_then_read_back() {
    let typed = " Dons :  don, Remboursement,, DON ,  carte   bancaire \n\n الزكاة: زكاة، الزكاة \nabonnement\r\nVisites; visite ؛ زيارة\n";
    let kept = [
        "Dons : don, Remboursement, carte bancaire",
        "الزكاة : زكاة, الزكاة",
        "abonnement : abonnement",
        // Un point-virgule sépare aussi les mots : gardé dans le mot, il ne ferait rien reconnaître.
        "Visites; visite ؛ زيارة : Visites, visite, زيارة",
    ];
    assert_eq!(lines(typed), Ok(kept.map(str::to_owned).to_vec()));
    assert_eq!(lines(&kept.join("\n")), Ok(kept.map(str::to_owned).to_vec()));
    assert_eq!(lines(" \n"), Ok(vec![]));
    let topics = Topics::parse(typed).unwrap();
    assert_eq!((topics.all()[0].name(), topics.all()[0].words().len()), ("Dons", 3));
}

/// Chaque refus nomme sa ligne ; les bornes sont exactes.
#[test]
fn ac_p6_t10_topic_refused_with_its_line() {
    let a = |n: usize| "a".repeat(n);
    let many = |n: usize| (0..n).map(|k| format!("mot{k}")).collect::<Vec<_>>();
    for (text, refused) in [
        ("don\nxx".to_owned(), TopicsError::TooShort(2)),
        ("don\n\nDons :".to_owned(), TopicsError::TooShort(3)),
        (" : don".to_owned(), TopicsError::TooShort(1)),
        ("Dons : don, …".to_owned(), TopicsError::TooShort(1)),
        ("don\nLes".to_owned(), TopicsError::TooCommon(2)),
        // Une voyelle écrite n'est pas une lettre.
        ("ف : فَّ".to_owned(), TopicsError::TooShort(1)),
        ("do\u{200B}n".to_owned(), TopicsError::Sign(1)),
        (format!("{} : don", a(limits::AI_TOPIC_NAME_MAX_CHARS + 1)), TopicsError::TooLong(1)),
        (format!("Dons : {}", a(limits::AI_TOPIC_WORD_MAX_CHARS + 1)), TopicsError::TooLong(1)),
        (format!("Dons : {}", many(limits::AI_TOPIC_WORDS_MAX + 1).join(",")), TopicsError::TooLong(1)),
        (many(limits::AI_TOPICS_MAX + 1).join("\n"), TopicsError::TooMany),
    ] {
        assert_eq!(lines(&text), Err(refused), "{text}");
    }
    let most = format!("{} : {}", a(limits::AI_TOPIC_NAME_MAX_CHARS), a(limits::AI_TOPIC_WORD_MAX_CHARS));
    assert!(lines(&most).is_ok());
    assert!(lines(&format!("Dons : {}", many(limits::AI_TOPIC_WORDS_MAX).join(","))).is_ok());
    assert_eq!(lines(&many(limits::AI_TOPICS_MAX).join("\n")).map(|l| l.len()), Ok(limits::AI_TOPICS_MAX));
}

/// La page montre la ligne à corriger ; trop de sujets n'en désigne aucune.
#[test]
fn ac_p6_t10_error_names_its_line() {
    use TopicsError::{Sign, TooCommon, TooLong, TooMany, TooShort};
    let lines = [TooLong(2), TooShort(3), TooCommon(4), Sign(5), TooMany].map(TopicsError::line);
    assert_eq!(lines, [Some(2), Some(3), Some(4), Some(5), None]);
}
