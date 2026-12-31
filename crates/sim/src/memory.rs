//! `MemoryRepo` : le dépôt des conversations en mémoire, pour la seule simulation (ARCHITECTURE §3). Il suit
//! `store::conversation::PgRepo` règle par règle (la batterie `tests/contract.rs` le vérifie sur les deux) : version
//! attendue, assigné vérifié à l'écriture, tags du catalogue, contraintes de l'outbox, échéances.
//! Chaque écriture vérifie tout avant de modifier quoi que ce soit : tout ou rien, comme une transaction, sans copie.
//!
//! Limites connues :
//! - il n'y a aucune table `messages` : tout lien de l'outbox vers un message (`message_id`, ou celui que le déclencheur
//!   `outbox_fill_message_id` recopie de la charge utile d'un `send_email`) est refusé comme une clé étrangère
//!   manquante (23503) ; les réponses publiques suivies par `memory::delivery` passent par `queue_reply`, jamais
//!   par `commit` ;
//! - la valeur recopie suit la grammaire du type `uuid` (casse, tirets après un groupe de quatre, accolades) ; une valeur
//!   JSON non textuelle est lue par son texte JSON, comme `->>` ;
//! - les aides de préparation (`insert`, `add_agent`, `add_tag`) ne connaissent pas les contacts ni les boîtes mail :
//!   aucune clé étrangère vers elles n'est vérifiée ; `add_inbound` et `ingest` vérifient la demande visée ;
//! - `[:space:]` et `[:cntrl:]` de la contrainte du destinataire sont lus comme `char::is_whitespace` et
//!   `char::is_control` (Unicode), ce qui peut différer de la locale de la base pour des caractères rares ;
//! - l'audit n'est pas écrit (seul son auteur est vérifié).

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use domain::audit::AuditActor;
use domain::conversation::{Actor, ConversationStatus, Outcome, Priority, Trigger, transition};
use domain::decide::{Conversation, Decided, Event, State, apply};
use domain::report::Channel;
use domain::role::Role;
use domain::routing::{Arrival, Availability, Draw, Given, Roster, Why, give};
use domain::{AgentId, ConversationId, Locale, MessageId, TagId, Timestamp, Version, limits};
use store::conversation::{Aging, Change, Committed, Due, OutboxKind, RepoError};

mod delivery;

pub use delivery::{Claim, DeadReason, Delivery, Outboxed, Reply, ReplyState, Subject, Swept};

use crate::repo::Repo;

/// Compte d'un agent (colonne `disabled_at`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentState {
    Active,
    Disabled,
}

/// Tag du catalogue (colonne `archived_at`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagState {
    Active,
    Archived,
}

/// Message entrant d'une demande, pour les échéances (P2-T4b) : un message du contact les retient ; une auto-réponse
/// reconnue à ses en-têtes, un accusé de lecture ou une boucle, non.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inbound {
    Contact,
    AutoReply,
}

/// Empreinte d'un email reçu (le `message_id_hash` d'`email_meta`) : un même email n'est stocké qu'une fois (INV-6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct EmailKey(pub u64);

/// Ce que la réception a fait d'un email.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ingested {
    Opened(ConversationId),
    Added(ConversationId),
    Duplicate,
}

#[derive(Debug, Clone)]
struct Row {
    conversation: Conversation,
    /// Début du statut (`status_since`).
    since: Timestamp,
    /// La demande fermée dont celle-ci est la suite, et l'ouverture de celle-ci.
    follows: Option<(ConversationId, Timestamp)>,
}

