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

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("délai d'annulation trop long")]
pub struct CancelWindowTooLong;

/// Délai d'annulation d'une réponse mise en file, en secondes (P1-T9c5) : de 0 (aucune annulation) à
/// `REPLY_CANCEL_WINDOW_MAX_SECS` ; `REPLY_CANCEL_WINDOW_SECS` sans réglage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CancelWindow(u64);

impl CancelWindow {
    pub fn parse(secs: u64) -> Result<Self, CancelWindowTooLong> {
        if secs > limits::REPLY_CANCEL_WINDOW_MAX_SECS {
            return Err(CancelWindowTooLong);
        }
        Ok(Self(secs))
    }

    pub fn secs(self) -> u64 {
        self.0
    }
}

impl Default for CancelWindow {
    fn default() -> Self {
        Self(limits::REPLY_CANCEL_WINDOW_SECS)
    }
}
