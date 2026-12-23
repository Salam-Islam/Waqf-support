//! Nom affiché d'un agent (« parse, don't validate ») : saisi à l'enrôlement, montré aux autres agents (FR, AR, EN).

use std::fmt;

use crate::{limits, response};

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

/// Contrôles et caractères invisibles (la liste des réponses, `response`) : ils peuvent faire passer un nom pour un autre (par
/// exemple U+202E, qui inverse l'affichage de la suite) ou le laisser vide à l'écran (U+3164). Les liants ont leur règle.
fn forbidden(c: char) -> bool {
    c.is_control() || (response::forbidden(c) && !joiner(c))
}

fn joiner(c: char) -> bool {
    matches!(c, '\u{200c}' | '\u{200d}')
}

/// Lettre d'une écriture dont les lettres se lient (arabe, syriaque, N'Ko, mongol, écritures indiennes), ou le signe indien
/// qui supprime la voyelle, après lequel un liant choisit la forme.
fn joins(c: char) -> bool {
    let script = matches!(c, '\u{600}'..='\u{77f}' | '\u{7c0}'..='\u{7ff}' | '\u{860}'..='\u{dff}' | '\u{1800}'..='\u{18af}'
        | '\u{fb50}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}');
    let virama = matches!(
        c,
        '\u{94d}'
            | '\u{9cd}'
            | '\u{a4d}'
            | '\u{acd}'
            | '\u{b4d}'
            | '\u{bcd}'
            | '\u{c4d}'
            | '\u{ccd}'
            | '\u{d4d}'
            | '\u{dca}'
    );
    script && (c.is_alphabetic() || virama)
}

/// Un liant (U+200C, U+200D) qui n'est pas entre deux telles lettres : il ne change rien à l'écran.
fn loose_joiner(name: &str) -> bool {
    let mut chars = name.chars().peekable();
    let mut before = None;
    while let Some(c) = chars.next() {
        if joiner(c) && !(before.is_some_and(joins) && chars.peek().is_some_and(|after| joins(*after))) {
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
