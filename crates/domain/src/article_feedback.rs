//! « Cette page vous a-t-elle aidé ? » (P4-T2c, SPEC F-HC-3) : un oui ou un non, et un commentaire facultatif d'un
//! visiteur anonyme. Le commentaire peut nommer quelqu'un : il n'entre dans aucun journal.

use std::fmt;

use crate::limits;
use crate::response::forbidden;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FeedbackError {
    #[error("réponse attendue : oui ou non")]
    Answer,
    #[error("commentaire trop long")]
    TooLong,
}

/// Nettoyé comme un message du formulaire de contact (`ContactMessage`) : contrôles et contrôles bidirectionnels retirés,
/// liaisons (U+200C, U+200D) et émojis gardés, fins de ligne en `\n`, sans blancs autour. `Debug` le masque.
#[derive(Clone, PartialEq, Eq)]
pub struct FeedbackComment(String);

impl FeedbackComment {
    /// Rien de visible après nettoyage : pas de commentaire, et le vote reste.
    pub fn parse(typed: &str) -> Result<Option<Self>, FeedbackError> {
        let kept = |c: &char| {
            matches!(c, '\n' | '\t')
                || !(c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
        };
        let lines = typed.replace("\r\n", "\n").replace(['\u{2028}', '\u{2029}'], "\n");
        let text: String = lines.chars().filter(kept).collect();
        let text = text.trim();
        if text.chars().all(|c| c.is_whitespace() || forbidden(c)) {
            return Ok(None);
        }
        if text.chars().count() > limits::ARTICLE_FEEDBACK_COMMENT_MAX_CHARS {
            return Err(FeedbackError::TooLong);
        }
        Ok(Some(Self(text.to_owned())))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for FeedbackComment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FeedbackComment(<masqué>)")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
}

impl Answer {
    /// La valeur des deux boutons de la page.
    pub fn parse(value: &str) -> Result<Self, FeedbackError> {
        match value {
            "oui" => Ok(Self::Yes),
            "non" => Ok(Self::No),
            _ => Err(FeedbackError::Answer),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feedback {
    pub answer: Answer,
    pub comment: Option<FeedbackComment>,
}