impl Row {
    /// La ligne après ces événements, relue comme `PgRepo::load` (tags triés par identifiant, sans emplacement vide) ;
    /// `status_since` ne bouge que si le statut change.
    fn after(&self, id: ConversationId, events: &[Event], now: Timestamp) -> Result<Self, RepoError> {
        let before = self.conversation.status();
        let State::Opened(next) = apply(&State::Opened(Box::new(self.conversation.clone())), events)? else {
            return Err(RepoError::Corrupt);
        };
        let since = if next.status() == before { self.since } else { status_since(next.status(), now) };
        let mut tags: Vec<TagId> = next.tags().collect();
        tags.sort();
        let (language, version) = (next.language().cloned(), next.version());
        let (status, assignee, priority) = (next.status(), next.assignee(), next.priority());
        let conversation = Conversation::restore(id, status, assignee, priority, &tags, language, version)
            .map_err(|_| RepoError::Corrupt)?
            .in_bulletin(next.bulletin())
            .classified(next.product(), next.theme());
        Ok(Self { conversation, since, follows: self.follows })
    }
}

#[derive(Debug, Clone)]
struct Tables {
    /// Borne de lignes, toutes tables (`MEMORY_MAX_ROWS` par défaut).
    max_rows: usize,
    /// Les agents présents ; vide au départ : une demande naît alors sans assigné.
    present: Vec<AgentId>,
    conversations: BTreeMap<ConversationId, Row>,
    agents: BTreeMap<AgentId, (Role, AgentState)>,
    tags: BTreeMap<TagId, TagState>,
    inbound: Vec<(ConversationId, Timestamp, Inbound)>,
    emails: BTreeMap<EmailKey, ConversationId>,
    outbox: Vec<Outboxed>,
    events: Vec<(ConversationId, Event, Actor)>,
    replies: BTreeMap<MessageId, Reply>,
}

#[derive(Debug)]
pub struct MemoryRepo {
    tables: Mutex<Tables>,
}

/// Une copie indépendante, pour essayer plusieurs ordres à partir du même état (P2-T1c2).
impl Clone for MemoryRepo {
    fn clone(&self) -> Self {
        Self { tables: Mutex::new(self.lock().clone()) }
    }
}

impl Default for MemoryRepo {
    fn default() -> Self {
        Self::with_max_rows(MEMORY_MAX_ROWS)
    }
}

/// Lignes au plus dans toutes les tables de `MemoryRepo` (demandes, événements, outbox, messages, agents, tags) : la
/// simulation ne grandit jamais sans fin. Au-delà, l'écriture est refusée comme par une base pleine.
pub const MEMORY_MAX_ROWS: usize = 200_000;

/// SQLSTATE de PostgreSQL pour les mêmes refus.
const UNIQUE_VIOLATION: &str = "23505";
const CHECK_VIOLATION: &str = "23514";
const FOREIGN_KEY_VIOLATION: &str = "23503";
const INVALID_TEXT: &str = "22P02";
const UNTRANSLATABLE: &str = "22021";
const UNSUPPORTED_ESCAPE: &str = "22P05";

/// Bornes de la contrainte `outbox_idempotency_key_format` (migration 0016), sans constante dans `domain::limits` :
/// préfixe d'au plus 41 caractères, de un à trois segments d'au plus 80 caractères.
const KEY_PREFIX_MAX_CHARS: usize = 41;
const KEY_SEGMENT_MAX_CHARS: usize = 80;
const KEY_SEGMENTS_MAX: usize = 3;
/// Lignes qu'une réception ajoute au plus : empreinte et demande (sa langue, son assigné et l'avis à celui-ci), ou
/// empreinte et message (et deux événements).
const OPENED_MAX_ROWS: usize = 5;
const ADDED_MAX_ROWS: usize = 4;
const DISK_FULL: &str = "53100";

fn database(code: &str) -> RepoError {
    RepoError::Database { sqlstate: Some(code.to_owned()) }
}

/// Début du statut tel que `PgRepo` l'écrit : sa date propre, sinon `now` (ouverte, reportée).
fn status_since(status: ConversationStatus, now: Timestamp) -> Timestamp {
    match status {
        ConversationStatus::Open | ConversationStatus::Snoozed { .. } => now,
        ConversationStatus::Pending { since } => since,
        ConversationStatus::Resolved { at, .. }
        | ConversationStatus::Closed { at }
        | ConversationStatus::Spam { at, .. } => at,
    }
}

