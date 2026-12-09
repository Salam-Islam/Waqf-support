//! Commandes, événements et décision pure : `decide(&State, Command, now) -> Result<Decided, DomainError>`.
//! `apply` rejoue les événements d'une commande acceptée et augmente `version` d'exactement 1 (INV-3).

use crate::authz::{CanAdmin, CanAssign, CanIngest, CanNote, CanRecordSend, CanReply};
use crate::conversation::{
    Actor, ConversationStatus, DomainError, Outcome, Priority, Sensitivity, Trigger, transition,
};
use crate::ids::{AgentId, ConversationId, MessageId, TagId};
use crate::limits;
use crate::timestamp::Timestamp;
use crate::version::Version;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    pub(crate) id: ConversationId,
    pub(crate) status: ConversationStatus,
    pub(crate) sensitivity: Sensitivity,
    pub(crate) assignee: Option<AgentId>,
    pub(crate) priority: Priority,
    /// Emplacements fixes, sans doublon : borné par construction et sans allocation (vérifiable par Kani).
    pub(crate) tags: [Option<TagId>; limits::MAX_TAGS_PER_CONVERSATION],
    pub(crate) version: Version,
}

impl Conversation {
    /// Reconstitue une conversation lue en base (`store`, P0-T5c), sans passer par `apply`. Le statut lu en base n'y est
    /// entré que par `decide` et `apply` ; plus de `MAX_TAGS_PER_CONVERSATION` tags est une base incohérente.
    pub fn restore(
        id: ConversationId,
        status: ConversationStatus,
        sensitivity: Sensitivity,
        assignee: Option<AgentId>,
        priority: Priority,
        tags: &[TagId],
        version: Version,
    ) -> Result<Self, DomainError> {
        let mut slots = [None; limits::MAX_TAGS_PER_CONVERSATION];
        if tags.len() > slots.len() {
            return Err(DomainError::TooManyTags);
        }
        for (slot, tag) in slots.iter_mut().zip(tags) {
            *slot = Some(*tag);
        }
        Ok(Self { id, status, sensitivity, assignee, priority, tags: slots, version })
    }
    pub fn assignee(&self) -> Option<AgentId> {
        self.assignee
    }
    pub fn priority(&self) -> Priority {
        self.priority
    }
    pub fn tags(&self) -> impl Iterator<Item = TagId> + '_ {
        self.tags.iter().flatten().copied()
    }
    pub fn status(&self) -> ConversationStatus {
        self.status
    }
    pub fn sensitivity(&self) -> Sensitivity {
        self.sensitivity
    }
    pub fn version(&self) -> Version {
        self.version
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    NotOpened,
    /// En boîte : une conversation (emplacements de tags compris) pèse bien plus que `NotOpened`.
    Opened(Box<Conversation>),
}

