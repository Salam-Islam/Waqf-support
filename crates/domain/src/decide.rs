//! Commandes, événements et décision pure : `decide(&State, Command, now) -> Result<Decided, DomainError>`.
//! `apply` rejoue les événements d'une commande acceptée et augmente `version` d'exactement 1 (INV-3).

use crate::authz::{CanAssign, CanIngest, CanNote, CanReception, CanRecordSend, CanReply};
use crate::catalogue::CatalogueField;
use crate::conversation::{Actor, ConversationStatus, DomainError, Outcome, Priority, Trigger, transition};
use crate::ids::{AgentId, BulletinId, CatalogueItemId, ConversationId, MessageId, RuleId, TagId};
use crate::limits;
use crate::locale::Locale;
use crate::routing::{Given, Why};
use crate::sla::{AutoDelays, auto_due};
use crate::timestamp::Timestamp;
use crate::version::Version;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    pub(crate) id: ConversationId,
    pub(crate) status: ConversationStatus,
    pub(crate) assignee: Option<AgentId>,
    pub(crate) priority: Priority,
    /// Emplacements fixes, sans doublon : borné par construction et sans allocation (vérifiable par Kani).
    pub(crate) tags: [Option<TagId>; limits::MAX_TAGS_PER_CONVERSATION],
    /// Langue de la demande (P1-T13c) : inconnue tant que la réception ou un agent ne l'a pas fixée.
    pub(crate) language: Option<Locale>,
    /// Bulletin d'incident auquel un agent l'a liée (P4-T4c).
    pub(crate) bulletin: Option<BulletinId>,
    /// Produit et thème du catalogue (P2-T29b) : choisis dans le formulaire ou par un agent.
    pub(crate) product: Option<CatalogueItemId>,
    pub(crate) theme: Option<CatalogueItemId>,
    pub(crate) version: Version,
}

