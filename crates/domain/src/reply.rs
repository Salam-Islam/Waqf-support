//! Corps d'une réponse publique saisi par un agent (P1-T9a) : texte brut seulement, jamais interprété comme HTML.

use crate::limits;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ReplyBodyError {
    #[error("réponse vide")]
    Empty,
    #[error("réponse trop longue")]
    TooLong,
}

/// Contrôles bidirectionnels (U+202A à U+202E, U+2066 à U+2069) et autres caractères de contrôle retirés, sauf le
/// retour à la ligne et la tabulation (`\r\n` devient `\n`) ; au moins un caractère visible, au plus
/// `REPLY_MAX_CHARS` caractères.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyBody(String);

impl ReplyBody {
    pub fn parse(input: &str) -> Result<Self, ReplyBodyError> {
        let kept = |c: &char| {
            matches!(c, '\n' | '\t')
                || !(c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
        };
        let text: String = input.replace("\r\n", "\n").chars().filter(kept).collect();
        if text.trim().is_empty() {
            return Err(ReplyBodyError::Empty);
        }
        if text.chars().count() > limits::REPLY_MAX_CHARS {
            return Err(ReplyBodyError::TooLong);
        }
        Ok(Self(text))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}