/// Commandes. Chacune exige la capacité de `authz` qui l'autorise (SPEC §0). L'ouverture et `MarkSpamBySystem` (email
/// relevé dans les indésirables, F-MAIL-IN-1, refusé sur une demande sensible) viennent du job de réception (`CanIngest`).
/// Ni `Clone` ni `Copy`, comme les capacités qu'elles portent. `ReceiveMessage` : message du client rattaché à la
/// conversation (P1-T5), seulement si sa catégorie rouvre (P1-T4 `effects`).
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Open {
        cap: CanIngest,
        id: ConversationId,
        sensitivity: Sensitivity,
    },
    AddNote {
        cap: CanNote,
    },
    Assign {
        cap: CanAssign,
        agent: AgentId,
    },
    Tag {
        cap: CanAssign,
        tag: TagId,
    },
    /// Retire un tag (P1-T11b) ; refusée sans effet si la conversation ne l'a pas.
    Untag {
        cap: CanAssign,
        tag: TagId,
    },
    /// Change la priorité (P1-T11a) ; refusée sans effet si elle est déjà celle-là.
    SetPriority {
        cap: CanAssign,
        priority: Priority,
    },
    Snooze {
        cap: CanAssign,
        until: Timestamp,
    },
    Resolve {
        cap: CanAssign,
    },
    Reopen {
        cap: CanAssign,
    },
    Unsnooze {
        cap: CanAssign,
    },
    MarkSpam {
        cap: CanAssign,
    },
    /// Spam décidé par un admin : seule voie vers le spam d'une demande sensible (audit G6).
    MarkSpamByAdmin {
        cap: CanAdmin,
    },
    /// « Ce n'est pas un spam » : Spam vers Ouverte, par un admin seulement.
    NotSpam {
        cap: CanAdmin,
    },
    /// Assignation par un admin : seule voie de réassignation d'une demande sensible (audit G6).
    AssignByAdmin {
        cap: CanAdmin,
        agent: AgentId,
    },
    MarkSpamBySystem {
        cap: CanIngest,
    },
    ReceiveMessage {
        cap: CanIngest,
    },
    /// Réponse publique (P1-T9a), préparée sur la version `expected` : mise en file seulement, le statut ne change
    /// qu'à l'envoi réel (P1-T9b et T9c).
    SendPublicReply {
        cap: CanReply,
        expected: Version,
        message: MessageId,
    },
    /// La réponse `message` est réellement partie (P1-T9c, F-MAIL-OUT-5) : seul chemin d'envoi vers « en attente ».
    /// Émise par le travailleur d'envoi, sans version attendue : l'envoi a déjà eu lieu, il ne peut plus être refusé.
    RecordPublicReplySent {
        cap: CanRecordSend,
        message: MessageId,
    },
}

/// Événements : identifiants et énumérations seulement, aucune donnée personnelle (ARCHITECTURE §6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    ConversationOpened { id: ConversationId, sensitivity: Sensitivity },
    InternalNoteAdded { author: AgentId },
    Assigned { agent: AgentId },
    Tagged { tag: TagId },
    Untagged { tag: TagId },
    PriorityChanged { to: Priority },
    StatusChanged { to: ConversationStatus },
    PublicReplyQueued { author: AgentId, message: MessageId },
    PublicReplySent { message: MessageId },
}

/// Ce que `decide` a accepté : la conversation, la version sur laquelle la décision a été prise (`None` avant l'ouverture),
/// l'auteur tiré de la capacité de la commande et les événements. Champs privés : seul `decide` en fabrique, donc le store
/// n'écrit que des événements décidés ici, au nom de l'agent que l'autorisation a reconnu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decided {
    conversation: ConversationId,
    version: Option<Version>,
    actor: Actor,
    events: Vec<Event>,
}

impl Decided {
    pub fn conversation(&self) -> ConversationId {
        self.conversation
    }
    pub fn expected_version(&self) -> Option<Version> {
        self.version
    }
    pub fn actor(&self) -> Actor {
        self.actor
    }
    pub fn events(&self) -> &[Event] {
        &self.events
    }
}

/// Auteur d'une commande : l'agent de sa capacité ; le système pour la réception (`CanIngest`).
fn command_actor(command: &Command) -> Actor {
    match command {
        Command::Open { .. }
        | Command::MarkSpamBySystem { .. }
        | Command::ReceiveMessage { .. }
        | Command::RecordPublicReplySent { .. } => Actor::System,
        Command::MarkSpamByAdmin { cap } | Command::NotSpam { cap } | Command::AssignByAdmin { cap, .. } => {
            Actor::Agent(cap.agent())
        }
        Command::AddNote { cap } => Actor::Agent(cap.agent()),
        Command::SendPublicReply { cap, .. } => Actor::Agent(cap.agent()),
        Command::Assign { cap, .. }
        | Command::Tag { cap, .. }
        | Command::SetPriority { cap, .. }
        | Command::Untag { cap, .. }
        | Command::Snooze { cap, .. }
        | Command::Resolve { cap }
        | Command::Reopen { cap }
        | Command::Unsnooze { cap }
        | Command::MarkSpam { cap } => Actor::Agent(cap.agent()),
    }
}