/// Contrainte `outbox_idempotency_key_format` : `^[a-z][a-z_.]{0,40}(:[0-9a-f-]{1,80}){1,3}$`.
fn key_format_ok(key: &str) -> bool {
    let mut parts = key.split(':');
    let prefix = parts.next().unwrap_or_default();
    let mut head = prefix.chars();
    let prefix_ok = head.next().is_some_and(|c| c.is_ascii_lowercase())
        && prefix.len() <= KEY_PREFIX_MAX_CHARS
        && head.all(|c| c.is_ascii_lowercase() || c == '_' || c == '.');
    let segments: Vec<&str> = parts.collect();
    let segment_ok = |s: &&str| {
        (1..=KEY_SEGMENT_MAX_CHARS).contains(&s.len())
            && s.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c) || c == '-')
    };
    prefix_ok && (1..=KEY_SEGMENTS_MAX).contains(&segments.len()) && segments.iter().all(segment_ok)
}

/// Ce que le type `uuid` de PostgreSQL accepte : 32 chiffres hexadécimaux (toute casse), un tiret possible après chaque
/// groupe de quatre, le tout entre accolades ou non.
fn pg_uuid_ok(text: &str) -> bool {
    let inner = text.strip_prefix('{').and_then(|t| t.strip_suffix('}')).unwrap_or(text);
    let (mut digits, mut hyphen) = (0_usize, false);
    for c in inner.chars() {
        if c == '-' {
            if digits == 0 || digits % 4 != 0 || hyphen {
                return false;
            }
            hyphen = true;
        } else if c.is_ascii_hexdigit() {
            digits = digits.saturating_add(1);
            hyphen = false;
        } else {
            return false;
        }
    }
    digits == 32 && !hyphen
}

/// Contrainte de `outbox.recipient` : au plus `EMAIL_MAX_BYTES` (254) caractères, `^[^@[:space:][:cntrl:]<>]+@[^@[:space:][:cntrl:]<>]+$`.
fn recipient_ok(recipient: &str) -> bool {
    let part_ok = |p: &str| {
        !p.is_empty() && p.chars().all(|c| !(c == '@' || c == '<' || c == '>' || c.is_whitespace() || c.is_control()))
    };
    recipient.chars().count() <= limits::EMAIL_MAX_BYTES
        && recipient.split_once('@').is_some_and(|(local, domain)| part_ok(local) && part_ok(domain))
}

/// Ce que `PgRepo` exige d'une décision avant d'écrire : ni réponse ni envoi, une version attendue, l'audit au nom de
/// l'auteur.
fn writable(change: &Change<'_>) -> Result<Version, RepoError> {
    let decided = change.decided;
    let tagged = decided.events().iter().any(|e| {
        matches!(e, Event::PublicReplyQueued { .. } | Event::PublicReplySent { .. } | Event::PublicReplyFailed { .. })
    });
    let Some(expected) = decided.expected_version().filter(|_| !tagged) else {
        return Err(RepoError::Unsupported);
    };
    if change.audit.is_some_and(|entry| entry.actor != audit_actor(decided)) {
        return Err(RepoError::ActorMismatch);
    }
    Ok(expected)
}

fn audit_actor(decided: &Decided) -> AuditActor {
    match decided.actor() {
        Actor::Agent(agent) => AuditActor::Agent(agent),
        Actor::System => AuditActor::System,
    }
}

impl Tables {
    /// La plus récente suite de la demande fermée `previous` où un message entre encore, ni fermée ni en spam.
    fn open_follow_up(&self, previous: ConversationId) -> Option<ConversationId> {
        use ConversationStatus::{Closed, Spam};
        let open = self.conversations.iter().filter_map(|(id, row)| {
            let (to, opened) = row.follows?;
            let ended = matches!(row.conversation.status(), Closed { .. } | Spam { .. });
            (to == previous && !ended).then_some((opened, *id))
        });
        open.max().map(|(_, id)| id)
    }

    fn rows(&self) -> usize {
        self.conversations.len()
            + self.agents.len()
            + self.tags.len()
            + self.inbound.len()
            + self.emails.len()
            + self.outbox.len()
            + self.events.len()
            + self.replies.len()
    }

