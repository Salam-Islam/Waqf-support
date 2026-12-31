//! P2-T35a : le nom de l'outil, une ligne de texte brut bornée.

use domain::Locale;
use domain::display_name::DisplayNameError;
use domain::limits;
use domain::tool_name::ToolName;

#[test]
fn ac_p2_t35_name_is_one_trimmed_line() {
    let name = ToolName::parse("  Aide <Exemple> \r\n");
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
    let named = |tool: &ToolName, lang: &str| Locale::parse(lang).map(|lang| tool.in_language(&lang).to_owned());
    let origin = ToolName::default();
    assert_eq!(origin.chosen(), None);
    // Le nom d'origine s'écrit comme sur les pages (P1-T22t) ; un nom choisi, tel quel dans toutes les langues.
    for (lang, name) in [("fr", "Waqf Support"), ("en", "Waqf Support"), ("de", "Waqf Support"), ("ar", "دعم الوقف")]
    {
        assert_eq!(named(&origin, lang).as_deref(), Ok(name), "{lang}");
        assert_eq!(ToolName::parse("Aide").map(|tool| named(&tool, lang)), Ok(Ok("Aide".to_owned())), "{lang}");
    }
}