impl Conversation {
    /// Reconstitue une conversation lue en base (`store`, P0-T5c), sans passer par `apply`. Le statut lu en base n'y est
    /// entré que par `decide` et `apply` ; plus de `MAX_TAGS_PER_CONVERSATION` tags est une base incohérente.
    pub fn restore(
        id: ConversationId,
        status: ConversationStatus,
        assignee: Option<AgentId>,
        priority: Priority,
        tags: &[TagId],
        language: Option<Locale>,
        version: Version,
    ) -> Result<Self, DomainError> {
        let mut slots = [None; limits::MAX_TAGS_PER_CONVERSATION];
        if tags.len() > slots.len() {
            return Err(DomainError::TooManyTags);
        }
        for (slot, tag) in slots.iter_mut().zip(tags) {
            *slot = Some(*tag);
        }
        let (bulletin, product, theme) = (None, None, None);
        Ok(Self { id, status, assignee, priority, tags: slots, language, bulletin, product, theme, version })
    }
    /// Le bulletin lu en base, à la suite de `restore`.
    #[must_use]
    pub fn in_bulletin(self, bulletin: Option<BulletinId>) -> Self {
        Self { bulletin, ..self }
    }
    /// Le produit et le thème lus en base, à la suite de `restore`.
    #[must_use]
    pub fn classified(self, product: Option<CatalogueItemId>, theme: Option<CatalogueItemId>) -> Self {
        Self { product, theme, ..self }
    }
    pub fn product(&self) -> Option<CatalogueItemId> {
        self.product
    }
    pub fn theme(&self) -> Option<CatalogueItemId> {
        self.theme
    }
    pub fn bulletin(&self) -> Option<BulletinId> {
        self.bulletin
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
    pub fn language(&self) -> Option<&Locale> {
        self.language.as_ref()
    }
    pub fn status(&self) -> ConversationStatus {
        self.status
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

/// Ce qui est entré dans la demande entre la mise en file d'une réponse et la note de son envoi, dans l'ordre d'entrée
/// (jamais les dates : tout un lot de réception porte la même). Lu par le store sous le verrou de la ligne.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SinceQueued {
    /// Rien : la réponse est le dernier mot, c'est au client.
    Nothing,
    /// Un message du client ou l'échec d'une autre réponse (c'est encore à l'équipe), ou un statut choisi par un agent
    /// après sa réponse (son dernier geste gagne) : le statut reste.
    Superseded,
}

/// Commandes. Chacune exige la capacité de `authz` qui l'autorise (SPEC §0), sauf `WakeSnoozed`, `ReleaseAssignee`, `AutoResolve` et `AutoClose` (voir leur note). L'ouverture et `MarkSpamBySystem` (email
/// relevé dans les indésirables, F-MAIL-IN-1) viennent du job de réception (`CanIngest`).
/// Ni `Clone` ni `Copy`, comme les capacités qu'elles portent. `ReceiveMessage` : message du client rattaché à la
/// conversation (P1-T5), seulement si sa catégorie rouvre (P1-T4 `effects`).
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Open {
        cap: CanIngest,
        id: ConversationId,
    },
    AddNote {
        cap: CanNote,
    },
    Assign {
        cap: CanAssign,
        agent: AgentId,
    },
    /// La répartition donne une nouvelle demande à un agent (P1-T13d, F-COLLAB-6), au nom du système : seulement ouverte et
    /// sans assigné. Refusée sans effet si quelqu'un l'a déjà.
    Route {
        cap: CanIngest,
        to: Given,
    },
    /// Rend la demande à l'équipe : plus d'assigné ; refusée sans effet s'il n'y en a pas.
    Unassign {
        cap: CanAssign,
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
    /// Étiquette d'un bloc « Classer » du bot (P5-T15e), comme [`Command::Tag`] mais au nom du système.
    TagByBot {
        cap: CanIngest,
        tag: TagId,
    },
    /// Priorité posée à l'arrivée, au nom du système : par un bloc « Classer » du bot (`None`), ou par une règle (P2-T23).
    SetPriorityBySystem {
        cap: CanIngest,
        priority: Priority,
        rule: Option<RuleId>,
    },
    /// Corrige la langue de la demande (P1-T13c3) ; refusée sans effet si elle est déjà celle-là.
    SetLanguage {
        cap: CanAssign,
        language: Locale,
    },
    /// Lie la demande à un bulletin, ou l'en retire (`None`) (P4-T4c, F-BULLETIN-3) ; refusée sans effet si rien ne change.
    LinkBulletin {
        cap: CanAssign,
        bulletin: Option<BulletinId>,
    },
    /// Choisit le produit ou le thème de la demande, ou le retire (`None`) (P2-T29b) ; refusée sans effet si rien ne change.
    Classify {
        cap: CanAssign,
        field: CatalogueField,
        item: Option<CatalogueItemId>,
    },
    /// La réception fixe la langue lue dans l'email (P1-T13c2) : une seule fois, refusée sans effet si elle est connue.
    SetLanguageFromEmail {
        cap: CanIngest,
        language: Locale,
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
    /// « Ce n'est pas un spam » : Spam vers Ouverte, avec le droit de réception des emails (D23).
    NotSpam {
        cap: CanReception,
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
        since: SinceQueued,
    },
    /// La réponse `message` n'est pas partie et ne partira plus seule, ou son résultat est inconnu : la demande revient
    /// devant l'équipe. Émise par le travailleur d'envoi, sans version attendue, comme `RecordPublicReplySent`.
    RecordPublicReplyFailed {
        cap: CanRecordSend,
        message: MessageId,
    },
    /// Un avis de non-remise dit que la réponse `message`, partie, n'est pas arrivée (P2-T4c2) : même fait et même effet
    /// que `RecordPublicReplyFailed`, avec la capacité de la réception, qui lit l'avis.
    RecordPublicReplyBounced {
        cap: CanIngest,
        message: MessageId,
    },
    /// L'échéance d'un report est passée (P2-T4a) : la demande redevient Ouverte, au nom du système.
    /// Seule commande **sans capacité**, et c'est voulu : elle ne fait qu'appliquer une échéance que la conversation
    /// porte déjà. Refusée avant `until` ou hors de « reportée », elle ne donne à personne plus que ce que le temps
    /// aurait donné (et tout agent qui traite la demande peut déjà la réveiller plus tôt par `Unsnooze`).
    WakeSnoozed,
    /// L'assigné ne peut plus traiter la demande (compte désactivé ou passé observateur) : elle revient dans « Non
    /// assignées », au nom du système. Sans capacité, comme `WakeSnoozed` : `store::conversation` la refuse, sous le verrou
    /// du compte, tant que l'assigné peut encore la traiter. Refusée hors de « ouverte », « en attente » et « reportée » :
    /// une demande traitée garde le nom de qui l'a traitée, et sera libérée si elle se rouvre.
    ReleaseAssignee,
    /// En attente du client depuis `delays.resolve_after` (P2-T4, F-CONV-4, 168 h par défaut) : la demande passe à
    /// Résolue, au nom du système. Sans capacité pour la même raison que `WakeSnoozed` : refusée avant l'échéance ou
    /// hors de « en attente ».
    AutoResolve {
        delays: AutoDelays,
    },
    /// Résolue depuis `delays.close_after` (P2-T4, F-CONV-4, 720 h par défaut) : la demande passe à Fermée, au nom du
    /// système. Sans capacité, refusée avant l'échéance ou hors de « résolue ».
    AutoClose {
        delays: AutoDelays,
    },
}

/// Événements : identifiants et énumérations seulement, aucune donnée personnelle (ARCHITECTURE §6).
/// `LanguageChanged` ne porte qu'un code de langue (`ar`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    ConversationOpened {
        id: ConversationId,
    },
    /// Un message du client est entré dans une demande déjà ouverte par `ConversationOpened`.
    MessageReceived,
    InternalNoteAdded {
        author: AgentId,
    },
    /// `rule` : la règle de répartition qui a choisi `agent` ; `None` pour le hasard ou le geste d'un agent.
    Assigned {
        agent: AgentId,
        rule: Option<RuleId>,
    },
    /// La suite d'une demande fermée, donnée à qui la suivait (P1-T24). À part d'`Assigned`, pour ne pas grossir `Event`.
    GivenBack {
        agent: AgentId,
    },
    /// `agent` n'est plus l'assigné, et personne ne l'est.
    Unassigned {
        agent: AgentId,
    },
    Tagged {
        tag: TagId,
    },
    Untagged {
        tag: TagId,
    },
    /// `rule` : la règle qui a posé la priorité ; `None` pour le bot ou le geste d'un agent.
    PriorityChanged {
        to: Priority,
        rule: Option<RuleId>,
    },
    LanguageChanged {
        to: Locale,
    },
    /// `None` : la demande n'est plus liée à un bulletin.
    LinkedToBulletin {
        bulletin: Option<BulletinId>,
    },
    /// `None` : le produit (ou le thème) n'est plus choisi.
    Classified {
        field: CatalogueField,
        item: Option<CatalogueItemId>,
    },
    StatusChanged {
        to: ConversationStatus,
    },
    PublicReplyQueued {
        author: AgentId,
        message: MessageId,
    },
    PublicReplySent {
        message: MessageId,
    },
    PublicReplyFailed {
        message: MessageId,
    },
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
        | Command::RecordPublicReplySent { .. }
        | Command::RecordPublicReplyFailed { .. }
        | Command::RecordPublicReplyBounced { .. }
        | Command::SetLanguageFromEmail { .. }
        | Command::Route { .. }
        | Command::TagByBot { .. }
        | Command::SetPriorityBySystem { .. }
        | Command::WakeSnoozed
        | Command::ReleaseAssignee
        | Command::AutoResolve { .. }
        | Command::AutoClose { .. } => Actor::System,
        Command::NotSpam { cap } => Actor::Agent(cap.agent()),
        Command::AddNote { cap } => Actor::Agent(cap.agent()),
        Command::SendPublicReply { cap, .. } => Actor::Agent(cap.agent()),
        Command::Assign { cap, .. }
        | Command::Tag { cap, .. }
        | Command::SetPriority { cap, .. }
        | Command::SetLanguage { cap, .. }
        | Command::LinkBulletin { cap, .. }
        | Command::Classify { cap, .. }
        | Command::Untag { cap, .. }
        | Command::Snooze { cap, .. }
        | Command::Unassign { cap }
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
        (State::NotOpened, Command::Open { id, .. }) => {
            let events = vec![Event::ConversationOpened { id: *id }];
            Ok(Decided { conversation: *id, version: None, actor, events })
        }
        (State::NotOpened, _) => Err(DomainError::NotOpened),
        (State::Opened(conversation), _) => {
            let events = decide_opened(conversation, command, now)?;
            Ok(Decided { conversation: conversation.id, version: Some(conversation.version), actor, events })
        }
    }
}

