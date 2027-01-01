//! Numéros de téléphone isolés à l'affichage (P1-T22x) : rien n'est ajouté ni perdu.

use domain::richtext::phones;
use proptest::prelude::*;

fn found(text: &str) -> Vec<&str> {
    phones(text).into_iter().filter(|(phone, _)| *phone).map(|(_, piece)| piece).collect()
}

#[test]
fn ac_p1_t22_phone_numbers_are_found() {
    for (text, expected) in [
        ("Appelez +33 6 12 34 56 78.", vec!["+33 6 12 34 56 78"]),
        ("اتصل على 06 12 34 56 78 اليوم", vec!["06 12 34 56 78"]),
        ("(+212) puis +212-6.12.34.56", vec!["+212-6.12.34.56"]),
        ("0612345678 et 01 23 45 67 89", vec!["0612345678", "01 23 45 67 89"]),
        ("+1234567, 0123456", vec![]),
        ("+1 (555) 123-4567 )", vec!["+1 (555) 123-4567"]),
        ("ref 1006 12 34 56 78, a0612345678, /0612345678, x=0612345678", vec![]),
        ("+1234567890123456789", vec![]),
        ("le 31/12/2026 à 16:00, WS-0012", vec![]),
        ("0612345678 09:00-12:00", vec!["0612345678"]),
        ("0612345678 (24/7)", vec!["0612345678"]),
        ("+33612345678 0612345678", vec!["+33612345678", "0612345678"]),
        ("06 12 34 56 78 - 01 23 45 67 89", vec!["06 12 34 56 78", "01 23 45 67 89"]),
        ("06 12 34 56 78 01 23 45 67 89", vec!["06 12 34 56 78", "01 23 45 67 89"]),
        ("01 23 45 67 08", vec!["01 23 45 67 08"]),
        ("(06) 12 34 56 78", vec!["(06) 12 34 56 78"]),
        ("(0612345678)", vec!["0612345678"]),
        ("le 01.02.2026 - 03.04.2026", vec!["01.02.2026", "03.04.2026"]),
        ("0612345678:", vec![]),
        ("06 12 34 56 78, merci", vec!["06 12 34 56 78"]),
    ] {
        assert_eq!(found(text), expected, "{text}");
    }
}

/// Un texte fait d'un numéro donne un seul morceau : aucun morceau vide autour.
#[test]
fn ac_p1_t22_phone_number_alone_is_one_piece() {
    assert_eq!(phones("0612345678"), vec![(true, "0612345678")]);
    assert_eq!(phones("(0612345678"), vec![(false, "("), (true, "0612345678")]);
}

#[test]
fn ac_p1_t22_phone_bounds_of_eight_and_eighteen_digits() {
    assert_eq!(found("+1234567"), Vec::<&str>::new());
    assert_eq!(found("+12345678"), vec!["+12345678"]);
    assert_eq!(found("01234567"), vec!["01234567"]);
    assert_eq!(found("0123456"), Vec::<&str>::new());
    assert_eq!(found("+123456789012345678"), vec!["+123456789012345678"]);
}

#[test]
fn ac_p1_t22_phone_long_runs_stay_bounded() {
    // 200 000 caractères « 0 0 0… », la taille d'un email admis : la lecture reste linéaire.
    let text = "0 ".repeat(100_000);
    assert_eq!(phones(&text).iter().map(|(_, piece)| *piece).collect::<String>(), text);
}

proptest! {
    #[test]
    fn ac_p1_t22_phone_pieces_rebuild_the_text(text in "[0-9+ ().\\-a-zء-ي/\\n]{0,80}") {
        prop_assert_eq!(phones(&text).iter().map(|(_, piece)| *piece).collect::<String>(), text);
    }
}
