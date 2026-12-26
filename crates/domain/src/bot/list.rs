//! Listes sans demande (P5-T16, F-BOT-17, BOT §17) : ce qui n'attend pas de réponse (une idée, par exemple) y est rangé. Ni
//! échéance, ni assignation, ni alerte : une entrée n'a qu'un état, une note, et parfois des doublons rangés sous elle.

use super::{BotError, one_line};
use crate::limits;

/// Nom que l'équipe donne à une liste, vu d'elle seule : une ligne, sans blanc au bord.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListName(String);

impl ListName {
    pub fn parse(input: &str) -> Result<Self, BotError> {
        one_line(input.trim(), limits::BOT_LIST_NAME_MAX_CHARS).map(Self)
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// État d'une entrée ; tous les passages sont permis, l'équipe peut se raviser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryStatus {
    New,
    /// « Retenue » : l'équipe veut la faire.
    Selected,
    Done,
    /// « Écartée ».
    Discarded,
}

impl EntryStatus {
    pub const ALL: [Self; 4] = [Self::New, Self::Selected, Self::Done, Self::Discarded];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Selected => "selected",
            Self::Done => "done",
            Self::Discarded => "discarded",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|status| status.as_str() == text)
    }
}
