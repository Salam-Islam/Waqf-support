//! `MemoryRepo` : le dépôt des conversations en mémoire, pour la seule simulation (ARCHITECTURE §3). Il suit
//! `store::conversation::PgRepo` règle par règle (la batterie `tests/contract.rs` le vérifie sur les deux) : version
//! attendue, assigné vérifié à l'écriture, tags du catalogue, contraintes de l'outbox, échéances. Une écriture se fait sur
//! une copie des tables, remise en place seulement si tout a réussi : tout ou rien, comme une transaction.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use domain::audit::AuditActor;
use domain::conversation::{Actor, ConversationStatus, Priority};
use domain::decide::{Conversation, Decided, Event, State, apply};
use domain::role::Role;
use domain::{AgentId, ConversationId, TagId, Timestamp, Version};
use store::conversation::{Aging, Change, Committed, Due, OutboxKind, RepoError};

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

/// Une ligne d'outbox écrite : son genre et sa clé d'idempotence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outboxed {
    pub kind: OutboxKind,
    pub key: String,
}

#[derive(Debug, Clone)]
struct Row {
    conversation: Conversation,
    /// Début du statut (`status_since`).
    since: Timestamp,
}

#[derive(Debug, Clone, Default)]
struct Tables {
    conversations: BTreeMap<ConversationId, Row>,
    agents: BTreeMap<AgentId, (Role, AgentState)>,
    tags: BTreeMap<TagId, TagState>,
    inbound: Vec<(ConversationId, Timestamp, Inbound)>,
    outbox: Vec<Outboxed>,
    events: Vec<(ConversationId, Event)>,
}

#[derive(Debug, Default)]
pub struct MemoryRepo {
    tables: Mutex<Tables>,
}

/// SQLSTATE de PostgreSQL pour les mêmes refus.
const UNIQUE_VIOLATION: &str = "23505";
const CHECK_VIOLATION: &str = "23514";
const FOREIGN_KEY_VIOLATION: &str = "23503";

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
        && prefix.len() <= 41
        && head.all(|c| c.is_ascii_lowercase() || c == '_' || c == '.');
    let segments: Vec<&str> = parts.collect();
    let segment_ok = |s: &&str| {
        (1..=80).contains(&s.len()) && s.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c) || c == '-')
    };
    prefix_ok && (1..=3).contains(&segments.len()) && segments.iter().all(segment_ok)
}

/// Ce que `PgRepo` exige d'une décision avant d'écrire : ni réponse ni envoi, une version attendue, l'audit au nom de
/// l'auteur.
fn writable(change: &Change<'_>) -> Result<Version, RepoError> {
    let decided = change.decided;
    let tagged =
        decided.events().iter().any(|e| matches!(e, Event::PublicReplyQueued { .. } | Event::PublicReplySent { .. }));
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

    fn push_outbox(&mut self, kind: OutboxKind, key: String) -> Result<(), RepoError> {
        if !key_format_ok(&key) {
            return Err(database(CHECK_VIOLATION));
        }
        if self.outbox.iter().any(|o| o.key == key) {
            return Err(database(UNIQUE_VIOLATION));
        }
        self.outbox.push(Outboxed { kind, key });
        Ok(())
    }

    /// Le corps de `write_change`, sur ces tables (une copie : l'appelant ne la garde qu'en cas de succès).
    fn write(&mut self, change: &Change<'_>, expected: Version) -> Result<Committed, RepoError> {
        let decided = change.decided;
        let id = decided.conversation();
        let row = self.conversations.get(&id).ok_or(RepoError::NotFound)?;
        if row.conversation.version() != expected {
            return Err(RepoError::StaleVersion);
        }
        let before = row.conversation.status();
        let since = row.since;
        let current_tags: Vec<TagId> = row.conversation.tags().collect();
        let State::Opened(next) = apply(&State::Opened(Box::new(row.conversation.clone())), decided.events())? else {
            return Err(RepoError::Corrupt);
        };
        for event in decided.events() {
            if let Event::Assigned { agent } = event {
                if !self.assignable(*agent) {
                    return Err(RepoError::AssigneeUnavailable);
                }
                if audit_actor(decided) != AuditActor::Agent(*agent) {
                    self.push_outbox(
                        OutboxKind::NotifyAgent,
                        format!("conversation_assigned:{id}:{}", next.version().get()),
                    )?;
                }
            }
        }
        for event in decided.events() {
            if let Event::Tagged { tag } = event {
                if self.tags.get(tag) != Some(&TagState::Active) {
                    return Err(RepoError::TagUnavailable);
                }
                if current_tags.contains(tag) {
                    return Err(database(UNIQUE_VIOLATION));
                }
            }
        }
        self.events.extend(decided.events().iter().map(|e| (id, e.clone())));
        for item in change.outbox {
            if item.kind == OutboxKind::SendEmail && item.message_id.is_none() {
                return Err(database(CHECK_VIOLATION));
            }
            self.push_outbox(item.kind, item.idempotency_key.clone())?;
        }
        // Clé étrangère vers `messages`, vérifiée au COMMIT : la simulation n'a aucun message.
        if change.outbox.iter().any(|item| item.message_id.is_some()) {
            return Err(database(FOREIGN_KEY_VIOLATION));
        }
        let since = if next.status() == before { since } else { status_since(next.status(), change.now) };
        let version = next.version();
        self.conversations.insert(id, Row { conversation: *next, since });
        Ok(Committed { version, events: decided.events().to_vec() })
    }
}

impl MemoryRepo {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, Tables> {
        self.tables.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Écrit sur une copie et ne la garde que si `write` réussit.
    fn transaction<T>(&self, write: impl FnOnce(&mut Tables) -> Result<T, RepoError>) -> Result<T, RepoError> {
        let mut tables = self.lock();
        let mut copy = tables.clone();
        let result = write(&mut copy)?;
        *tables = copy;
        Ok(result)
    }

    pub fn add_agent(&self, id: AgentId, role: Role, state: AgentState) {
        self.lock().agents.insert(id, (role, state));
    }

    pub fn add_tag(&self, id: TagId, state: TagState) {
        self.lock().tags.insert(id, state);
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
            tables.conversations.insert(id, Row { conversation, since: status_since(status, now) });
            Ok(())
        })
    }

    pub fn add_inbound(&self, id: ConversationId, at: Timestamp, inbound: Inbound) {
        self.lock().inbound.push((id, at, inbound));
    }

    pub fn outbox(&self) -> Vec<Outboxed> {
        self.lock().outbox.clone()
    }

    pub fn event_count(&self, id: ConversationId) -> usize {
        self.lock().events.iter().filter(|(c, _)| *c == id).count()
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