/// Décide sans rien modifier. Une commande acceptée produit toujours au moins un événement.
pub fn decide(state: &State, command: Command, now: Timestamp) -> Result<Decided, DomainError> {
    let actor = command_actor(&command);
    match (state, &command) {
        (State::NotOpened, Command::Open { id, sensitivity, .. }) => {
            let events = vec![Event::ConversationOpened { id: *id, sensitivity: *sensitivity }];
            Ok(Decided { conversation: *id, version: None, actor, events })
        }
        (State::NotOpened, _) => Err(DomainError::NotOpened),
        (State::Opened(conversation), _) => {
            let events = decide_opened(conversation, command, now)?;
            Ok(Decided { conversation: conversation.id, version: Some(conversation.version), actor, events })
        }
    }
}

fn decide_opened(conversation: &Conversation, command: Command, now: Timestamp) -> Result<Vec<Event>, DomainError> {
    conversation.version.next().map_err(|_| DomainError::VersionOverflow)?;
    let trigger = match command {
        Command::Open { .. } => return Err(DomainError::AlreadyOpened),
        Command::AddNote { cap } => return Ok(vec![Event::InternalNoteAdded { author: cap.agent() }]),
        Command::SendPublicReply { cap, expected, message } => {
            return reply_event(conversation, &cap, expected, message);
        }
        Command::RecordPublicReplySent { message, .. } => return sent_events(conversation, message, now),
        Command::Assign { .. } | Command::MarkSpam { .. } if conversation.sensitivity == Sensitivity::Sensitive => {
            return Err(DomainError::SensitiveRequiresAdmin);
        }
        Command::Assign { agent, .. } | Command::AssignByAdmin { agent, .. }
            if conversation.assignee == Some(agent) =>
        {
            return Err(DomainError::NoChange);
        }
        Command::Assign { agent, .. } | Command::AssignByAdmin { agent, .. } => {
            return Ok(vec![Event::Assigned { agent }]);
        }
        Command::Tag { tag, .. } => return tag_event(conversation, tag).map(|event| vec![event]),
        Command::Untag { tag, .. } if !conversation.tags.contains(&Some(tag)) => return Err(DomainError::NoChange),
        Command::Untag { tag, .. } => return Ok(vec![Event::Untagged { tag }]),
        Command::SetPriority { priority, .. } if conversation.priority == priority => {
            return Err(DomainError::NoChange);
        }
        Command::SetPriority { priority, .. } => return Ok(vec![Event::PriorityChanged { to: priority }]),
        Command::Snooze { until, .. } => Trigger::Snooze { until },
        Command::Resolve { cap } => Trigger::Resolve { by: Actor::Agent(cap.agent()) },
        Command::Reopen { .. } => Trigger::Reopen,
        Command::Unsnooze { .. } => Trigger::Unsnooze,
        Command::MarkSpam { cap } => Trigger::MarkSpam { by: Actor::Agent(cap.agent()) },
        Command::MarkSpamByAdmin { cap } => Trigger::MarkSpam { by: Actor::Agent(cap.agent()) },
        Command::NotSpam { .. } => Trigger::NotSpam,
        Command::MarkSpamBySystem { .. } if conversation.sensitivity == Sensitivity::Sensitive => {
            return Err(DomainError::SensitiveNeverSpamBySystem);
        }
        Command::MarkSpamBySystem { .. } => Trigger::MarkSpam { by: Actor::System },
        Command::ReceiveMessage { .. } => Trigger::MessageReceived,
    };
    match transition(&conversation.status, &trigger, conversation.sensitivity, now)? {
        Outcome::Status(to) if to == conversation.status => Err(DomainError::NoChange),
        Outcome::Status(to) => Ok(vec![Event::StatusChanged { to }]),
        // Un message pour une conversation `Closed` en ouvre une nouvelle liée (`threading`) : jamais rattaché ici.
        Outcome::NewLinkedConversation => Err(DomainError::InvalidTransition),
    }
}