    /// Un message du contact est entré dans la demande depuis le début de son statut.
    fn contact_wrote_since(&self, id: ConversationId, since: Timestamp) -> bool {
        self.inbound.iter().any(|(c, at, kind)| *c == id && *at > since && *kind == Inbound::Contact)
    }

    fn assignable(&self, agent: AgentId) -> bool {
        matches!(
            self.agents.get(&agent),
            Some((Role::Owner | Role::Admin | Role::Agent | Role::KbEditor, AgentState::Active))
        )
    }

    /// Refuse, comme une base pleine, une écriture qui ajouterait `growth` lignes au-delà de la borne.
    fn fits(&self, growth: usize) -> Result<(), RepoError> {
        if self.rows().saturating_add(growth) > self.max_rows { Err(database(DISK_FULL)) } else { Ok(()) }
    }

    /// Une ligne d'outbox à ajouter, vérifiée contre l'outbox et contre celles déjà prévues (`pending`), sans rien écrire.
    fn outbox_row(
        &self,
        pending: &[Outboxed],
        kind: OutboxKind,
        subject: Subject,
        key: &str,
        now: Timestamp,
    ) -> Result<Outboxed, RepoError> {
        if !key_format_ok(key) {
            return Err(database(CHECK_VIOLATION));
        }
        if self.outbox.iter().chain(pending).any(|o| o.key == key) {
            return Err(database(UNIQUE_VIOLATION));
        }
        let delivery = Delivery::Queued { attempts: 0, not_before: now };
        Ok(Outboxed {
            kind,
            key: key.to_owned(),
            subject,
            queued_at: now,
            delivery,
            refused: None,
            rejected_at: None,
            sent_at: None,
        })
    }

    /// L'avis « une demande vous est assignée », pour la demande `id` passée à `version`.
    fn assigned_notice(
        &self,
        pending: &[Outboxed],
        id: ConversationId,
        agent: AgentId,
        version: Version,
        now: Timestamp,
    ) -> Result<Outboxed, RepoError> {
        let key = format!("conversation_assigned:{id}:{}", version.get());
        self.outbox_row(pending, OutboxKind::NotifyAgent, Subject::Assigned { agent, conversation: id }, &key, now)
    }

    /// La répartition (P1-T13d, modèle de `store::routing`) : la demande neuve `id` va au hasard à un agent présent et
    /// assignable, ou à celui qui suivait la demande fermée dont elle est la suite (P1-T24) ; la simulation n'a pas de règle.
    fn route(&mut self, id: ConversationId, now: Timestamp) -> Result<(), RepoError> {
        let present = self.present.iter().copied().filter(|agent| self.assignable(*agent));
        let follows = self.conversations.get(&id).and_then(|row| row.follows);
        let before = follows.and_then(|(to, _)| self.conversations.get(&to)?.conversation.assignee());
        let arrival = Arrival { language: None, channel: Channel::Email, tags: vec![], product: None, before };
        let roster = Roster { agents: present.map(|agent| (agent, Availability::Here)).collect(), ..Roster::default() };
        let Some(Given { agent, why }) = give(&[], &arrival, &roster, Draw::of(id)) else { return Ok(()) };
        let event =
            if why == Why::FollowUp { Event::GivenBack { agent } } else { Event::Assigned { agent, rule: None } };
        self.system_events(id, vec![event], now)?;
        let version = self.conversations.get(&id).ok_or(RepoError::NotFound)?.conversation.version();
        let notice = self.assigned_notice(&[], id, agent, version, now)?;
        self.outbox.push(notice);
        Ok(())
    }

