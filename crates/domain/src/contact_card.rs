//! Fiche contact corrigée par un agent (P1-T16d, SPEC F-CONTACT-1) : nom, langue, mosquée liée, notes de l'équipe.

use std::fmt;

use crate::display_name::{DisplayName, DisplayNameError};
use crate::note::{NoteBody, NoteBodyError};
use crate::{Locale, limits};

/// Mosquée liée : son identifiant dans l'outil de la mosquée, texte libre d'une ligne aux règles d'un nom affiché.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MosqueRef(DisplayName);

impl MosqueRef {
    pub fn parse(input: &str) -> Result<Self, DisplayNameError> {
        DisplayName::parse(input).map(Self)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

/// Notes de l'équipe sur la personne : même nettoyage qu'une note interne, sans blancs autour, `CONTACT_NOTES_MAX_CHARS` au plus.
#[derive(Clone, PartialEq, Eq)]
pub struct ContactNotes(String);

impl ContactNotes {
    pub fn parse(input: &str) -> Result<Self, NoteBodyError> {
        let text = NoteBody::parse(input)?.as_str().trim().to_owned();
        if text.chars().count() > limits::CONTACT_NOTES_MAX_CHARS {
            return Err(NoteBodyError::TooLong);
        }
        Ok(Self(text))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ContactNotes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ContactNotes(<masqué>)")
    }
}

/// Un champ de la fiche : laissé tel quel (même s'il ne suit pas les règles d'une saisie : il vient d'un email), vidé, ou écrit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Field<T> {
    Keep,
    Clear,
    Set(T),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardEdit {
    pub name: Field<DisplayName>,
    pub language: Field<Locale>,
    pub mosque: Field<MosqueRef>,
    pub notes: Field<ContactNotes>,
}
