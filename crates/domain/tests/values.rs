//! P0-T2b : `Locale`, `Timestamp` et `Version`.

use std::time::Duration;

use domain::{Locale, LocaleError, Timestamp, TimestampError, Version, VersionError, limits};
use proptest::prelude::*;

fn locale(input: &str) -> Result<String, LocaleError> {
    Locale::parse(input).map(|l| l.as_str().to_string())
}

#[test]
fn ac_p0_t2_locale_normalizes_to_language_code() {
    for (input, expected) in [
        ("fr", "fr"),
        ("FR", "fr"),
        ("fr-FR", "fr"),
        ("ar_MA", "ar"),
        ("AR-ma", "ar"),
        ("zh-Hant-TW", "zh"),
        ("ckb", "ckb"),
        ("ckb-Arab-IQ", "ckb"),
        ("zz", "zz"),
    ] {
        assert_eq!(locale(input), Ok(expected.to_string()), "entrée : {input}");
    }
}

#[test]
fn ac_p0_t2_locale_rejects_invalid() {
    let too_long = format!("fr-{}", "a".repeat(40));
    let cases: Vec<(String, LocaleError)> = vec![
        (String::new(), LocaleError::InvalidLanguage),
        ("f".into(), LocaleError::InvalidLanguage),
        ("french".into(), LocaleError::InvalidLanguage),
        ("fr1".into(), LocaleError::InvalidLanguage),
        ("1f".into(), LocaleError::InvalidLanguage),
        ("-fr".into(), LocaleError::InvalidLanguage),
        (" fr".into(), LocaleError::InvalidLanguage),
        ("fr ".into(), LocaleError::InvalidLanguage),
        ("\u{0639}\u{0631}".into(), LocaleError::InvalidLanguage),
        ("fr\n".into(), LocaleError::InvalidLanguage),
        ("fr-".into(), LocaleError::InvalidSubtag),
        ("fr--FR".into(), LocaleError::InvalidSubtag),
        ("fr-FR ".into(), LocaleError::InvalidSubtag),
        ("fr-F\u{e9}".into(), LocaleError::InvalidSubtag),
        ("fr-abcdefghi".into(), LocaleError::InvalidSubtag),
        ("fr-FR\n".into(), LocaleError::InvalidSubtag),
        (too_long, LocaleError::TooLong),
    ];
    for (input, expected) in cases {
        assert_eq!(Locale::parse(&input).map(|l| l.to_string()), Err(expected), "entrée : {input:?}");
    }
}

/// Une langue à la fois : chaque code RTL demandé par le propriétaire a son propre test.
fn assert_rtl(code: &str) {
    for input in [code.to_string(), code.to_ascii_uppercase(), format!("{code}-XX")] {
        assert!(Locale::parse(&input).is_ok_and(|l| l.is_rtl()), "{input} devrait être de droite à gauche");
    }
}

#[test]
fn ac_p0_t2_locale_rtl_ar() {
    assert_rtl("ar");
}
#[test]
fn ac_p0_t2_locale_rtl_fa() {
    assert_rtl("fa");
}
#[test]
fn ac_p0_t2_locale_rtl_he() {
    assert_rtl("he");
}
#[test]
fn ac_p0_t2_locale_rtl_ur() {
    assert_rtl("ur");
}
#[test]
fn ac_p0_t2_locale_rtl_ps() {
    assert_rtl("ps");
}
#[test]
fn ac_p0_t2_locale_rtl_sd() {
    assert_rtl("sd");
}
#[test]
fn ac_p0_t2_locale_rtl_ug() {
    assert_rtl("ug");
}
#[test]
fn ac_p0_t2_locale_rtl_ckb() {
    assert_rtl("ckb");
}
#[test]
fn ac_p0_t2_locale_rtl_dv() {
    assert_rtl("dv");
}
#[test]
fn ac_p0_t2_locale_rtl_yi() {
    assert_rtl("yi");
}

#[test]
fn ac_p0_t2_locale_ltr_languages_are_not_rtl() {
    for code in ["fr", "en", "es", "tr", "de", "id", "ms", "bn", "ru", "ku", "zz"] {
        assert!(!Locale::parse(code).expect("code valide").is_rtl(), "{code} ne doit pas être RTL");
    }
}