    /// Le corps de `write_change` : tout est vérifié d'abord, puis tout est écrit d'un coup (tout ou rien, sans copie).
    fn write(&mut self, change: &Change<'_>, expected: Version) -> Result<Committed, RepoError> {
        let decided = change.decided;
        let id = decided.conversation();
        let row = self.conversations.get(&id).ok_or(RepoError::NotFound)?;
        if row.conversation.version() != expected {
            return Err(RepoError::StaleVersion);
        }
        let before = row.conversation.status();
        let State::Opened(next) = apply(&State::Opened(Box::new(row.conversation.clone())), decided.events())? else {
            return Err(RepoError::Corrupt);
        };
        let mut added: Vec<Outboxed> = Vec::new();
        for event in decided.events() {
            if let Event::Unassigned { agent } = event
                && audit_actor(decided) == AuditActor::System
                && self.assignable(*agent)
            {
                return Err(RepoError::StaleVersion);
            }
            if let Event::Assigned { agent, .. } | Event::GivenBack { agent } = event {
                if !self.assignable(*agent) {
                    return Err(RepoError::AssigneeUnavailable);
                }
                if audit_actor(decided) != AuditActor::Agent(*agent) {
                    added.push(self.assigned_notice(&added, id, *agent, next.version(), change.now)?);
                }
            }
        }
        // Auteur du statut (`status_by_agent REFERENCES agents`) : un agent inconnu est refusé, même désactivé il passe.
        if next.status() != before
            && let ConversationStatus::Resolved { by: Actor::Agent(agent), .. }
            | ConversationStatus::Spam { by: Actor::Agent(agent), .. } = next.status()
            && !self.agents.contains_key(&agent)
        {
            return Err(database(FOREIGN_KEY_VIOLATION));
        }
        for event in decided.events() {
            if let Event::Tagged { tag } = event
                && self.tags.get(tag) != Some(&TagState::Active)
            {
                return Err(RepoError::TagUnavailable);
            }
            // Pas de catalogue ici : aucune entrée n'est connue.
            if let Event::Classified { item: Some(_), .. } = event {
                return Err(RepoError::CatalogueItemUnavailable);
            }
        }
        let mut linked = false;
        for item in change.outbox {
            // Un caractère nul ne passe pas dans un texte de PostgreSQL (22021), ni `\u0000` dans un `jsonb` (22P05) :
            // refusés à l'envoi des paramètres, avant toute contrainte.
            if item.recipient.as_deref().is_some_and(|r| r.contains('\0')) || item.idempotency_key.contains('\0') {
                return Err(database(UNTRANSLATABLE));
            }
            if item.payload.to_string().contains("\\u0000") {
                return Err(database(UNSUPPORTED_ESCAPE));
            }
            // Déclencheur `outbox_fill_message_id` : un email sans lien prend celui de sa charge utile.
            let copied = match (item.kind, item.message_id, item.payload.get("message_id")) {
                (OutboxKind::SendEmail, None, Some(value)) if !value.is_null() => {
                    let text = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
                    if !pg_uuid_ok(&text) {
                        return Err(database(INVALID_TEXT));
                    }
                    true
                }
                _ => false,
            };
            if item.kind == OutboxKind::SendEmail && item.message_id.is_none() && !copied {
                return Err(database(CHECK_VIOLATION));
            }
            if item.recipient.as_deref().is_some_and(|r| !recipient_ok(r)) {
                return Err(database(CHECK_VIOLATION));
            }
            let row = self.outbox_row(&added, item.kind, Subject::Other, &item.idempotency_key, change.now)?;
            added.push(row);
            linked |= copied || item.message_id.is_some();
        }
        // Clé étrangère vers `messages`, vérifiée au COMMIT : la simulation n'a aucun message.
        if linked {
            return Err(database(FOREIGN_KEY_VIOLATION));
        }
        let row = row.after(id, decided.events(), change.now)?;
        self.fits(decided.events().len().saturating_add(added.len()))?;
        self.events.extend(decided.events().iter().map(|e| (id, e.clone(), decided.actor())));
        self.outbox.extend(added);
        let version = row.conversation.version();
        self.conversations.insert(id, row);
        Ok(Committed { version, events: decided.events().to_vec() })
    }