fn reply_event(
    conversation: &Conversation,
    cap: &CanReply,
    expected: Version,
    message: MessageId,
) -> Result<Vec<Event>, DomainError> {
    if expected != conversation.version {
        return Err(DomainError::StaleVersion);
    }
    match conversation.status {
        ConversationStatus::Spam { .. } | ConversationStatus::Closed { .. } => Err(DomainError::ReplyNotAllowed),
        _ => Ok(vec![Event::PublicReplyQueued { author: cap.agent(), message }]),
    }
}

/// Une réponse est partie : toujours le fait `PublicReplySent`, puis « en attente » si la table d'états le permet.
/// Une conversation devenue spam ou fermée depuis la mise en file garde son statut (le message est parti : le fait
/// s'écrit quand même, jamais une erreur qui laisserait un message envoyé sans trace).
fn sent_events(conversation: &Conversation, message: MessageId, now: Timestamp) -> Result<Vec<Event>, DomainError> {
    let mut events = vec![Event::PublicReplySent { message }];
    match transition(&conversation.status, &Trigger::PublicReplySent, conversation.sensitivity, now) {
        Ok(Outcome::Status(to)) if to != conversation.status => events.push(Event::StatusChanged { to }),
        Ok(_) | Err(DomainError::InvalidTransition) => {}
        Err(error) => return Err(error),
    }
    Ok(events)
}

fn tag_event(conversation: &Conversation, tag: TagId) -> Result<Event, DomainError> {
    if conversation.tags.contains(&Some(tag)) {
        Err(DomainError::NoChange)
    } else if !conversation.tags.contains(&None) {
        Err(DomainError::TooManyTags)
    } else {
        Ok(Event::Tagged { tag })
    }
}

/// Applique les événements d'une commande acceptée ; `version` augmente de 1 (une liste vide ne change rien).
pub fn apply(state: &State, events: &[Event]) -> Result<State, DomainError> {
    if events.len() > limits::MAX_EVENTS_PER_COMMAND {
        return Err(DomainError::TooManyEvents);
    }
    let mut conversation = match (state, events) {
        (_, []) => return Ok(state.clone()),
        (State::NotOpened, [Event::ConversationOpened { id, sensitivity }]) => {
            return Ok(State::Opened(Box::new(Conversation {
                id: *id,
                status: ConversationStatus::Open,
                sensitivity: *sensitivity,
                assignee: None,
                priority: Priority::Normal,
                tags: [None; limits::MAX_TAGS_PER_CONVERSATION],
                version: Version::INITIAL,
            })));
        }
        (State::NotOpened, [Event::ConversationOpened { .. }, ..]) => return Err(DomainError::AlreadyOpened),
        (State::NotOpened, _) => return Err(DomainError::NotOpened),
        (State::Opened(conversation), _) => conversation.clone(),
    };
    // `take` : borne connue à la compilation, la boucle reste petite pour Kani.
    for event in events.iter().take(limits::MAX_EVENTS_PER_COMMAND) {
        match event {
            Event::ConversationOpened { .. } => return Err(DomainError::AlreadyOpened),
            Event::InternalNoteAdded { .. } | Event::PublicReplyQueued { .. } | Event::PublicReplySent { .. } => {}
            Event::Assigned { agent } => conversation.assignee = Some(*agent),
            Event::PriorityChanged { to } => conversation.priority = *to,
            Event::Tagged { tag } => {
                tag_event(&conversation, *tag)?;
                if let Some(slot) = conversation.tags.iter_mut().find(|slot| slot.is_none()) {
                    *slot = Some(*tag);
                }
            }
            Event::Untagged { tag } => {
                if let Some(slot) = conversation.tags.iter_mut().find(|slot| **slot == Some(*tag)) {
                    *slot = None;
                }
            }
            Event::StatusChanged { to } => conversation.status = *to,
        }
    }
    conversation.version = conversation.version.next().map_err(|_| DomainError::VersionOverflow)?;
    Ok(State::Opened(conversation))
}