/// Langue lue par la réception (P1-T13c) : la décision à écrire, ou `None` si la demande a déjà une langue (de la
/// réception ou d'un agent : jamais remplacée).
pub fn language_from_email(
    conversation: Conversation,
    cap: CanIngest,
    language: Locale,
    now: Timestamp,
) -> Result<Option<Decided>, DomainError> {
    let command = Command::SetLanguageFromEmail { cap, language };
    match decide(&State::Opened(Box::new(conversation)), command, now) {
        Ok(decided) => Ok(Some(decided)),
        Err(DomainError::NoChange) => Ok(None),
        Err(error) => Err(error),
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
        Command::RecordPublicReplySent { message, since: SinceQueued::Superseded, .. } => {
            return Ok(vec![Event::PublicReplySent { message }]);
        }
        Command::RecordPublicReplySent { message, since: SinceQueued::Nothing, .. } => {
            return fact_events(conversation, Event::PublicReplySent { message }, Trigger::PublicReplySent, now);
        }
        Command::RecordPublicReplyFailed { message, .. } | Command::RecordPublicReplyBounced { message, .. } => {
            return fact_events(conversation, Event::PublicReplyFailed { message }, Trigger::PublicReplyFailed, now);
        }
        Command::ReceiveMessage { .. } => return received_events(conversation, now),
        Command::Assign { agent, .. } if conversation.assignee == Some(agent) => return Err(DomainError::NoChange),
        Command::Route { .. } if conversation.assignee.is_some() => return Err(DomainError::NoChange),
        Command::Route { .. } if conversation.status != ConversationStatus::Open => {
            return Err(DomainError::InvalidTransition);
        }
        Command::Assign { agent, .. } => return Ok(vec![Event::Assigned { agent, rule: None }]),
        Command::Route { to: Given { agent, why }, .. } => {
            return Ok(vec![match why {
                Why::FollowUp => Event::GivenBack { agent },
                Why::Rule(rule) => Event::Assigned { agent, rule: Some(rule) },
                Why::Chance => Event::Assigned { agent, rule: None },
            }]);
        }
        Command::ReleaseAssignee
            if !matches!(
                conversation.status,
                ConversationStatus::Open | ConversationStatus::Pending { .. } | ConversationStatus::Snoozed { .. }
            ) =>
        {
            return Err(DomainError::InvalidTransition);
        }
        Command::Unassign { .. } | Command::ReleaseAssignee => {
            let agent = conversation.assignee.ok_or(DomainError::NoChange)?;
            return Ok(vec![Event::Unassigned { agent }]);
        }
        Command::Tag { tag, .. } | Command::TagByBot { tag, .. } => {
            return tag_event(conversation, tag).map(|event| vec![event]);
        }
        Command::Untag { tag, .. } if !conversation.tags.contains(&Some(tag)) => return Err(DomainError::NoChange),
        Command::Untag { tag, .. } => return Ok(vec![Event::Untagged { tag }]),
        Command::SetPriority { priority, .. } | Command::SetPriorityBySystem { priority, .. }
            if conversation.priority == priority =>
        {
            return Err(DomainError::NoChange);
        }
        Command::SetPriority { priority, .. } => return Ok(vec![Event::PriorityChanged { to: priority, rule: None }]),
        Command::SetPriorityBySystem { priority, rule, .. } => {
            return Ok(vec![Event::PriorityChanged { to: priority, rule }]);
        }
        Command::SetLanguage { language, .. } if conversation.language.as_ref() == Some(&language) => {
            return Err(DomainError::NoChange);
        }
        Command::LinkBulletin { bulletin, .. } if conversation.bulletin == bulletin => {
            return Err(DomainError::NoChange);
        }
        Command::LinkBulletin { bulletin, .. } => return Ok(vec![Event::LinkedToBulletin { bulletin }]),
        Command::Classify { field, item, .. } => {
            let now = match field {
                CatalogueField::Product => conversation.product,
                CatalogueField::Theme => conversation.theme,
            };
            return if now == item { Err(DomainError::NoChange) } else { Ok(vec![Event::Classified { field, item }]) };
        }
        Command::SetLanguageFromEmail { .. } if conversation.language.is_some() => return Err(DomainError::NoChange),
        Command::SetLanguage { language, .. } | Command::SetLanguageFromEmail { language, .. } => {
            return Ok(vec![Event::LanguageChanged { to: language }]);
        }
        Command::Snooze { until, .. } => Trigger::Snooze { until },
        Command::Resolve { cap } => Trigger::Resolve { by: Actor::Agent(cap.agent()) },
        Command::Reopen { .. } => Trigger::Reopen,
        Command::Unsnooze { .. } => Trigger::Unsnooze,
        Command::WakeSnoozed => Trigger::Timer,
        Command::AutoResolve { delays } | Command::AutoClose { delays }
            if !auto_due(&conversation.status, now, delays) =>
        {
            return Err(DomainError::InvalidTransition);
        }
        Command::AutoResolve { .. } => Trigger::AutoResolve,
        Command::AutoClose { .. } => Trigger::AutoClose,
        Command::MarkSpam { cap } => Trigger::MarkSpam { by: Actor::Agent(cap.agent()) },
        Command::NotSpam { .. } => Trigger::NotSpam,
        Command::MarkSpamBySystem { .. } => Trigger::MarkSpam { by: Actor::System },
    };
    match transition(&conversation.status, &trigger, now)? {
        Outcome::Status(to) if to == conversation.status => Err(DomainError::NoChange),
        Outcome::Status(to) => Ok(vec![Event::StatusChanged { to }]),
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

/// Un message du client : toujours le fait `MessageReceived`, même si la demande est déjà ouverte, pour que la version
/// avance et que la page qu'un agent a sous les yeux soit périmée (F-COLLAB-4). En spam : rien (« silencieux »).
fn received_events(conversation: &Conversation, now: Timestamp) -> Result<Vec<Event>, DomainError> {
    match conversation.status {
        ConversationStatus::Spam { .. } => Err(DomainError::NoChange),
        // Un message pour une conversation `Closed` en ouvre une nouvelle liée (`threading`) : jamais rattaché ici.
        ConversationStatus::Closed { .. } => Err(DomainError::InvalidTransition),
        _ => fact_events(conversation, Event::MessageReceived, Trigger::MessageReceived, now),
    }
}

/// Un fait déjà arrivé (message reçu, réponse partie ou en échec) : il s'écrit toujours, puis le statut change si la
/// table d'états le permet. Une conversation devenue spam ou fermée depuis la mise en file garde son statut (jamais une
/// erreur qui laisserait un message envoyé sans trace).
fn fact_events(
    conversation: &Conversation,
    fact: Event,
    trigger: Trigger,
    now: Timestamp,
) -> Result<Vec<Event>, DomainError> {
    let mut events = vec![fact];
    match transition(&conversation.status, &trigger, now) {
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
        (State::NotOpened, [Event::ConversationOpened { id }]) => {
            return Ok(State::Opened(Box::new(Conversation {
                id: *id,
                status: ConversationStatus::Open,
                assignee: None,
                priority: Priority::Normal,
                tags: [None; limits::MAX_TAGS_PER_CONVERSATION],
                language: None,
                bulletin: None,
                product: None,
                theme: None,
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
            Event::MessageReceived
            | Event::InternalNoteAdded { .. }
            | Event::PublicReplyQueued { .. }
            | Event::PublicReplySent { .. }
            | Event::PublicReplyFailed { .. } => {}
            Event::Assigned { agent, .. } | Event::GivenBack { agent } => conversation.assignee = Some(*agent),
            Event::Unassigned { .. } => conversation.assignee = None,
            Event::PriorityChanged { to, .. } => conversation.priority = *to,
            Event::LanguageChanged { to } => conversation.language = Some(*to),
            Event::LinkedToBulletin { bulletin } => conversation.bulletin = *bulletin,
            Event::Classified { field: CatalogueField::Product, item } => conversation.product = *item,
            Event::Classified { field: CatalogueField::Theme, item } => conversation.theme = *item,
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
