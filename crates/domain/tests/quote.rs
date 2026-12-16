//! P1-T6a : extraction du texte nouveau (EMAIL §5), sur le corpus synthétique `fixtures/mail/quotes/`.

use std::error::Error;
use std::path::Path;

use domain::quote::{NewText, new_text};
use proptest::prelude::*;

type R<T> = Result<T, Box<dyn Error>>;

/// Texte affiché par défaut : la partie nouvelle si elle existe, sinon le corps complet.
fn shown(body: &str) -> String {
    match new_text(body) {
        NewText::Trimmed(text) => text,
        NewText::Whole => body.trim_end().to_owned(),
    }
}

#[test]
fn ac_p1_t6_new_text_cuts_known_separators() -> R<()> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/mail/quotes");
    let mut names: Vec<_> = std::fs::read_dir(&dir)?
        .filter_map(|e| e.ok()?.file_name().into_string().ok()?.strip_suffix(".in.txt").map(str::to_owned))
        .collect();
    names.sort();
    assert!(names.len() >= 23, "corpus complet");
    for name in names {
        let body = std::fs::read_to_string(dir.join(format!("{name}.in.txt")))?;
        let expected = std::fs::read_to_string(dir.join(format!("{name}.out.txt")))?;
        assert_eq!(shown(&body), expected.trim_end(), "{name}");
    }
    Ok(())
}

#[test]
fn ac_p1_t6_new_text_never_empty() {
    for body in
        ["", " ", "x", "On Mon, Dec 4, 2026 at 10:12 AM X <x@example.org> wrote:\n> a", "-- \nNadia", "> a\n> b"]
    {
        assert_eq!(new_text(body), NewText::Whole, "{body:?}");
    }
    // Limite exacte : un seul caractère visible ne fait pas un message, deux suffisent.
    assert_eq!(new_text("x\n> a"), NewText::Whole);
    assert_eq!(new_text("ok\n> a"), NewText::Trimmed("ok".to_owned()));
}

proptest! {
    /// Le texte nouveau est toujours un début du corps (on ne retire qu'une fin), d'au moins 2 caractères visibles,
    /// et différent du corps complet.
    #[test]
    fn prop_new_text_is_nonempty_prefix(lines in proptest::collection::vec(
        prop_oneof![
            "[a-zé ]{0,12}".prop_map(String::from),
            Just("> cité".to_owned()),
            Just("-- ".to_owned()),
            Just("Sent from my phone".to_owned()),
            Just("Le 4 déc. 2026, X <x@example.org> a écrit :".to_owned()),
            Just("On Mon, Dec 4, 2026 X <x@example.org>".to_owned()),
            Just("wrote:".to_owned()),
            Just("Le mer. 16 déc. 2026, Yasmine — Service <".to_owned()),
            Just("x@example.org> a écrit :".to_owned()),
            Just("-----Original Message-----".to_owned()),
            Just("From: X".to_owned()),
            Just("Sent: 4 Dec 2026".to_owned()),
        ], 0..12)) {
        let body = lines.join("\n");
        if let NewText::Trimmed(text) = new_text(&body) {
            prop_assert!(body.starts_with(&text));
            prop_assert!(text.trim().chars().count() >= 2);
            prop_assert_ne!(text.as_str(), body.trim_end());
        }
    }
}

/// Retest du 16 déc. : Gmail coupe aussi l'en-tête de citation juste avant l'adresse, quand le nom de l'expéditeur est
/// long (« Le …, Nom — Service < » puis « adresse> a écrit : ») ; la ligne restait dans le message affiché.
#[test]
fn ac_p1_t20_gmail_header_wrapped_before_address() {
    for body in [
        "Bien reçu\n\nLe mer. 16 déc. 2026, 13:25, Yasmine — Service d'aide <\nsupport@example.org> a écrit :\n\n> Salam\n",
        "Thanks\n\nOn Wed, Dec 16, 2026 at 1:25 PM Yasmine — Help desk <\nsupport@example.org> wrote:\n\n> Salam\n",
    ] {
        assert_eq!(shown(body), body.split("\n\n").next().unwrap_or_default(), "{body}");
    }
    // Espagnol et arabe, même coupure.
    for (body, kept) in [
        (
            "Gracias\n\nEl mié, 16 dic 2026 a las 13:25, Yasmine — Ayuda <\nsupport@example.org> escribió:\n> Salam",
            "Gracias",
        ),
        ("شكرا\n\nفي الأربعاء 16 ديسمبر 2026 13:25، ياسمين — الدعم <\nsupport@example.org> كتب:\n> سلام", "شكرا"),
    ] {
        assert_eq!(shown(body), kept, "{body}");
    }
    // Une phrase sur deux lignes, sans adresse, n'est pas un en-tête de citation.
    let sentence = "Le 3 mars, l'imam de la mosquée\na écrit :\nmerci pour les horaires";
    assert_eq!(new_text(sentence), NewText::Whole);
    // Relecture : la dernière ligne de l'expéditeur, suivie directement d'un en-tête sur une ligne, reste à lui.
    let fr = "Merci.\nLe Fajr du 12 est faux.\nLe mer. 16 déc. 2026 à 13:25, X <x@example.org> a écrit :\n> Salam";
    assert_eq!(shown(fr), "Merci.\nLe Fajr du 12 est faux.");
    let en =
        "Thanks.\nOn Friday the 12th it was wrong.\nOn Wed, Dec 16, 2026 at 1:25 PM X <x@example.org> wrote:\n> Salam";
    assert_eq!(shown(en), "Thanks.\nOn Friday the 12th it was wrong.");
    // Une vraie phrase dont la 2e ligne commence par une adresse n'est pas coupée.
    let quoted =
        "Bonjour,\nLe 3 mars, le trésorier\ntresorier@example.org a écrit :\n« merci »\nPouvez-vous corriger ?";
    assert_eq!(new_text(quoted), NewText::Whole);
    // Coupure sur « < » mais aucune adresse sur les deux lignes : pas un en-tête.
    assert_eq!(new_text("Merci\nLe 3 mars, l'imam <\na écrit :\nla suite"), NewText::Whole);
}
