//! P1-T10 : texte d'une note interne, nettoyé et borné à la frontière.

use domain::limits;
use domain::note::{NoteBody, NoteBodyError};

#[test]
fn ac_p1_t10_note_body_parsed() {
    let body = NoteBody::parse("Vu avec **Karim**\r\n\u{202E}gnp.exe\t<b>ok</b>\u{7}").unwrap();
    assert_eq!(body.as_str(), "Vu avec **Karim**\ngnp.exe\t<b>ok</b>");
    assert_eq!(NoteBody::parse(" \n\u{2066}\t"), Err(NoteBodyError::Empty));
    assert_eq!(NoteBody::parse(""), Err(NoteBodyError::Empty));
    assert!(NoteBody::parse(&"ن".repeat(limits::NOTE_MAX_CHARS)).is_ok());
    assert_eq!(NoteBody::parse(&"ن".repeat(limits::NOTE_MAX_CHARS + 1)), Err(NoteBodyError::TooLong));
}
