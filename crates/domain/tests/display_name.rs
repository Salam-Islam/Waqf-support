//! P0-T8a : nom affiché d'un agent, saisi à l'enrôlement et montré aux autres agents (relecture de sécurité, M2).

use domain::{DisplayName, DisplayNameError, limits};

#[test]
fn ac_p0_t8a_display_name_trimmed_and_bounded() {
    assert_eq!(DisplayName::parse("  Aïcha Benali \t").map(|n| n.as_str().to_owned()), Ok("Aïcha Benali".to_owned()));
    assert_eq!(DisplayName::parse(""), Err(DisplayNameError::Empty));
    assert_eq!(DisplayName::parse("   "), Err(DisplayNameError::Empty));
    let longest = "é".repeat(limits::AGENT_DISPLAY_NAME_MAX_CHARS);
    assert!(DisplayName::parse(&longest).is_ok(), "la limite compte les caractères, pas les octets");
    assert_eq!(DisplayName::parse(&format!("{longest}e")), Err(DisplayNameError::TooLong));
}

#[test]
fn ac_p0_t8a_display_name_arabic_accepted() {
    for name in ["عائشة بن علي", "محمد", "مِيلاد", "سلام Salam", "عبد\u{200c}الله", "لا\u{200d}م"]
    {
        assert_eq!(DisplayName::parse(name).map(|n| n.as_str().to_owned()), Ok(name.to_owned()), "{name:?}");
    }
}

#[test]
fn ac_p0_t8a_display_name_refuses_line_breaks_and_controls() {
    for name in ["Aïcha\nAdmin", "Aï\rcha", "A\u{0}b", "A\u{7f}b", "A\u{85}b", "A\u{2028}b", "A\u{2029}b"] {
        assert_eq!(DisplayName::parse(name), Err(DisplayNameError::Forbidden), "{name:?}");
    }
}

#[test]
fn ac_p0_t8a_display_name_refuses_bidi_and_invisible_marks() {
    let marks =
        ['\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}'];
    for mark in marks.into_iter().chain(['\u{200b}', '\u{2060}', '\u{feff}']) {
        let name = format!("محمد{mark}nimda");
        assert_eq!(DisplayName::parse(&name), Err(DisplayNameError::Forbidden), "U+{:04X}", u32::from(mark));
    }
}

/// Audit du 22 déc. 2026 (T11) : deux noms qui se lisent pareil, ou un nom qui s'affiche vide. Les liants restent admis entre
/// deux lettres d'une écriture qui s'en sert (arabe, persan, écritures indiennes) : ailleurs, ils ne se voient pas.
#[test]
fn ac_p0_t8a_display_name_refuses_lookalike_invisibles() {
    let hidden = [
        '\u{00ad}',
        '\u{034f}',
        '\u{061c}',
        '\u{115f}',
        '\u{1160}',
        '\u{17b4}',
        '\u{17b5}',
        '\u{180e}',
        '\u{200e}',
        '\u{200f}',
        '\u{2061}',
        '\u{2064}',
        '\u{206a}',
        '\u{206f}',
        '\u{2800}',
        '\u{3164}',
        '\u{fe00}',
        '\u{fe0f}',
        '\u{ffa0}',
        '\u{fffc}',
        '\u{e0041}',
    ];
    for mark in hidden {
        for name in [format!("Amina{mark}"), format!("محمد{mark}علي"), mark.to_string()] {
            assert_eq!(DisplayName::parse(&name), Err(DisplayNameError::Forbidden), "U+{:04X}", u32::from(mark));
        }
    }
    for joiner in ['\u{200c}', '\u{200d}'] {
        for name in [
            format!("Amina{joiner}"),
            format!("Am{joiner}ina"),
            format!("É{joiner}a"),
            format!("{joiner}محمد"),
            format!("محمد{joiner}"),
            format!("محمد{joiner} علي"),
            format!("محمد{joiner}{joiner}علي"),
            format!("محمد{joiner}Ali"),
            joiner.to_string(),
        ] {
            assert_eq!(DisplayName::parse(&name), Err(DisplayNameError::Forbidden), "{name:?}");
        }
        assert!(DisplayName::parse(&format!("क्{joiner}ष")).is_ok());
    }
}

#[test]
fn ac_p0_t8a_display_name_debug_hides_value() {
    let name = DisplayName::parse("Aïcha").map(|n| format!("{n:?}"));
    assert_eq!(name.as_deref(), Ok("DisplayName(<masqué>)"));
}
