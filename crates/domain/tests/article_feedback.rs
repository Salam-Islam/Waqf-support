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
    for blank in ["", "  \r\n\t "] {
        assert_eq!(FeedbackComment::parse(blank)?, None);
    }
    let said = FeedbackComment::parse("  un\r\ndeux ❤️ ")?;
    assert_eq!(said.as_ref().map(FeedbackComment::as_str), Some("un\ndeux ❤️"));
    assert!(FeedbackComment::parse(&"é".repeat(MAX))?.is_some());
    assert_eq!(FeedbackComment::parse(&"é".repeat(MAX + 1)), Err(FeedbackError::TooLong));
    for hidden in ["a\0b", "a\rb", "a\u{202E}b"] {
        assert_eq!(FeedbackComment::parse(hidden), Err(FeedbackError::ForbiddenChar), "{hidden:?}");
    }
    Ok(())
}
