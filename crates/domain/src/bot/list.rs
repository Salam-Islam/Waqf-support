//! Listes sans demande (P5-T16, F-BOT-17, BOT §17) : ce qui n'attend pas de réponse (une idée, par exemple) y est rangé. Ni
//! échéance, ni assignation, ni alerte : une entrée n'a qu'un état, une note, et parfois des doublons rangés sous elle.

use super::graph::joined::Joined;
use super::graph::trail::Trail;
use super::{BotError, one_line};
use crate::proof_of_work::{ChallengeCrypto, ProofError, SolvedChallenge, verify};
use crate::{Locale, limits};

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

/// Pourquoi un envoi vers une liste est refusé avant toute lecture de la base. Ne contient jamais ce qui a été reçu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ListRefusal {
    /// Champ caché rempli, comme au formulaire.
    #[error("champ piège rempli")]
    Trap,
    #[error(transparent)]
    Proof(#[from] ProofError),
    /// Langue, version ou bloc illisible, ou aucune réponse : la page n'envoie jamais cela.
    #[error("envoi incomplet")]
    Incomplete,
}

/// Ce que le navigateur envoie depuis un bloc Liste (P5-T16b), tel que reçu. Pas de `Debug` : contient les réponses.
pub struct ListSubmission {
    pub locale: String,
    /// Version et bloc, dans l'écriture de [`Trail`] que la page tient déjà pour le lien « Écrire à l'équipe » de cet écran.
    pub from: String,
    pub joined: Joined,
    /// Champ caché du formulaire, vide chez une vraie personne.
    pub trap: String,
    pub challenge: String,
    pub solution: String,
}

impl ListSubmission {
    /// La preuve avant le contenu, comme `Submission::admit`.
    pub fn admit(self, crypto: &dyn ChallengeCrypto) -> Result<AdmittedEntry, ListRefusal> {
        if !self.trap.is_empty() {
            return Err(ListRefusal::Trap);
        }
        let proof = verify(&self.challenge, &self.solution, crypto)?;
        let (locale, trail) = (Locale::parse(&self.locale).ok(), Trail::parse(&self.from));
        let (locale, trail) = locale.zip(trail).ok_or(ListRefusal::Incomplete)?;
        if self.joined.answers().is_empty() {
            return Err(ListRefusal::Incomplete);
        }
        Ok(AdmittedEntry { locale, trail, joined: self.joined, proof })
    }
}

/// Envoi dont la preuve de travail est vérifiée : seul [`ListSubmission::admit`] en crée. Le chemin et les réponses restent à juger
/// sur la version suivie, la preuve à consommer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedEntry {
    locale: Locale,
    trail: Trail,
    joined: Joined,
    proof: SolvedChallenge,
}

impl AdmittedEntry {
    pub fn locale(&self) -> Locale {
        self.locale
    }
    pub fn trail(&self) -> &Trail {
        &self.trail
    }
    pub fn joined(&self) -> &Joined {
        &self.joined
    }
    pub fn proof(&self) -> &SolvedChallenge {
        &self.proof
    }
}
