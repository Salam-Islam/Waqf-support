//! Passage de l'IA (P6-T5b2) : ce qu'il propose, pourquoi il n'y a rien, et ce qu'il a coûté. Des mots fermés, sans contenu.

use std::collections::HashSet;
use std::fmt;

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
    /// Sujet réservé par l'organisation (P6-T10).
    Topic,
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
    pub const ALL: [Self; 11] = [
        Self::PrayerTime,
        Self::Religious,
        Self::MosqueAccount,
        Self::Topic,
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
            Self::Topic => "topic",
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

/// Question inventée d'un essai (P6-T7). `Debug` ne dit que sa taille : rien n'empêche d'y coller un vrai message.
#[derive(Clone, PartialEq, Eq)]
pub struct SandboxQuestion(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SandboxQuestionError {
    #[error("question vide")]
    Empty,
    #[error("question trop longue")]
    TooLong,
}

impl SandboxQuestion {
    pub fn parse(text: &str) -> Result<Self, SandboxQuestionError> {
        let text = text.replace("\r\n", "\n").replace('\0', "");
        let text = text.trim();
        if text.is_empty() {
            return Err(SandboxQuestionError::Empty);
        }
        if text.chars().count() > limits::AI_SANDBOX_QUESTION_MAX_CHARS {
            return Err(SandboxQuestionError::TooLong);
        }
        Ok(Self(text.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SandboxQuestion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SandboxQuestion({} octets)", self.0.len())
    }
}

/// Ce que l'IA écrit pour un agent (P6-T3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextKind {
    /// La traduction d'un message reçu : coupée s'il est trop long.
    Message,
    /// La traduction de la réponse de l'agent : entière, ou rien.
    Reply,
    /// Le résumé d'un échange.
    Summary,
}

/// Qui parle dans un échange à résumer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Voice {
    Contact,
    /// Une autre personne dans le fil, ou un expéditeur que rien ne prouve : ses mots ne passent pas pour ceux du contact.
    Other,
    Team,
}

/// Un message d'un échange à résumer. Pas de `Debug` : c'est du contenu.
#[derive(Clone, PartialEq, Eq)]
pub struct Turn {
    pub voice: Voice,
    pub text: String,
    /// La fin du message n'est pas dans `text`.
    pub cut: bool,
}

impl TextKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::Reply => "reply",
            Self::Summary => "summary",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        [Self::Message, Self::Reply, Self::Summary].into_iter().find(|kind| kind.as_str() == raw)
    }
}
