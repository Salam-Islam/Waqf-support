//! P4-T2c : ce qu'un visiteur peut envoyer. Données inventées.

use domain::article_feedback::{Answer, FeedbackComment, FeedbackError};
use domain::limits::ARTICLE_FEEDBACK_COMMENT_MAX_CHARS as MAX;

#[test]
fn ac_p4_t2c_answer_is_yes_or_no() {
    assert_eq!(Answer::parse("oui"), Ok(Answer::Yes));
    assert_eq!(Answer::parse("non"), Ok(Answer::No));
    for other in ["", "Oui", "yes", "oui "] {
        assert_eq!(Answer::parse(other), Err(FeedbackError::Answer), "{other}");
    }
}

#[test]
fn ac_p4_t2c_comment_bounded_and_clean() -> Result<(), FeedbackError> {
    for blank in ["", "  \r\n\t ", "\0\u{202E}", "\u{200B}\u{200D} "] {
        assert_eq!(FeedbackComment::parse(blank)?, None, "{blank:?}");
    }
    for (typed, kept) in [
        ("  un\r\ndeux ❤️ ", "un\ndeux ❤️"),
        ("a\0b\rc\u{202E}d\u{2067}e", "abcde"),
        ("un\u{2028}deux", "un\ndeux"),
        // Persan (liaison nulle) et émojis composés : gardés.
        ("می\u{200C}خواهم 👨\u{200D}👩\u{200D}👧 🤷\u{200D}♂️", "می\u{200C}خواهم 👨\u{200D}👩\u{200D}👧 🤷\u{200D}♂️"),
    ] {
        assert_eq!(FeedbackComment::parse(typed)?.as_ref().map(FeedbackComment::as_str), Some(kept), "{typed:?}");
    }
    assert!(FeedbackComment::parse(&"é".repeat(MAX))?.is_some());
    assert_eq!(FeedbackComment::parse(&"é".repeat(MAX + 1)), Err(FeedbackError::TooLong));
    Ok(())
}

#[test]
fn ac_p4_t2c_comment_never_in_debug() -> Result<(), FeedbackError> {
    let said = FeedbackComment::parse("motcache")?;
    assert_eq!(format!("{said:?}"), "Some(FeedbackComment(<masqué>))");
    Ok(())
}
