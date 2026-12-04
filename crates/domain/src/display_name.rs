//! Nom affiché d'un agent (« parse, don't validate ») : saisi à l'enrôlement, montré aux autres agents (FR, AR, EN).

use std::fmt;

use crate::limits;

/// Pourquoi un nom est refusé. Ne contient jamais le nom reçu (donnée personnelle).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DisplayNameError {
    #[error("nom vide")]
    Empty,
    #[error("nom trop long")]
    TooLong,
    /// Retour à la ligne, caractère de contrôle, marque d'inversion de sens ou caractère invisible.
    #[error("caractère interdit dans le nom")]
    Forbidden,
}

/// Nom affiché, sans espaces autour, de 1 à `limits::AGENT_DISPLAY_NAME_MAX_CHARS` caractères.
/// Les liants de l'arabe et du persan (ZWNJ U+200C, ZWJ U+200D) sont gardés : ils changent la forme des lettres.
#[derive(Clone, PartialEq, Eq)]
pub struct DisplayName(String);

/// Contrôles, séparateurs de ligne, marques bidi d'insertion et d'isolement, et invisibles qui peuvent faire passer
/// un nom pour un autre (par exemple U+202E, qui inverse l'affichage de la suite).
fn forbidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        || matches!(c, '\u{200b}' | '\u{2060}' | '\u{feff}')
}

impl DisplayName {
    pub fn parse(input: &str) -> Result<Self, DisplayNameError> {
        let name = input.trim();
        if name.is_empty() {
            return Err(DisplayNameError::Empty);
        }
        if name.chars().any(forbidden) {
            return Err(DisplayNameError::Forbidden);
        }
        if name.chars().count() > limits::AGENT_DISPLAY_NAME_MAX_CHARS {
            return Err(DisplayNameError::TooLong);
        }
        Ok(Self(name.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for DisplayName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DisplayName(<masqué>)")
    }
}
