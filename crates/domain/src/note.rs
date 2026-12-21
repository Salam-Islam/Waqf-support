//! Note interne saisie par un agent (P1-T10, SPEC F-COLLAB-2) : lue par l'équipe seulement, jamais envoyée. Un type à
//! part de `ReplyBody` : la mise en file d'un email n'accepte qu'un `ReplyBody`, une note ne peut donc pas y entrer.
//! Même nettoyage qu'une réponse ; affichée avec la même mise en forme limitée (gras, listes, liens écrits en entier).

use crate::limits;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NoteBodyError {
    #[error("note vide")]
    Empty,
    #[error("note trop longue")]
    TooLong,
}

/// Contrôles bidirectionnels et autres caractères de contrôle retirés, sauf le retour à la ligne et la tabulation
/// (`\r\n` devient `\n`) ; au moins un caractère visible, au plus `NOTE_MAX_CHARS` caractères.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteBody(String);

impl NoteBody {
    pub fn parse(input: &str) -> Result<Self, NoteBodyError> {
        let kept = |c: &char| {
            matches!(c, '\n' | '\t')
                || !(c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
        };
        let text: String = input.replace("\r\n", "\n").chars().filter(kept).collect();
        if text.trim().is_empty() {
            return Err(NoteBodyError::Empty);
        }
        if text.chars().count() > limits::NOTE_MAX_CHARS {
            return Err(NoteBodyError::TooLong);
        }
        Ok(Self(text))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}
