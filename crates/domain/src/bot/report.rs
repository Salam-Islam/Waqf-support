//! Signaler un texte du bot (P5-T5d, F-BOT-8, BOT §13) : un membre de l'équipe dit ce qui ne va pas dans un bloc, un rédacteur
//! dit ce qu'il en a fait.

use crate::note::NoteBody;
use crate::{Locale, limits};

/// Ce qui ne va pas, en liste fermée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportReason {
    /// Faux, ou plus vrai.
    Outdated,
    /// Le visiteur a dû écrire à l'équipe alors que le bot pouvait répondre.
    NoAnswer,
    /// La traduction dans cette langue ne dit pas la même chose.
    Translation(Locale),
}

impl ReportReason {
    pub fn code(self) -> &'static str {
        match self {
            Self::Outdated => "outdated",
            Self::NoAnswer => "no_answer",
            Self::Translation(_) => "translation",
        }
    }

    pub fn locale(self) -> Option<Locale> {
        match self {
            Self::Translation(locale) => Some(locale),
            Self::Outdated | Self::NoAnswer => None,
        }
    }

    /// Une langue sans « traduction », ou l'inverse : illisible.
    pub fn read(code: &str, locale: Option<Locale>) -> Option<Self> {
        match (code, locale) {
            ("outdated", None) => Some(Self::Outdated),
            ("no_answer", None) => Some(Self::NoAnswer),
            ("translation", Some(locale)) => Some(Self::Translation(locale)),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("commentaire trop long")]
pub struct CommentTooLong;

/// Précision facultative, lue par l'équipe seulement : même nettoyage qu'une note, au plus `BOT_REPORT_COMMENT_MAX_CHARS`. Ni
/// dans l'audit, ni dans les journaux.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportComment(String);

impl ReportComment {
    /// `None` : rien d'écrit.
    pub fn parse(input: &str) -> Result<Option<Self>, CommentTooLong> {
        if input.trim().is_empty() {
            return Ok(None);
        }
        let text = match NoteBody::parse(input.trim()) {
            Ok(note) => note.as_str().trim().to_owned(),
            Err(crate::note::NoteBodyError::Empty) => return Ok(None),
            Err(crate::note::NoteBodyError::TooLong) => return Err(CommentTooLong),
        };
        if text.chars().count() > limits::BOT_REPORT_COMMENT_MAX_CHARS {
            return Err(CommentTooLong);
        }
        Ok(Some(Self(text)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// La suite donnée ; définitive : un texte encore faux se signale à nouveau.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportOutcome {
    Fixed,
    /// Écarté : le texte est déjà à jour.
    UpToDate,
    /// Écarté : un autre signalement le dit déjà.
    Duplicate,
    /// Écarté : le texte est voulu ainsi.
    Intended,
}

impl ReportOutcome {
    pub const ALL: [Self; 4] = [Self::Fixed, Self::UpToDate, Self::Duplicate, Self::Intended];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fixed => "fixed",
            Self::UpToDate => "up_to_date",
            Self::Duplicate => "duplicate",
            Self::Intended => "intended",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|outcome| outcome.as_str() == text)
    }
}
