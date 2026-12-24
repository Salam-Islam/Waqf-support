//! « Cette page vous a-t-elle aidé ? » (P4-T2c, SPEC F-HC-3) : un oui ou un non, et un commentaire facultatif d'un
//! visiteur anonyme. Le commentaire peut nommer quelqu'un : il n'entre dans aucun journal.

use crate::limits;
use crate::response::check_chars;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FeedbackError {
    #[error("réponse attendue : oui ou non")]
    Answer,
    #[error("commentaire trop long")]
    TooLong,
    #[error("caractère de contrôle, de direction ou invisible")]
    ForbiddenChar,
}

/// Fins de ligne en `\n`, sans blancs autour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedbackComment(String);

impl FeedbackComment {
    /// Vide : pas de commentaire.
    pub fn parse(typed: &str) -> Result<Option<Self>, FeedbackError> {
        let text = typed.replace("\r\n", "\n");
        let text = text.trim();
        if text.is_empty() {
            return Ok(None);
        }
        if text.chars().count() > limits::ARTICLE_FEEDBACK_COMMENT_MAX_CHARS {
            return Err(FeedbackError::TooLong);
        }
        check_chars(text).map_err(|_| FeedbackError::ForbiddenChar)?;
        Ok(Some(Self(text.to_owned())))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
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