proptest! {
    #[test]
    fn prop_locale_parse_idempotent(input in "[A-Za-z]{2,3}([-_][A-Za-z0-9]{1,8}){0,3}") {
        let first = Locale::parse(&input).map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert_eq!(Locale::parse(first.as_str()), Ok(first.clone()));
        prop_assert_eq!(first.as_str(), first.as_str().to_ascii_lowercase());
        prop_assert!((2..=3).contains(&first.as_str().len()));
    }

    #[test]
    fn prop_locale_parse_total(input in "\\PC{0,60}") {
        if let Ok(l) = Locale::parse(&input) {
            prop_assert!(l.as_str().chars().all(|c| c.is_ascii_lowercase()));
        }
    }
}

#[test]
fn ac_p0_t2_timestamp_bounds() {
    let (min, max) = (limits::TIMESTAMP_MIN_UNIX_MICROS, limits::TIMESTAMP_MAX_UNIX_MICROS);
    assert_eq!(min, 0);
    assert_eq!(max, 253_402_300_799_999_999); // 9999-12-31T23:59:59.999999 UTC
    assert_eq!(Timestamp::from_unix_micros(min).map(|t| t.as_unix_micros()), Ok(min));
    assert_eq!(Timestamp::from_unix_micros(max).map(|t| t.as_unix_micros()), Ok(max));
    for bad in [-1, min - 1, max + 1, i64::MIN, i64::MAX] {
        assert_eq!(Timestamp::from_unix_micros(bad), Err(TimestampError::OutOfRange), "{bad}");
    }
}

#[test]
fn ac_p0_t2_timestamp_elapsed_durations() {
    let t = |m| Timestamp::from_unix_micros(m).expect("dans les bornes");
    let start = t(1_000_000);
    assert_eq!(start.checked_add(Duration::from_hours(168)), Ok(t(1_000_000 + 168 * 3600 * 1_000_000)));
    assert_eq!(start.checked_sub(Duration::from_secs(1)), Ok(t(0)));
    assert_eq!(start.checked_sub(Duration::from_micros(1_000_001)), Err(TimestampError::OutOfRange));
    assert_eq!(start.checked_add(Duration::from_nanos(1_999)), Ok(t(1_000_001))); // tronqué à la microseconde
    assert_eq!(start.checked_add(Duration::MAX), Err(TimestampError::OutOfRange));
    let max = t(limits::TIMESTAMP_MAX_UNIX_MICROS);
    assert_eq!(max.checked_add(Duration::from_micros(1)), Err(TimestampError::OutOfRange));
    assert_eq!(max.checked_add(Duration::ZERO), Ok(max));
    assert_eq!(t(5_000_000).duration_since(t(2_000_000)), Some(Duration::from_secs(3)));
    assert_eq!(t(2_000_000).duration_since(t(2_000_000)), Some(Duration::ZERO));
    assert_eq!(t(2_000_000).duration_since(t(5_000_000)), None);
}

proptest! {
    #[test]
    fn prop_timestamp_add_then_sub_roundtrip(micros in 0i64..=limits::TIMESTAMP_MAX_UNIX_MICROS, delta in 0u64..=u64::MAX / 2) {
        let t = Timestamp::from_unix_micros(micros).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let d = Duration::from_micros(delta);
        if let Ok(later) = t.checked_add(d) {
            prop_assert!(later >= t);
            prop_assert_eq!(later.duration_since(t), Some(d));
            prop_assert_eq!(later.checked_sub(d), Ok(t));
        } else {
            prop_assert!(i128::from(micros) + i128::from(delta) > i128::from(limits::TIMESTAMP_MAX_UNIX_MICROS));
        }
    }
}

#[test]
fn ac_p0_t2_version_starts_at_zero_and_increments_by_one() {
    assert_eq!(Version::INITIAL.get(), 0);
    assert_eq!(Version::INITIAL.next().map(|v| v.get()), Ok(1));
    assert_eq!(Version::new(41).and_then(|v| v.next()).map(|v| v.get()), Ok(42));
    assert_eq!(Version::new(7).map(|v| v.to_string()), Ok("7".to_string()));
}

#[test]
fn ac_p0_t2_version_overflow_is_an_error_not_a_panic() {
    let last = Version::new(limits::VERSION_MAX).expect("la limite est valide");
    assert_eq!(last.next(), Err(VersionError::OutOfRange));
    let before = Version::new(limits::VERSION_MAX - 1).expect("valide");
    assert_eq!(before.next(), Ok(last));
    assert_eq!(Version::new(limits::VERSION_MAX + 1), Err(VersionError::OutOfRange));
    assert_eq!(Version::new(u64::MAX), Err(VersionError::OutOfRange));
}
