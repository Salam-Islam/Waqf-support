//! `MemoryRepo` : le dépôt des conversations en mémoire, pour la seule simulation (ARCHITECTURE §3). Il suit
//! `store::conversation::PgRepo` règle par règle (la batterie `tests/contract.rs` le vérifie sur les deux) : version
//! attendue, assigné vérifié à l'écriture, tags du catalogue, contraintes de l'outbox, échéances. Une écriture se fait sur
//! une copie des tables, remise en place seulement si tout a réussi : tout ou rien, comme une transaction.
//!
//! Limites connues (à lever avec le simulateur, P2-T1b, s'il en a besoin) :
//! - il n'y a aucune table `messages` : tout lien de l'outbox vers un message (`message_id`, ou celui que le déclencheur
//!   `outbox_fill_message_id` recopie de la charge utile d'un `send_email`) est refusé comme une clé étrangère
//!   manquante (23503) ;
//! - la recopie ne reconnaît que l'écriture d'un UUID que `MessageId::parse` accepte ; PostgreSQL accepte aussi d'autres
//!   graphies (majuscules, sans tirets) : ici, une telle valeur donne 22P02 au lieu de 23503 ;
//! - `[:space:]` et `[:cntrl:]` de la contrainte du destinataire sont lus comme `char::is_whitespace` et
//!   `char::is_control` (Unicode), ce qui peut différer de la locale de la base pour des caractères rares ;
//! - l'audit n'est pas écrit (seul son auteur est vérifié).

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use domain::audit::AuditActor;
use domain::conversation::{Actor, ConversationStatus, Priority};
use domain::decide::{Conversation, Decided, Event, State, apply};
use domain::role::Role;
use domain::{AgentId, ConversationId, MessageId, TagId, Timestamp, Version, limits};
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

/// Une ligne d'outbox écrite : son genre, sa clé d'idempotence et où en est sa livraison (P2-T1b).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outboxed {
    pub kind: OutboxKind,
    pub key: String,
    pub delivery: Delivery,
}

/// Livraison d'une ligne d'outbox, comme le travailleur des annonces la tient (`jobs::notices`) : réservée avec un bail,
/// envoyée, rendue pour plus tard, ou close. Une ligne réservée dont le bail expire n'est jamais renvoyée : elle finit
/// « résultat inconnu » au balayage, avec une alerte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    Queued { attempts: u32, not_before: Timestamp },
    Claimed { attempts: u32, lease_until: Timestamp },
    Sent,
    Dead(DeadReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeadReason {
    Permanent,
    Exhausted,
    Unknown,
}

/// Issue d'une tentative d'envoi, rapportée par le travailleur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attempt {
    Sent,
    Transient,
    Permanent,
}

/// Une ligne réservée : sa clé et le numéro de la tentative (pour ne clore que sa propre réservation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub key: String,
    pub attempts: u32,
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
}

#[derive(Debug, Clone, Default)]
struct Tables {
    conversations: BTreeMap<ConversationId, Row>,
    agents: BTreeMap<AgentId, (Role, AgentState)>,
    tags: BTreeMap<TagId, TagState>,
    inbound: Vec<(ConversationId, Timestamp, Inbound)>,
    emails: BTreeMap<EmailKey, ConversationId>,
    outbox: Vec<Outboxed>,
    events: Vec<(ConversationId, Event)>,
}

#[derive(Debug)]
pub struct MemoryRepo {
    tables: Mutex<Tables>,
    max_rows: usize,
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
        && prefix.len() <= 41
        && head.all(|c| c.is_ascii_lowercase() || c == '_' || c == '.');
    let segments: Vec<&str> = parts.collect();
    let segment_ok = |s: &&str| {
        (1..=80).contains(&s.len()) && s.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c) || c == '-')
    };
    prefix_ok && (1..=3).contains(&segments.len()) && segments.iter().all(segment_ok)
}