    /// Un fait arrivé (message reçu, réponse partie ou en échec), écrit au nom du système comme `store` le fait par
    /// `decide` : le fait, puis le statut si la table le permet. Écrit ici sans `decide` : c'est une seconde version de
    /// la règle, que la comparaison avec PostgreSQL confronte à la première.
    fn fact(&mut self, id: ConversationId, fact: Event, trigger: Trigger, now: Timestamp) -> Result<(), RepoError> {
        let row = self.conversations.get(&id).ok_or(RepoError::NotFound)?;
        let mut events = vec![fact];
        if let Ok(Outcome::Status(to)) = transition(&row.conversation.status(), &trigger, now)
            && to != row.conversation.status()
        {
            events.push(Event::StatusChanged { to });
        }
        self.system_events(id, events, now)
    }

    fn system_events(&mut self, id: ConversationId, events: Vec<Event>, now: Timestamp) -> Result<(), RepoError> {
        let row = self.conversations.get(&id).ok_or(RepoError::NotFound)?;
        let row = row.after(id, &events, now)?;
        self.fits(events.len())?;
        self.events.extend(events.into_iter().map(|e| (id, e, Actor::System)));
        self.conversations.insert(id, row);
        Ok(())
    }
}

impl MemoryRepo {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, Tables> {
        self.tables.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Une écriture sous le verrou. Règle de chaque écriture : tout vérifier (borne de lignes comprise, `fits`), puis
    /// écrire ; rien ne peut échouer après la première modification, donc rien n'est à défaire. Aucune copie des
    /// tables : le coût d'une écriture ne grandit pas avec leur taille (revue de la PR 298, A1).
    fn transaction<T>(&self, write: impl FnOnce(&mut Tables) -> Result<T, RepoError>) -> Result<T, RepoError> {
        write(&mut self.lock())
    }

    /// Un agent de l'équipe (créé ou modifié). Refusé au-delà de la borne de lignes.
    pub fn add_agent(&self, id: AgentId, role: Role, state: AgentState) -> Result<(), RepoError> {
        self.transaction(|tables| {
            tables.fits(usize::from(!tables.agents.contains_key(&id)))?;
            tables.agents.insert(id, (role, state));
            Ok(())
        })
    }

    /// Ceux qui reçoivent les nouvelles demandes, dans l'ordre de leurs identifiants (`store::routing`).
    pub fn set_present(&self, agents: Vec<AgentId>) {
        self.lock().present = agents;
    }

    /// Un tag du catalogue (créé ou modifié). Refusé au-delà de la borne de lignes.
    pub fn add_tag(&self, id: TagId, state: TagState) -> Result<(), RepoError> {
        self.transaction(|tables| {
            tables.fits(usize::from(!tables.tags.contains_key(&id)))?;
            tables.tags.insert(id, state);
            Ok(())
        })
    }

    /// Une demande neuve, comme l'ingestion l'écrit (version 0, priorité normale, sans assigné, tag ni langue) ; son
    /// statut commence à sa date propre, sinon à `now`. Un identifiant déjà pris est refusé.
    pub fn insert(&self, id: ConversationId, status: ConversationStatus, now: Timestamp) -> Result<(), RepoError> {
        let version = Version::new(0).map_err(|_| RepoError::Corrupt)?;
        let conversation = Conversation::restore(id, status, None, Priority::Normal, &[], None, version)?;
        self.transaction(|tables| {
            if tables.conversations.contains_key(&id) {
                return Err(database(UNIQUE_VIOLATION));
            }
            tables.fits(1)?;
            tables.conversations.insert(id, Row { conversation, since: status_since(status, now), follows: None });
            Ok(())
        })
    }

    /// Un message entrant de la demande `id`, qui doit exister (clé étrangère, 23503). Refusé au-delà de la borne.
    pub fn add_inbound(&self, id: ConversationId, at: Timestamp, inbound: Inbound) -> Result<(), RepoError> {
        self.transaction(|tables| {
            if !tables.conversations.contains_key(&id) {
                return Err(database(FOREIGN_KEY_VIOLATION));
            }
            tables.fits(1)?;
            tables.inbound.push((id, at, inbound));
            Ok(())
        })
    }

