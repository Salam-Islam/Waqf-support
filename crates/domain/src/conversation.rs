//! Machine à états d'une conversation (ARCHITECTURE §5). La table n'est codée qu'ici, dans `transition()`.

use crate::ids::AgentId;
use crate::timestamp::Timestamp;

/// Auteur d'un statut `Resolved` ou `Spam` : un agent, ou le système (job, classification à la réception).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Actor {
    Agent(AgentId),
    System,
}

/// Demande sensible (SPEC F-SENSITIVE) : jamais résolue automatiquement, jamais sans quatre yeux.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sensitivity {
    Normal,
    Sensitive,
}

/// Priorité d'une conversation (table `conv_priority`) : une valeur parmi quatre, jamais un nombre libre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    Low,
    Normal,
    High,
    Urgent,
}

impl Priority {
    pub const ALL: [Self; 4] = [Self::Low, Self::Normal, Self::High, Self::Urgent];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Normal => "normal",
            Self::High => "high",
            Self::Urgent => "urgent",
        }
    }

    /// Valeur d'un formulaire ou de la base : une des quatre écritures exactes, rien d'autre.
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == text)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConversationStatus {
    Open,
    /// En attente du client depuis `since` (dernière réponse envoyée).
    Pending {
        since: Timestamp,
    },
    Snoozed {
        until: Timestamp,
    },
    Resolved {
        at: Timestamp,
        by: Actor,
    },
    Closed {
        at: Timestamp,
    },
    Spam {
        at: Timestamp,
        by: Actor,
    },
}

/// Les colonnes de la table d'ARCHITECTURE §5.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// Message du client.
    MessageReceived,
    /// Réponse publique effectivement envoyée (pas sa mise en file).
    PublicReplySent,
    Snooze {
        until: Timestamp,
    },
    /// Échéance de la mise en attente : n'agit que si l'instant courant a atteint `until`.
    Timer,
    Unsnooze,
    Resolve {
        by: Actor,
    },
    /// Job d'auto-résolution (délai décidé par l'appelant, P2-T4).
    AutoResolve,
    /// Job de clôture (délai décidé par l'appelant, P2-T4).
    AutoClose,
    Reopen,
    MarkSpam {
        by: Actor,
    },
    NotSpam,
}

/// Ce que produit une transition acceptée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Nouveau statut (éventuellement identique : message reçu sur un spam, sans bruit).
    Status(ConversationStatus),
    /// Message reçu sur une conversation `Closed` : il ouvre une nouvelle conversation liée (F-MAIL-IN-9).
    NewLinkedConversation,
}

/// Erreurs du domaine. Aucune ne contient de donnée personnelle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DomainError {
    #[error("transition refusée par la table des statuts")]
    InvalidTransition,
    #[error("une demande sensible exige une 2ᵉ validation pour être résolue")]
    SensitiveRequiresFourEyes,
    #[error("une demande sensible n'est jamais résolue automatiquement")]
    SensitiveNeverAutoResolved,
    /// Un faux positif du filtre anti-spam ne doit jamais cacher un signalement grave : un agent tranche.
    #[error("une demande sensible n'est jamais classée en spam par le système")]
    SensitiveNeverSpamBySystem,
    /// Classer en spam ou réassigner une demande sensible : réservé à l'admin (audit G6).
    #[error("sur une demande sensible, cette action est réservée à un administrateur")]
    SensitiveRequiresAdmin,
    #[error("la fin de la mise en attente doit être dans le futur")]
    SnoozeNotInFuture,
    #[error("conversation pas encore ouverte")]
    NotOpened,
    #[error("conversation déjà ouverte")]
    AlreadyOpened,
    #[error("la commande ne change rien")]
    NoChange,
    #[error("trop de tags sur la conversation")]
    TooManyTags,
    #[error("version maximale atteinte")]
    VersionOverflow,
    #[error("trop d'événements pour une seule commande")]
    TooManyEvents,
    /// La commande a été préparée sur une autre version de la conversation (K4 : une réponse par version).
    #[error("version périmée")]
    StaleVersion,
    #[error("on ne répond pas à une conversation en spam ou fermée")]
    ReplyNotAllowed,
}

/// La table d'ARCHITECTURE §5. `now` sert d'horodatage au nouveau statut et à l'échéance de `Timer`.
pub fn transition(
    status: &ConversationStatus,
    trigger: &Trigger,
    sensitivity: Sensitivity,
    now: Timestamp,
) -> Result<Outcome, DomainError> {
    use ConversationStatus as S;
    use Trigger as T;
    let sensitive = sensitivity == Sensitivity::Sensitive;
    let active = matches!(status, S::Open | S::Pending { .. } | S::Snoozed { .. });
    let next = match (status, trigger) {
        (S::Closed { .. }, T::MessageReceived) => return Ok(Outcome::NewLinkedConversation),
        (S::Spam { .. }, T::MessageReceived) => *status,
        (S::Spam { .. }, T::NotSpam)
        | (S::Resolved { .. }, T::Reopen)
        | (S::Snoozed { .. }, T::Unsnooze)
        | (S::Open | S::Pending { .. } | S::Snoozed { .. } | S::Resolved { .. }, T::MessageReceived) => S::Open,
        (S::Closed { .. } | S::Spam { .. }, _) => return Err(DomainError::InvalidTransition),
        (_, T::PublicReplySent) => S::Pending { since: now },
        (_, T::MarkSpam { by }) => S::Spam { at: now, by: *by },
        (S::Resolved { .. }, T::AutoClose) => S::Closed { at: now },
        (S::Snoozed { until }, T::Timer) if now >= *until => S::Open,
        (S::Pending { .. }, T::AutoResolve) if sensitive => return Err(DomainError::SensitiveNeverAutoResolved),
        (S::Pending { .. }, T::AutoResolve) => S::Resolved { at: now, by: Actor::System },
        (_, T::Snooze { until }) if active && *until <= now => return Err(DomainError::SnoozeNotInFuture),
        (_, T::Snooze { until }) if active => S::Snoozed { until: *until },
        // `*` de la table : la 2ᵉ validation (`CanResolveSensitive`) arrive avec P2-T9 ; d'ici là, refus.
        (_, T::Resolve { .. }) if active && sensitive => return Err(DomainError::SensitiveRequiresFourEyes),
        (_, T::Resolve { by }) if active => S::Resolved { at: now, by: *by },
        _ => return Err(DomainError::InvalidTransition),
    };
    Ok(Outcome::Status(next))
}
