//! Passage de l'IA (P6-T5b2) : ce qu'il propose, pourquoi il n'y a rien, et ce qu'il a coûté. Des mots fermés, sans contenu.

use std::collections::HashSet;

use crate::limits;
use crate::search::normalize;

/// Ce que l'IA propose à l'agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Proposal {
    Answer,
    /// Une question à poser au contact, sans source.
    Question,
}

impl Proposal {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Answer => "answer",
            Self::Question => "question",
        }
    }
}

/// Pourquoi il n'y a pas de brouillon : l'agent écrit comme d'habitude. Liste fermée, reprise par la base et par l'écran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reason {
    PrayerTime,
    Religious,
    /// Compte ou propriété d'une mosquée (F-SENSITIVE-3).
    MosqueAccount,
    /// Aucune fiche ne répond à la demande.
    NotCovered,
    /// L'IA n'a pas compris la demande, ou y lit de la colère : une personne répond mieux.
    Unclear,
    /// Demande vide, ou trop longue pour le modèle.
    Unreadable,
    /// La réponse du modèle n'a pas passé les vérifications.
    Refused,
    /// Le budget du jour est dépensé.
    Budget,
    /// Le modèle ne répond pas.
    Unavailable,
    /// Le service s'est arrêté pendant le passage.
    Interrupted,
}

impl Reason {
    pub const ALL: [Self; 10] = [
        Self::PrayerTime,
        Self::Religious,
        Self::MosqueAccount,
        Self::NotCovered,
        Self::Unclear,
        Self::Unreadable,
        Self::Refused,
        Self::Budget,
        Self::Unavailable,
        Self::Interrupted,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PrayerTime => "prayer_time",
            Self::Religious => "religious",
            Self::MosqueAccount => "mosque_account",
            Self::NotCovered => "not_covered",
            Self::Unclear => "unclear",
            Self::Unreadable => "unreadable",
            Self::Refused => "refused",
            Self::Budget => "budget",
            Self::Unavailable => "unavailable",
            Self::Interrupted => "interrupted",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|reason| reason.as_str() == text)
    }
}

/// Appels et jetons dépensés, par un passage ou dans un jour UTC.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub calls: u32,
    pub input_tokens: u32,
    pub output_tokens: u32,
}

/// La réponse `sent` vient-elle du brouillon `draft` ? Elle en reprend `AI_BORROWED_WORDS` mots de suite, ou tout s'il est plus
/// court : corriger un mot ne l'efface pas, tout réécrire si. Casse, accents et ponctuation ne comptent pas.
#[must_use]
pub fn borrows(sent: &str, draft: &str) -> bool {
    let [sent, draft] = [sent, draft].map(normalize);
    let words = |text: &str| -> Vec<String> {
        text.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).map(str::to_owned).collect()
    };
    let (sent, draft) = (words(&sent), words(&draft));
    let run = draft.len().min(limits::AI_BORROWED_WORDS);
    if run == 0 {
        return false;
    }
    let runs: HashSet<&[String]> = draft.windows(run).collect();
    sent.windows(run).any(|words| runs.contains(words))
}