    /// Un dépôt vide qui refuse d'écrire au-delà de `max_rows` lignes en tout (`MEMORY_MAX_ROWS` par défaut).
    pub fn with_max_rows(max_rows: usize) -> Self {
        let tables = Tables {
            max_rows,
            present: Vec::new(),
            conversations: BTreeMap::new(),
            agents: BTreeMap::new(),
            tags: BTreeMap::new(),
            inbound: Vec::new(),
            emails: BTreeMap::new(),
            outbox: Vec::new(),
            events: Vec::new(),
            replies: BTreeMap::new(),
        };
        Self { tables: Mutex::new(tables) }
    }

    /// Réception d'un email (P2-T1b, modèle de `store::ingest`) : un email déjà reçu ne fait rien ; sinon, en une
    /// écriture, l'empreinte et une demande neuve, ou un message du contact dans la demande `to` (qui rouvre la demande,
    /// sauf en indésirable, où il entre sans bruit). Une demande `to` fermée en ouvre une neuve, qui
    /// garde sa langue si l'email ne dit pas la sienne ; mais l'email entre dans la suite déjà ouverte, s'il y en a une
    /// (`store::ingest::open_follow_up` ; ici, `to` n'est donné que pour l'email de son contact). `language` : celle lue
    /// dans l'email ; seule l'ouverture la donne à la demande (sans DMARC, un rattachement ne prouve pas son auteur).
    pub fn ingest(
        &self,
        key: EmailKey,
        to: Option<ConversationId>,
        new_id: ConversationId,
        language: Option<Locale>,
        now: Timestamp,
    ) -> Result<Ingested, RepoError> {
        let version = Version::new(0).map_err(|_| RepoError::Corrupt)?;
        let fresh =
            Conversation::restore(new_id, ConversationStatus::Open, None, Priority::Normal, &[], None, version)?;
        self.transaction(|tables| {
            if tables.emails.contains_key(&key) {
                return Ok(Ingested::Duplicate);
            }
            let to = to.map(|to| tables.open_follow_up(to).unwrap_or(to));
            let (status, known) = match to {
                Some(id) => {
                    let row = tables.conversations.get(&id).ok_or_else(|| database(FOREIGN_KEY_VIOLATION))?;
                    (Some((id, row.conversation.status())), row.conversation.language().copied())
                }
                None => (None, None),
            };
            let ingested = match status {
                Some((id, status)) if !matches!(status, ConversationStatus::Closed { .. }) => {
                    tables.fits(ADDED_MAX_ROWS)?;
                    if !matches!(status, ConversationStatus::Spam { .. }) {
                        tables.fact(id, Event::MessageReceived, Trigger::MessageReceived, now)?;
                    }
                    tables.inbound.push((id, now, Inbound::Contact));
                    Ingested::Added(id)
                }
                _ if tables.conversations.contains_key(&new_id) => return Err(database(UNIQUE_VIOLATION)),
                _ => {
                    tables.fits(OPENED_MAX_ROWS)?;
                    tables
                        .conversations
                        .insert(new_id, Row { conversation: fresh, since: now, follows: to.map(|to| (to, now)) });
                    if let Some(to) = language.or(known) {
                        tables.system_events(new_id, vec![Event::LanguageChanged { to }], now)?;
                    }
                    tables.route(new_id, now)?;
                    Ingested::Opened(new_id)
                }
            };
            let (Ingested::Opened(id) | Ingested::Added(id)) = ingested else { return Ok(ingested) };
            tables.emails.insert(key, id);
            Ok(ingested)
        })
    }

    /// Emails reçus, par empreinte.
    pub fn emails(&self) -> BTreeMap<EmailKey, ConversationId> {
        self.lock().emails.clone()
    }

    /// Événements écrits pour la demande `id`, dans l'ordre, et leur auteur.
    pub fn events_of(&self, id: ConversationId) -> Vec<(Event, Actor)> {
        self.lock().events.iter().filter(|(c, ..)| *c == id).map(|(_, e, by)| (e.clone(), *by)).collect()
    }

