//! Modèle de référence de la machine à états, pour les tests et les preuves Kani (jamais compilé en production).
//!
//! `TABLE` recopie cellule par cellule la table d'ARCHITECTURE §5, indépendamment du `match` de `transition()` :
//! si les deux divergent, un test ou une preuve échoue.

use crate::conversation::{Actor, ConversationStatus, DomainError, Outcome, Trigger};
use crate::decide::{Command, Event, SinceQueued, State, apply, decide};
use crate::timestamp::Timestamp;

/// Statut sans ses données (ligne de la table).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Open,
    Pending,
    Snoozed,
    Resolved,
    Closed,
    Spam,
}

/// Une cellule : `No` = « — », `To` = statut d'arrivée, `Same` = « Spam (silencieux) », `Linked` = « nouvelle conversation liée ».
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cell {
    No,
    To(Kind),
    Same,
    Linked,
}

use Cell::{Linked, No, Same, To};
use Kind::{Closed, Open, Pending, Resolved, Snoozed, Spam};

/// Colonnes : `MessageReceived`, `PublicReplySent`, `Snooze`, `Timer`, `Unsnooze`, `Resolve`, `AutoResolve`, `AutoClose`,
/// `Reopen`, `MarkSpam`, `NotSpam`, `PublicReplyFailed`.
pub const TABLE: [(Kind, [Cell; 12]); 6] = [
    (Open, [To(Open), To(Pending), To(Snoozed), No, No, To(Resolved), No, No, No, To(Spam), No, To(Open)]),
    (Pending, [To(Open), To(Pending), To(Snoozed), No, No, To(Resolved), To(Resolved), No, No, To(Spam), No, To(Open)]),
    (
        Snoozed,
        [To(Open), To(Pending), To(Snoozed), To(Open), To(Open), To(Resolved), No, No, No, To(Spam), No, To(Open)],
    ),
    (Resolved, [To(Open), To(Pending), No, No, No, No, No, To(Closed), To(Open), To(Spam), No, To(Open)]),
    (Closed, [Linked, No, No, No, No, No, No, No, No, No, No, No]),
    (Spam, [Same, No, No, No, No, No, No, No, No, No, To(Open), No]),
];

pub fn kind(status: &ConversationStatus) -> Kind {
    match status {
        ConversationStatus::Open => Open,
        ConversationStatus::Pending { .. } => Pending,
        ConversationStatus::Snoozed { .. } => Snoozed,
        ConversationStatus::Resolved { .. } => Resolved,
        ConversationStatus::Closed { .. } => Closed,
        ConversationStatus::Spam { .. } => Spam,
    }
}

pub fn column(trigger: &Trigger) -> usize {
    match trigger {
        Trigger::MessageReceived => 0,
        Trigger::PublicReplySent => 1,
        Trigger::Snooze { .. } => 2,
        Trigger::Timer => 3,
        Trigger::Unsnooze => 4,
        Trigger::Resolve { .. } => 5,
        Trigger::AutoResolve => 6,
        Trigger::AutoClose => 7,
        Trigger::Reopen => 8,
        Trigger::MarkSpam { .. } => 9,
        Trigger::NotSpam => 10,
        Trigger::PublicReplyFailed => 11,
    }
}

pub fn cell(from: Kind, trigger: &Trigger) -> Cell {
    let row = TABLE.iter().find(|(k, _)| *k == from).map(|(_, cells)| cells);
    row.and_then(|cells| cells.get(column(trigger))).copied().unwrap_or(No)
}

/// Résultat attendu : la cellule de la table, puis les conditions écrites sous la table (`*`, `**`, « Open si t ≥ until »).
pub fn expected(from: &ConversationStatus, trigger: &Trigger, now: Timestamp) -> Result<Outcome, DomainError> {
    let target = match cell(kind(from), trigger) {
        No => return Err(DomainError::InvalidTransition),
        Same => return Ok(Outcome::Status(*from)),
        Linked => return Ok(Outcome::NewLinkedConversation),
        To(target) => target,
    };
    let status = match (target, trigger, from) {
        (Open, Trigger::Timer, ConversationStatus::Snoozed { until }) if now < *until => {
            return Err(DomainError::InvalidTransition);
        }
        (Open, _, _) => ConversationStatus::Open,
        (Pending, _, _) => ConversationStatus::Pending { since: now },
        (Snoozed, Trigger::Snooze { until }, _) if *until <= now => return Err(DomainError::SnoozeNotInFuture),
        (Snoozed, Trigger::Snooze { until }, _) => ConversationStatus::Snoozed { until: *until },
        (Resolved, Trigger::Resolve { by }, _) => ConversationStatus::Resolved { at: now, by: *by },
        (Resolved, Trigger::AutoResolve, _) => ConversationStatus::Resolved { at: now, by: Actor::System },
        (Closed, _, _) => ConversationStatus::Closed { at: now },
        (Spam, Trigger::MarkSpam { by }, _) => ConversationStatus::Spam { at: now, by: *by },
        _ => return Err(DomainError::InvalidTransition),
    };
    Ok(Outcome::Status(status))
}

/// L'événement de table que déclenche une commande, s'il y en a un.
pub fn trigger_of(command: &Command) -> Option<Trigger> {
    match command {
        Command::Snooze { until, .. } => Some(Trigger::Snooze { until: *until }),
        Command::Resolve { cap } => Some(Trigger::Resolve { by: Actor::Agent(cap.agent()) }),
        Command::Reopen { .. } => Some(Trigger::Reopen),
        Command::Unsnooze { .. } => Some(Trigger::Unsnooze),
        Command::WakeSnoozed => Some(Trigger::Timer),
        Command::AutoResolve { .. } => Some(Trigger::AutoResolve),
        Command::AutoClose { .. } => Some(Trigger::AutoClose),
        Command::MarkSpam { cap } => Some(Trigger::MarkSpam { by: Actor::Agent(cap.agent()) }),
        Command::NotSpam { .. } => Some(Trigger::NotSpam),
        Command::MarkSpamBySystem { .. } => Some(Trigger::MarkSpam { by: Actor::System }),
        Command::ReceiveMessage { .. } => Some(Trigger::MessageReceived),
        // La réponse ne change le statut qu'à l'envoi réel (`RecordPublicReplySent`, P1-T9c) : pas à la mise en file.
        Command::RecordPublicReplySent { since: SinceQueued::Nothing, .. } => Some(Trigger::PublicReplySent),
        Command::RecordPublicReplyFailed { .. } | Command::RecordPublicReplyBounced { .. } => {
            Some(Trigger::PublicReplyFailed)
        }
        Command::RecordPublicReplySent { since: SinceQueued::Superseded, .. }
        | Command::Open { .. }
        | Command::AddNote { .. }
        | Command::Assign { .. }
        | Command::Route { .. }
        | Command::Unassign { .. }
        | Command::ReleaseAssignee
        | Command::Tag { .. }
        | Command::TagByBot { .. }
        | Command::SetPriority { .. }
        | Command::SetPriorityBySystem { .. }
        | Command::SetLanguage { .. }
        | Command::LinkBulletin { .. }
        | Command::Classify { .. }
        | Command::SetLanguageFromEmail { .. }
        | Command::Untag { .. }
        | Command::SendPublicReply { .. } => None,
    }
}

/// `decide` puis `apply`, comme le fera la couche de persistance.
pub fn execute(state: &State, command: Command, now: Timestamp) -> Result<(State, Vec<Event>), DomainError> {
    let events = decide(state, command, now)?.events().to_vec();
    let next = apply(state, &events)?;
    Ok((next, events))
}
