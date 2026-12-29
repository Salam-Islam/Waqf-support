//! P2-T41 : langues proposées par l'organisation.

use domain::Locale;
use domain::languages::{Languages, LanguagesError, SHIPPED};

#[test]
fn ac_p2_t41_one_language_at_least_and_the_default_among_them() {
    let start = Languages::default();
    assert_eq!((start.codes(), start.default_code()), (vec!["fr", "ar", "en"], "fr"));
    let two = Languages::new(&["en", "ar", "en"], "en").unwrap();
    assert_eq!((two.codes(), two.default_code()), (vec!["ar", "en"], "en"));
    assert_eq!((two.find("ar"), two.find("fr"), two.find("AR")), (Some("ar"), None, None));
    assert_eq!(two.offered().iter().map(|l| l.dir).collect::<Vec<_>>(), ["rtl", "ltr"]);
    for (offered, default, error) in [
        (&[][..], "fr", LanguagesError::Empty),
        (&["fr", "xx"], "fr", LanguagesError::Unknown),
        (&["fr"], "xx", LanguagesError::Unknown),
        (&["fr"], "ar", LanguagesError::Default),
    ] {
        assert_eq!(Languages::new(offered, default), Err(error), "{offered:?} {default}");
    }
}

#[test]
fn ac_p2_t41_shipped_languages_are_written_the_right_way() {
    for language in &SHIPPED {
        let locale = Locale::parse(language.code).unwrap();
        assert_eq!(language.dir == "rtl", locale.is_rtl(), "{}", language.code);
    }
}
