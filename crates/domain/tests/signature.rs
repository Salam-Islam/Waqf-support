//! P2-T32b : la signature de l'équipe, texte brut borné, sans contrôle ni marque bidirectionnelle.

use domain::signature::{Signature, SignatureError, Signatures};
use domain::{Locale, limits};

#[test]
fn ac_p2_t32_signature_is_trimmed_and_blank_lines_are_folded() {
    let parsed = Signature::parse("  Support du Waqf \r\n\r\n   \r\n example.org  \r\n");
    assert_eq!(parsed.as_ref().ok().and_then(Signature::text), Some("Support du Waqf\nexample.org"));
    for empty in ["", "   ", "\r\n\n"] {
        assert_eq!(Signature::parse(empty).ok().and_then(|s| s.text().map(str::to_owned)), None, "{empty:?}");
        assert!(Signature::parse(empty).is_ok());
    }
}

#[test]
fn ac_p2_t32_signature_limits() {
    let four = "a\nb\nc\nd";
    assert!(Signature::parse(four).is_ok());
    assert_eq!(Signature::parse("a\nb\nc\nd\ne"), Err(SignatureError::TooManyLines));
    // Les lignes vides repliées ne comptent pas.
    assert!(Signature::parse("a\n\nb\n\nc\n\nd\n\n").is_ok());
    let max = "é".repeat(limits::TEAM_SIGNATURE_MAX_CHARS);
    assert!(Signature::parse(&format!("  {max}  ")).is_ok());
    assert_eq!(Signature::parse(&format!("{max}é")), Err(SignatureError::TooLong));
}

#[test]
fn ac_p2_t32_signature_refuses_controls_and_bidi() {
    for bad in ["a\tb", "a\rb", "a\0", "a\u{7f}", "a\u{85}b", "a\u{2028}b", "a\u{2029}b", "\u{202E}a", "a\u{2066}"] {
        assert_eq!(Signature::parse(bad), Err(SignatureError::Forbidden), "{bad:?}");
    }
}

#[test]
fn ac_p2_t32_signature_by_reply_language() -> Result<(), Box<dyn std::error::Error>> {
    let parse = |texts| Signatures::parse(texts).map_err(|error| format!("{error:?}"));
    let all = parse(["Français", "العربية", "English"])?;
    for (language, expected) in [("fr", "Français"), ("ar", "العربية"), ("en", "English"), ("tr", "English")] {
        assert_eq!(all.for_locale(&Locale::parse(language)?), Some(expected), "{language}");
    }
    let one = parse(["Français", "", ""])?;
    assert_eq!(one.for_locale(&Locale::parse("ar")?), None);
    assert_eq!(one.texts(), [Some("Français"), None, None]);
    assert_eq!(Signatures::default().texts(), [None, None, None]);
    assert_eq!(Signatures::parse(["", "a\tb", ""]), Err((1, SignatureError::Forbidden)));
    Ok(())
}
