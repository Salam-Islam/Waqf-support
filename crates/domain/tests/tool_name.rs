//! P2-T35a : le nom de l'outil, une ligne de texte brut bornée.

use domain::display_name::DisplayNameError;
use domain::limits;
use domain::tool_name::ToolName;

#[test]
fn ac_p2_t35_name_is_one_trimmed_line() {
    let name = ToolName::parse("  Aide <Exemple> \r\n");
    assert_eq!(name.as_ref().map(ToolName::as_str), Ok("Aide <Exemple>"));
    assert_eq!(name.as_ref().map(ToolName::chosen), Ok(Some("Aide <Exemple>")));
    // Invisible : le nom paraîtrait vide.
    for bad in ["\u{200B}", "\u{3164}", "\u{FEFF}a", "a\nb", "a\tb", "a\0", "\u{202E}a", "a\u{2066}"] {
        assert_eq!(ToolName::parse(bad), Err(DisplayNameError::Forbidden), "{bad:?}");
    }
    let max = "é".repeat(limits::TOOL_NAME_MAX_CHARS);
    assert!(ToolName::parse(&format!(" {max} ")).is_ok());
    assert_eq!(ToolName::parse(&format!("{max}é")), Err(DisplayNameError::TooLong));
}

#[test]
fn ac_p2_t35_empty_name_is_the_original_one() {
    for empty in ["", "   ", "\r\n"] {
        assert_eq!(ToolName::parse(empty), Ok(ToolName::default()), "{empty:?}");
    }
    assert_eq!((ToolName::default().chosen(), ToolName::default().as_str()), (None, "Waqf Support"));
}
