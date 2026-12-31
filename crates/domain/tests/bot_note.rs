//! Note de l'équipe sur un bloc du bot (P5-T7).

use domain::bot::note::{BlockNote, TooLong};
use domain::limits;

fn text(input: &str) -> Result<Option<String>, TooLong> {
    Ok(BlockNote::parse(input)?.map(|note| note.as_str().to_owned()))
}

#[test]
fn ac_p5_t7_note_cleaned_and_bounded() {
    assert_eq!(text(" Voir\r\navec\u{202E} Aïcha\u{7} \n"), Ok(Some("Voir\navec Aïcha".to_owned())));
    for empty in ["", " \n\t ", "\u{202E}"] {
        assert_eq!(text(empty), Ok(None));
    }
    // Comptée en caractères, sans les blancs autour.
    let most = "ن".repeat(limits::BOT_NOTE_MAX_CHARS);
    assert_eq!(text(&format!("  {most} ")), Ok(Some(most.clone())));
    assert_eq!(text(&format!("{most}ن")), Err(TooLong));
    assert_eq!(text(&"a".repeat(limits::NOTE_MAX_CHARS + 1)), Err(TooLong));
    // Jamais dans un journal.
    assert_eq!(format!("{:?}", BlockNote::parse("secret")), "Ok(Some(BlockNote(<masquée>)))");
}