    /// Demandes et début de leur statut (`status_since`), par identifiant.
    pub fn conversations(&self) -> Vec<(ConversationId, Conversation, Timestamp)> {
        self.lock().conversations.iter().map(|(id, row)| (*id, row.conversation.clone(), row.since)).collect()
    }

    /// Demandes encore à traiter dont l'assigné ne peut plus les traiter, par identifiant (`PgRepo::orphaned`).
    pub fn orphaned(&self) -> Vec<ConversationId> {
        let tables = self.lock();
        let orphaned = tables.conversations.iter().filter(|(_, row)| {
            use ConversationStatus::{Open, Pending, Snoozed};
            matches!(row.conversation.status(), Open | Pending { .. } | Snoozed { .. })
                && row.conversation.assignee().is_some_and(|agent| !tables.assignable(agent))
        });
        orphaned.map(|(id, _)| *id).collect()
    }

    /// Messages entrants écrits, toutes demandes confondues.
    pub fn inbound_count(&self) -> usize {
        self.lock().inbound.len()
    }

    /// Au moins un administrateur ou propriétaire actif (INV-8).
    pub fn has_active_admin(&self) -> bool {
        self.lock()
            .agents
            .values()
            .any(|(role, state)| matches!((role, state), (Role::Admin | Role::Owner, AgentState::Active)))
    }

    pub fn outbox(&self) -> Vec<Outboxed> {
        self.lock().outbox.clone()
    }

    pub fn event_count(&self, id: ConversationId) -> usize {
        self.lock().events.iter().filter(|(c, ..)| *c == id).count()
    }
}

/// Repères et pages des échéances : strictement après `after`, par (instant, identifiant), au plus `limit`.
fn page(mut due: Vec<Due>, after: Option<Due>, limit: u16) -> Vec<Due> {
    due.retain(|d| after.is_none_or(|a| (d.until, d.id) > (a.until, a.id)));
    due.sort_by_key(|d| (d.until, d.id));
    due.truncate(usize::from(limit));
    due
}

impl Repo for MemoryRepo {
    async fn load(&self, id: ConversationId) -> Result<Option<Conversation>, RepoError> {
        Ok(self.lock().conversations.get(&id).map(|row| row.conversation.clone()))
    }

    async fn due_snoozed(&self, now: Timestamp, after: Option<Due>, limit: u16) -> Result<Vec<Due>, RepoError> {
        let tables = self.lock();
        let due = tables.conversations.iter().filter_map(|(id, row)| match row.conversation.status() {
            ConversationStatus::Snoozed { until } if until <= now => Some(Due { id: *id, until }),
            _ => None,
        });
        Ok(page(due.collect(), after, limit))
    }

    async fn due_aged(
        &self,
        status: Aging,
        cutoff: Timestamp,
        after: Option<Due>,
        limit: u16,
    ) -> Result<Vec<Due>, RepoError> {
        let tables = self.lock();
        let due = tables.conversations.iter().filter_map(|(id, row)| {
            let matches = matches!(
                (status, row.conversation.status()),
                (Aging::Pending, ConversationStatus::Pending { .. })
                    | (Aging::Resolved, ConversationStatus::Resolved { .. })
            );
            (matches && row.since <= cutoff && !tables.contact_wrote_since(*id, row.since))
                .then_some(Due { id: *id, until: row.since })
        });
        Ok(page(due.collect(), after, limit))
    }

    async fn commit(&self, change: Change<'_>) -> Result<Committed, RepoError> {
        let expected = writable(&change)?;
        self.transaction(|tables| tables.write(&change, expected))
    }

    async fn commit_aged(&self, change: Change<'_>) -> Result<Option<Committed>, RepoError> {
        let expected = writable(&change)?;
        self.transaction(|tables| {
            let id = change.decided.conversation();
            let wrote = tables.conversations.get(&id).is_some_and(|row| tables.contact_wrote_since(id, row.since));
            if wrote {
                return Ok(None);
            }
            tables.write(&change, expected).map(Some)
        })
    }
}