/// Contrainte de `outbox.recipient` : au plus 254 caractères, `^[^@[:space:][:cntrl:]<>]+@[^@[:space:][:cntrl:]<>]+$`.
fn recipient_ok(recipient: &str) -> bool {
    let part_ok = |p: &str| {
        !p.is_empty() && p.chars().all(|c| !(c == '@' || c == '<' || c == '>' || c.is_whitespace() || c.is_control()))
    };
    recipient.chars().count() <= 254
        && recipient.split_once('@').is_some_and(|(local, domain)| part_ok(local) && part_ok(domain))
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
    fn rows(&self) -> usize {
        self.conversations.len()
            + self.agents.len()
            + self.tags.len()
            + self.inbound.len()
            + self.emails.len()
            + self.outbox.len()
            + self.events.len()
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

    fn push_outbox(&mut self, kind: OutboxKind, key: String, now: Timestamp) -> Result<(), RepoError> {
        if !key_format_ok(&key) {
            return Err(database(CHECK_VIOLATION));
        }
        if self.outbox.iter().any(|o| o.key == key) {
            return Err(database(UNIQUE_VIOLATION));
        }
        self.outbox.push(Outboxed { kind, key, delivery: Delivery::Queued { attempts: 0, not_before: now } });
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
                        change.now,
                    )?;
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
        }
        self.events.extend(decided.events().iter().map(|e| (id, e.clone())));
        let mut linked = false;
        for item in change.outbox {
            // Déclencheur `outbox_fill_message_id` : un email sans lien prend celui de sa charge utile.
            let copied = match (item.kind, item.message_id, item.payload.get("message_id")) {
                (OutboxKind::SendEmail, None, Some(value)) if !value.is_null() => {
                    let text = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
                    MessageId::parse(&text).map_err(|_| database(INVALID_TEXT))?;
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
            self.push_outbox(item.kind, item.idempotency_key.clone(), change.now)?;
            linked |= copied || item.message_id.is_some();
        }
        // Clé étrangère vers `messages`, vérifiée au COMMIT : la simulation n'a aucun message.
        if linked {
            return Err(database(FOREIGN_KEY_VIOLATION));
        }
        let since = if next.status() == before { since } else { status_since(next.status(), change.now) };
        // Relue comme `PgRepo::load` : tags triés par identifiant, sans emplacement vide.
        let mut tags: Vec<TagId> = next.tags().collect();
        tags.sort();
        let version = next.version();
        let conversation = Conversation::restore(
            id,
            next.status(),
            next.assignee(),
            next.priority(),
            &tags,
            next.language().cloned(),
            version,
        )
        .map_err(|_| RepoError::Corrupt)?;
        self.conversations.insert(id, Row { conversation, since });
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

    /// Écrit sur une copie et ne la garde que si `write` réussit et que la borne de lignes tient.
    fn transaction<T>(&self, write: impl FnOnce(&mut Tables) -> Result<T, RepoError>) -> Result<T, RepoError> {
        let mut tables = self.lock();
        let mut copy = tables.clone();
        let result = write(&mut copy)?;
        if copy.rows() > self.max_rows {
            return Err(database(DISK_FULL));
        }
        *tables = copy;
        Ok(result)
    }

    /// Un agent de l'équipe (créé ou modifié). Refusé au-delà de la borne de lignes.
    pub fn add_agent(&self, id: AgentId, role: Role, state: AgentState) -> Result<(), RepoError> {
        self.transaction(|tables| {
            tables.agents.insert(id, (role, state));
            Ok(())
        })
    }

    /// Un tag du catalogue (créé ou modifié). Refusé au-delà de la borne de lignes.
    pub fn add_tag(&self, id: TagId, state: TagState) -> Result<(), RepoError> {
        self.transaction(|tables| {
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
            tables.conversations.insert(id, Row { conversation, since: status_since(status, now) });
            Ok(())
        })
    }

    /// Un message entrant de la demande `id`. Refusé au-delà de la borne de lignes.
    pub fn add_inbound(&self, id: ConversationId, at: Timestamp, inbound: Inbound) -> Result<(), RepoError> {
        self.transaction(|tables| {
            tables.inbound.push((id, at, inbound));
            Ok(())
        })
    }

    /// Un dépôt vide qui refuse d'écrire au-delà de `max_rows` lignes en tout (`MEMORY_MAX_ROWS` par défaut).
    pub fn with_max_rows(max_rows: usize) -> Self {
        Self { tables: Mutex::new(Tables::default()), max_rows }
    }

    /// Réception d'un email (P2-T1b, modèle de `store::ingest`) : un email déjà reçu ne fait rien ; sinon, en une
    /// écriture, l'empreinte et une demande neuve (`to` vide) ou un message du contact dans la demande `to`.
    pub fn ingest(
        &self,
        key: EmailKey,
        to: Option<ConversationId>,
        new_id: ConversationId,
        now: Timestamp,
    ) -> Result<Ingested, RepoError> {
        let version = Version::new(0).map_err(|_| RepoError::Corrupt)?;
        let fresh =
            Conversation::restore(new_id, ConversationStatus::Open, None, Priority::Normal, &[], None, version)?;
        self.transaction(|tables| {
            if tables.emails.contains_key(&key) {
                return Ok(Ingested::Duplicate);
            }
            let ingested = match to {
                Some(id) if tables.conversations.contains_key(&id) => {
                    tables.inbound.push((id, now, Inbound::Contact));
                    Ingested::Added(id)
                }
                Some(_) => return Err(RepoError::NotFound),
                None if tables.conversations.contains_key(&new_id) => return Err(database(UNIQUE_VIOLATION)),
                None => {
                    tables.conversations.insert(new_id, Row { conversation: fresh, since: now });
                    Ingested::Opened(new_id)
                }
            };
            let id = match ingested {
                Ingested::Opened(id) | Ingested::Added(id) => id,
                Ingested::Duplicate => return Ok(ingested),
            };
            tables.emails.insert(key, id);
            Ok(ingested)
        })
    }

    /// Emails reçus, par empreinte.
    pub fn emails(&self) -> BTreeMap<EmailKey, ConversationId> {
        self.lock().emails.clone()
    }

    /// Réserve la plus ancienne ligne prête de l'outbox pour `OUTBOX_LEASE_SECS`.
    pub fn claim(&self, now: Timestamp) -> Result<Option<Claim>, RepoError> {
        let lease = std::time::Duration::from_secs(limits::OUTBOX_LEASE_SECS);
        let lease_until = now.checked_add(lease).map_err(|_| RepoError::Corrupt)?;
        self.transaction(|tables| {
            let ready = tables
                .outbox
                .iter_mut()
                .find(|o| matches!(o.delivery, Delivery::Queued { not_before, .. } if not_before <= now));
            let Some(item) = ready else { return Ok(None) };
            let Delivery::Queued { attempts, .. } = item.delivery else { return Err(RepoError::Corrupt) };
            let attempts = attempts.saturating_add(1);
            item.delivery = Delivery::Claimed { attempts, lease_until };
            Ok(Some(Claim { key: item.key.clone(), attempts }))
        })
    }

    /// Note l'issue d'une réservation encore tenue ; `false` si elle a été balayée entre-temps (rien ne change).
    /// Échec passager : rendue après le délai de `OUTBOX_BACKOFF_SECS`, close après `OUTBOX_MAX_ATTEMPTS` essais.
    pub fn finish(&self, claim: &Claim, attempt: Attempt, now: Timestamp) -> Result<bool, RepoError> {
        let backoff = limits::OUTBOX_BACKOFF_SECS;
        let index = usize::try_from(claim.attempts.saturating_sub(1)).unwrap_or(usize::MAX);
        let delay = backoff.get(index).or(backoff.last()).copied().unwrap_or(60);
        let not_before = now.checked_add(std::time::Duration::from_secs(delay)).map_err(|_| RepoError::Corrupt)?;
        self.transaction(|tables| {
            let held = tables.outbox.iter_mut().find(|o| {
                o.key == claim.key
                    && matches!(o.delivery, Delivery::Claimed { attempts, .. } if attempts == claim.attempts)
            });
            let Some(item) = held else { return Ok(false) };
            item.delivery = match attempt {
                Attempt::Sent => Delivery::Sent,
                Attempt::Permanent => Delivery::Dead(DeadReason::Permanent),
                Attempt::Transient if claim.attempts >= limits::OUTBOX_MAX_ATTEMPTS => {
                    Delivery::Dead(DeadReason::Exhausted)
                }
                Attempt::Transient => Delivery::Queued { attempts: claim.attempts, not_before },
            };
            Ok(true)
        })
    }

    /// Balayage : une réservation dont le bail a expiré finit « résultat inconnu », jamais renvoyée. Rend leur nombre
    /// (une alerte s'il n'est pas nul).
    pub fn sweep(&self, now: Timestamp) -> Result<u32, RepoError> {
        self.transaction(|tables| {
            let mut swept = 0_u32;
            for item in &mut tables.outbox {
                if matches!(item.delivery, Delivery::Claimed { lease_until, .. } if lease_until <= now) {
                    item.delivery = Delivery::Dead(DeadReason::Unknown);
                    swept = swept.saturating_add(1);
                }
            }
            Ok(swept)
        })
    }

    /// Événements écrits pour la demande `id`, dans l'ordre.
    pub fn events_of(&self, id: ConversationId) -> Vec<Event> {
        self.lock().events.iter().filter(|(c, _)| *c == id).map(|(_, e)| e.clone()).collect()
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
