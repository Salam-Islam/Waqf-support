//! P1-T16d (SPEC F-CONTACT-1) : ce qu'un agent écrit dans une fiche contact.

use domain::contact_card::{ContactNotes, MosqueRef};
use domain::display_name::DisplayNameError;
use domain::limits;
use domain::note::NoteBodyError;

#[test]
fn ac_p1_t16_card_notes_are_cleaned_and_bounded() {
    let parsed = |text: &str| ContactNotes::parse(text).map(|notes| notes.as_str().to_owned());
    assert_eq!(parsed("  Imam.\r\n\u{202e}Appeler le soir\u{0} \n"), Ok("Imam.\nAppeler le soir".to_owned()));
    assert_eq!(parsed(" \r\n\u{202e}"), Err(NoteBodyError::Empty));
    let longest = "é".repeat(limits::CONTACT_NOTES_MAX_CHARS);
    assert_eq!(parsed(&format!(" {longest} ")), Ok(longest.clone()));
    assert_eq!(parsed(&format!("{longest}é")), Err(NoteBodyError::TooLong));
    assert_eq!(format!("{:?}", ContactNotes::parse("Imam")), "Ok(ContactNotes(<masqué>))");
}

#[test]
fn ac_p1_t16_card_mosque_is_one_visible_line() {
    let parsed = |text: &str| MosqueRef::parse(text).map(|mosque| mosque.as_str().to_owned());
    assert_eq!(parsed("  mosquee-des-lilas "), Ok("mosquee-des-lilas".to_owned()));
    assert_eq!(parsed(" "), Err(DisplayNameError::Empty));
    assert_eq!(parsed("a\nb"), Err(DisplayNameError::Forbidden));
    assert_eq!(parsed("a\u{202e}b"), Err(DisplayNameError::Forbidden));
}
