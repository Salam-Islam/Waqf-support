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
/// Les liants de l'arabe et du persan (ZWNJ U+200C, ZWJ U+200D) sont gardés entre deux lettres d'une telle écriture : ils y
/// changent la forme des lettres. Ailleurs, rien ne les montre.
#[derive(Clone, PartialEq, Eq)]
pub struct DisplayName(String);

/// Contrôles, séparateurs de ligne, marques de direction, et invisibles qui peuvent faire passer un nom pour un autre (par
/// exemple U+202E, qui inverse l'affichage de la suite) ou le laisser vide à l'écran (U+3164).
fn forbidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}'
            | '\u{fff0}'..='\u{fffc}' | '\u{e0000}'..='\u{e0fff}')
}

/// Un liant (U+200C, U+200D) qui n'est pas entre deux caractères d'une écriture non latine : il ne change rien à l'écran.
fn loose_joiner(name: &str) -> bool {
    let joins = |c: char| !matches!(c, '\u{200c}' | '\u{200d}') && u32::from(c) >= 0x590 && !c.is_whitespace();
    let mut chars = name.chars().peekable();
    let mut before = None;
    while let Some(c) = chars.next() {
        if matches!(c, '\u{200c}' | '\u{200d}')
            && !(before.is_some_and(joins) && chars.peek().is_some_and(|after| joins(*after)))
        {
            return true;
        }
        before = Some(c);
    }
    false
}

impl DisplayName {
    pub fn parse(input: &str) -> Result<Self, DisplayNameError> {
        let name = input.trim();
        if name.is_empty() {
            return Err(DisplayNameError::Empty);
        }
        if name.chars().any(forbidden) || loose_joiner(name) {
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
