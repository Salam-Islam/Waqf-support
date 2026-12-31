//! Note de l'équipe sur un bloc du bot (P5-T7, BOT §16) : lue par qui suit le bot, jamais par un visiteur, et hors du contenu du bot.

use std::fmt;

use crate::limits;
use crate::note::{NoteBody, NoteBodyError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("note trop longue")]
pub struct TooLong;

/// Même nettoyage qu'une note interne, sans blancs autour, `BOT_NOTE_MAX_CHARS` au plus.
#[derive(Clone, PartialEq, Eq)]
pub struct BlockNote(String);

impl BlockNote {
    /// `None` : rien d'écrit, donc pas de note.
    pub fn parse(input: &str) -> Result<Option<Self>, TooLong> {
        let text = match NoteBody::parse(input) {
            Ok(body) => body.as_str().trim().to_owned(),
            Err(NoteBodyError::Empty) => return Ok(None),
            Err(NoteBodyError::TooLong) => return Err(TooLong),
        };
        if text.chars().count() > limits::BOT_NOTE_MAX_CHARS { Err(TooLong) } else { Ok(Some(Self(text))) }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for BlockNote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BlockNote(<masquée>)")
    }
}
