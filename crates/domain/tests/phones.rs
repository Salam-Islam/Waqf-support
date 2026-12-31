//! Numéros de téléphone isolés à l'affichage (P1-T22w) : rien n'est ajouté ni perdu.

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
    ] {
        assert_eq!(found(text), expected, "{text}");
    }
}

#[test]
fn ac_p1_t22_phone_bounds_of_eight_and_eighteen_digits() {
    assert_eq!(found("+1234567"), Vec::<&str>::new());
    assert_eq!(found("+12345678"), vec!["+12345678"]);
    assert_eq!(found("01234567"), vec!["01234567"]);
    assert_eq!(found("0123456"), Vec::<&str>::new());
    assert_eq!(found("+123456789012345678"), vec!["+123456789012345678"]);
}

proptest! {
    #[test]
    fn ac_p1_t22_phone_pieces_rebuild_the_text(text in "[0-9+ ().\\-a-zء-ي/\\n]{0,80}") {
        prop_assert_eq!(phones(&text).iter().map(|(_, piece)| *piece).collect::<String>(), text);
    }
}
