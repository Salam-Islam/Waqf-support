//! Batterie de contrat du dépôt des conversations (P2-T1, ARCHITECTURE §3) : un seul jeu de tests, joué sur `PgRepo`
//! (vrai PostgreSQL, rôle `app_rw`) et sur `MemoryRepo`. Chaque cas reprend le sens d'un test de
//! `store/tests/conversation_repo.rs` (cité), réduit à ce que le dépôt montre par ses méthodes ; les détails propres à
//! PostgreSQL (verrou de ligne, `NOTIFY`, audit, colonnes) restent testés là-bas seulement.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry};
use domain::authz::{CanAssign, can_assign, can_note, can_reception, can_reply};
use domain::conversation::{Actor, ConversationStatus, Priority};
use domain::decide::{Command, Conversation, Decided, Event, SinceQueued, State, apply, decide};
use domain::role::Role;
use domain::{AgentId, ConversationId, Locale, MessageId, TagId, Timestamp, Version};
use serde_json::json;
use sim::memory::{AgentState, Inbound, MemoryRepo, TagState};
use sim::repo::Repo;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::conversation::{Aging, Change, Due, OutboxItem, OutboxKind, PgRepo, RepoError};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const OTHER: &str = "0190a8f0-0000-7000-8000-00000000000b";
const NOW: i64 = 1_796_205_600_000_000; // 2026-12-02 10:00 UTC

fn now(offset_s: i64) -> TestResult<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW + offset_s * 1_000_000)?)
}

/// Une implémentation du dépôt et de quoi préparer ses données (ce que l'ingestion, l'équipe et le catalogue écrivent).
trait Target {
    type R: Repo;
    fn repo(&self) -> &Self::R;
    async fn agent(&self, id: &str, role: Role, state: AgentState) -> TestResult<AgentId>;
    async fn disable(&self, id: AgentId) -> TestResult;
    async fn tag(&self, slug: &str, state: TagState) -> TestResult<TagId>;
    /// Une demande neuve (version 0, priorité normale) : ouverte, en attente depuis `since` ou résolue par le système.
    async fn conversation(&self, status: ConversationStatus, since: Timestamp) -> TestResult<ConversationId>;
    async fn inbound(&self, id: ConversationId, at: Timestamp, inbound: Inbound) -> TestResult;
    /// (genre, clé d'idempotence) de toute l'outbox, par clé.
    async fn outbox(&self) -> TestResult<Vec<(String, String)>>;
    async fn events(&self, id: ConversationId) -> TestResult<usize>;
}

// ===== PostgreSQL =====

struct Pg {
    pool: PgPool,
    repo: PgRepo,
}

async fn pg(pool: PgPool) -> TestResult<Pg> {
    let options = (*pool.connect_options()).clone();
    let app = PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app_rw").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await?;
    Ok(Pg { pool, repo: PgRepo::new(app) })
}

impl Target for Pg {
    type R = PgRepo;
    fn repo(&self) -> &PgRepo {
        &self.repo
    }
    async fn agent(&self, id: &str, role: Role, state: AgentState) -> TestResult<AgentId> {
        sqlx::query(
            "INSERT INTO agents (id, email, display_name, role, disabled_at)
             VALUES ($1::uuid, $1 || '@example.org', 'Agent', $2::agent_role, CASE WHEN $3 THEN now() END)",
        )
        .bind(id)
        .bind(role.as_str())
        .bind(state == AgentState::Disabled)
        .execute(&self.pool)
        .await?;
        Ok(AgentId::parse(id)?)
    }
    async fn disable(&self, id: AgentId) -> TestResult {
        sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid")
            .bind(id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }
    async fn tag(&self, slug: &str, state: TagState) -> TestResult<TagId> {
        let id: String = sqlx::query_scalar(
            "INSERT INTO tags (slug, label, color, archived_at)
             VALUES ($1, '{\"fr\":\"X\",\"ar\":\"X\",\"en\":\"X\"}', '#336699', CASE WHEN $2 THEN now() END)
             RETURNING id::text",
        )
        .bind(slug)
        .bind(state == TagState::Archived)
        .fetch_one(&self.pool)
        .await?;
        Ok(TagId::parse(&id)?)
    }
    async fn conversation(&self, status: ConversationStatus, since: Timestamp) -> TestResult<ConversationId> {
        let (status, since, by) = match status {
            ConversationStatus::Open => ("open", since, None),
            ConversationStatus::Pending { since } => ("pending", since, None),
            ConversationStatus::Resolved { at, by: Actor::System } => ("resolved", at, Some("system")),
            other => return Err(format!("statut de départ non prévu : {other:?}").into()),
        };
        let id: String = sqlx::query_scalar(
            "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
             INSERT INTO conversations (contact_id, channel, status, status_since, status_by_kind)
             SELECT id, 'email', $1::conv_status, 'epoch'::timestamptz + $2 * interval '1 microsecond', $3
             FROM c RETURNING id::text",
        )
        .bind(status)
        .bind(since.as_unix_micros())
        .bind(by)
        .fetch_one(&self.pool)
        .await?;
        Ok(ConversationId::parse(&id)?)
    }
    async fn inbound(&self, id: ConversationId, at: Timestamp, inbound: Inbound) -> TestResult {
        let category = match inbound {
            Inbound::Contact => "spam",
            Inbound::AutoReply => "auto_reply_header",
        };
        sqlx::query(
            "WITH m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
                        SELECT id, 'inbound', contact_id, 'x', 'epoch'::timestamptz + $2 * interval '1 microsecond'
                        FROM conversations WHERE id = $1::uuid RETURNING id)
             INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category, from_junk)
             SELECT id, sha256(convert_to(id::text, 'UTF8')), sha256(convert_to(id::text || 'brut', 'UTF8')),
                    'contact@example.org', '{}', $3, $3 = 'spam'
             FROM m",
        )
        .bind(id.to_string())
        .bind(at.as_unix_micros())
        .bind(category)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
    async fn outbox(&self) -> TestResult<Vec<(String, String)>> {
        Ok(sqlx::query_as("SELECT kind::text, idempotency_key FROM outbox ORDER BY idempotency_key")
            .fetch_all(&self.pool)
            .await?)
    }
    async fn events(&self, id: ConversationId) -> TestResult<usize> {
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM conversation_events WHERE conversation_id = $1::uuid")
            .bind(id.to_string())
            .fetch_one(&self.pool)
            .await?;
        Ok(usize::try_from(n)?)
    }
}

// ===== Mémoire =====

struct Memory {
    repo: MemoryRepo,
    next: std::cell::Cell<u64>,
}

fn memory() -> Memory {
    Memory { repo: MemoryRepo::new(), next: std::cell::Cell::new(0x100) }
}

impl Target for Memory {
    type R = MemoryRepo;
    fn repo(&self) -> &MemoryRepo {
        &self.repo
    }
    async fn agent(&self, id: &str, role: Role, state: AgentState) -> TestResult<AgentId> {
        let id = AgentId::parse(id)?;
        self.repo.add_agent(id, role, state)?;
        Ok(id)
    }
    async fn disable(&self, id: AgentId) -> TestResult {
        self.repo.add_agent(id, Role::Agent, AgentState::Disabled)?;
        Ok(())
    }
    async fn tag(&self, _slug: &str, state: TagState) -> TestResult<TagId> {
        let id = TagId::parse(&self.fresh_uuid())?;
        self.repo.add_tag(id, state)?;
        Ok(id)
    }
    async fn conversation(&self, status: ConversationStatus, since: Timestamp) -> TestResult<ConversationId> {
        let id = ConversationId::parse(&self.fresh_uuid())?;
        self.repo.insert(id, status, since)?;
        Ok(id)
    }
    async fn inbound(&self, id: ConversationId, at: Timestamp, inbound: Inbound) -> TestResult {
        self.repo.add_inbound(id, at, inbound)?;
        Ok(())
    }
    async fn outbox(&self) -> TestResult<Vec<(String, String)>> {
        let kind = |k: OutboxKind| match k {
            OutboxKind::SendEmail => "send_email",
            OutboxKind::AckEmail => "ack_email",
            OutboxKind::NotifyAgent => "notify_agent",
            OutboxKind::AiTask => "ai_task",
            OutboxKind::Webhook => "webhook",
        };
        let mut rows: Vec<_> = self.repo.outbox().into_iter().map(|o| (kind(o.kind).to_owned(), o.key)).collect();
        rows.sort_by(|a, b| a.1.cmp(&b.1));
        Ok(rows)
    }
    async fn events(&self, id: ConversationId) -> TestResult<usize> {
        Ok(self.repo.event_count(id))
    }
}

impl Memory {
    fn fresh_uuid(&self) -> String {
        let n = self.next.get() + 1;
        self.next.set(n);
        // Ni ordre ni motif communs avec les identifiants de PostgreSQL : la batterie ne doit pas en dépendre.
        format!("{:08x}-0000-7000-8000-{:012x}", n.wrapping_mul(0x9E37_79B9) & 0xffff_ffff, n)
    }
}

// ===== Aides communes =====

fn handler(agent: AgentId) -> TestResult<CanAssign> {
    Ok(can_assign(&testkit::active_principal(agent, Role::Agent)?)?)
}

async fn state<T: Target>(t: &T, id: ConversationId) -> TestResult<State> {
    Ok(State::Opened(Box::new(t.repo().load(id).await?.ok_or("conversation absente")?)))
}

async fn decided<T: Target>(t: &T, id: ConversationId, command: Command, at: Timestamp) -> TestResult<Decided> {
    Ok(decide(&state(t, id).await?, command, at)?)
}

fn change(decided: &Decided, at: Timestamp) -> Change<'_> {
    Change { decided, now: at, outbox: &[], audit: None }
}

async fn version<T: Target>(t: &T, id: ConversationId) -> TestResult<u64> {
    Ok(t.repo().load(id).await?.ok_or("conversation absente")?.version().get())
}

fn sqlstate(result: &Result<impl std::fmt::Debug, RepoError>) -> Option<&str> {
    match result {
        Err(RepoError::Database { sqlstate }) => sqlstate.as_deref(),
        _ => None,
    }
}

async fn open<T: Target>(t: &T) -> TestResult<(ConversationId, AgentId)> {
    let agent = t.agent(AGENT, Role::Agent, AgentState::Active).await?;
    Ok((t.conversation(ConversationStatus::Open, now(-60)?).await?, agent))
}

// ===== Les cas =====

/// Sens de `ac_p0_t5c_stale_version_rejected` : une décision prise sur une version dépassée est refusée sans rien écrire.
async fn stale_version_rejected<T: Target>(t: &T) -> TestResult {
    let (id, agent) = open(t).await?;
    let version0 = state(t, id).await?;
    let assign = decide(&version0, Command::Assign { cap: handler(agent)?, agent }, now(0)?)?;
    let done = t.repo().commit(change(&assign, now(0)?)).await?;
    assert_eq!((done.version.get(), done.events), (1, vec![Event::Assigned { agent, rule: None }]));
    let note = decide(
        &version0,
        Command::AddNote { cap: can_note(&testkit::active_principal(agent, Role::Agent)?)? },
        now(1)?,
    )?;
    let stale = t.repo().commit(change(&note, now(1)?)).await;
    assert!(matches!(stale, Err(RepoError::StaleVersion)), "{stale:?}");
    assert_eq!((version(t, id).await?, t.events(id).await?), (1, 1));
    Ok(())
}

/// Sens de `ac_p0_t5c_every_status_roundtrips` : chaque décision écrite puis relue redonne exactement l'état du domaine,
/// et la version augmente de 1 à chaque fois (INV-3). Le début du statut se voit par les échéances.
async fn every_change_roundtrips<T: Target>(t: &T) -> TestResult {
    let (id, agent) = open(t).await?;
    let tag = t.tag("ecran", TagState::Active).await?;
    let note = || {
        can_note(&testkit::active_principal(agent, Role::Agent).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
    };
    let reception = can_reception(&testkit::active_principal(agent, Role::Admin)?)?;
    let resolved_at = 150;
    let steps = [
        Command::Snooze { cap: handler(agent)?, until: now(3600)? },
        Command::Unsnooze { cap: handler(agent)? },
        Command::SetPriority { cap: handler(agent)?, priority: Priority::Urgent },
        Command::Tag { cap: handler(agent)?, tag },
        Command::Assign { cap: handler(agent)?, agent },
        Command::AddNote { cap: note()? },
        Command::Untag { cap: handler(agent)?, tag },
        Command::Resolve { cap: handler(agent)? },
        Command::Reopen { cap: handler(agent)? },
        Command::Snooze { cap: handler(agent)?, until: now(7200)? },
        Command::MarkSpam { cap: handler(agent)? },
        Command::NotSpam { cap: reception },
        Command::SetLanguage { cap: handler(agent)?, language: Locale::parse("ar")? },
        Command::Snooze { cap: handler(agent)?, until: now(135)? },
        Command::WakeSnoozed,
        Command::Resolve { cap: handler(agent)? },
        Command::AutoClose { delays: domain::sla::AutoDelays::default() },
    ];
    // Instant de chaque pas : toutes les 10 s, le réveil après l'échéance, la clôture 720 h après la résolution.
    let offsets = |n: usize| -> TestResult<i64> {
        Ok(match n {
            15 => resolved_at,
            16 => resolved_at + 720 * 3600,
            _ => i64::try_from(n)? * 10,
        })
    };
    let mut expected = state(t, id).await?;
    let mut written = 0;
    for (n, command) in steps.into_iter().enumerate() {
        let at = now(offsets(n)?)?;
        let label = format!("{command:?}");
        let before = version(t, id).await?;
        let done = t.repo().commit(change(&decided(t, id, command, at).await?, at)).await?;
        assert_eq!(done.version.get(), before + 1, "INV-3 après {label}");
        expected = apply(&expected, &done.events)?;
        assert_eq!(state(t, id).await?, expected, "après {label}");
        written += done.events.len();
        assert_eq!(t.events(id).await?, written, "les événements de la décision, {label}");
        if n == 0 {
            assert_eq!(t.repo().due_snoozed(now(3600)?, None, 10).await?, [Due { id, until: now(3600)? }]);
        }
        if n == 7 {
            assert_eq!(
                t.repo().due_aged(Aging::Resolved, at, None, 10).await?,
                [Due { id, until: at }],
                "résolue à {at:?}"
            );
        }
    }
    // Un statut inchangé garde son début : la priorité, les tags ou une note ne remettent pas l'horloge à zéro.
    let pending = t.conversation(ConversationStatus::Pending { since: now(0)? }, now(0)?).await?;
    let raise =
        decided(t, pending, Command::SetPriority { cap: handler(agent)?, priority: Priority::High }, now(50)?).await?;
    t.repo().commit(change(&raise, now(50)?)).await?;
    assert_eq!(t.repo().due_aged(Aging::Pending, now(10)?, None, 10).await?, [Due { id: pending, until: now(0)? }]);
    Ok(())
}

/// Une demande inconnue : rien à lire, rien à écrire.
async fn unknown_conversation<T: Target>(t: &T) -> TestResult {
    let (_, agent) = open(t).await?;
    let ghost = ConversationId::parse("0190a8f0-0000-7000-8000-0000000000ff")?;
    assert!(t.repo().load(ghost).await?.is_none());
    let restored =
        Conversation::restore(ghost, ConversationStatus::Open, None, Priority::Normal, &[], None, Version::new(0)?)?;
    let resolve = decide(&State::Opened(Box::new(restored)), Command::Resolve { cap: handler(agent)? }, now(0)?)?;
    let result = t.repo().commit(change(&resolve, now(0)?)).await;
    assert!(matches!(result, Err(RepoError::NotFound)), "{result:?}");
    assert!(matches!(t.repo().commit_aged(change(&resolve, now(0)?)).await, Err(RepoError::NotFound)));
    Ok(())
}

/// Sens de la fin de `ac_p0_t5c_stale_version_rejected` (P1-T11b) : un tag inconnu ou archivé est refusé, rien n'est écrit.
async fn tag_unavailable<T: Target>(t: &T) -> TestResult {
    let (id, agent) = open(t).await?;
    let archived = t.tag("ancien", TagState::Archived).await?;
    let unknown = TagId::parse("0190a8f0-0000-7000-8000-0000000000ee")?;
    for tag in [archived, unknown] {
        let refused = decided(t, id, Command::Tag { cap: handler(agent)?, tag }, now(0)?).await?;
        let result = t.repo().commit(change(&refused, now(0)?)).await;
        assert!(matches!(result, Err(RepoError::TagUnavailable)), "{tag:?} : {result:?}");
    }
    assert_eq!((version(t, id).await?, t.events(id).await?), (0, 0));
    let active = t.tag("ecran", TagState::Active).await?;
    t.repo()
        .commit(change(&decided(t, id, Command::Tag { cap: handler(agent)?, tag: active }, now(1)?).await?, now(1)?))
        .await?;
    let tagged = t.repo().load(id).await?.ok_or("conversation absente")?;
    assert_eq!((tagged.tags().collect::<Vec<_>>(), tagged.version().get()), (vec![active], 1));
    Ok(())
}

/// Revue de la PR 298 (F1) : `load` rend les tags triés par identifiant et tassés, quel que soit l'ordre des ajouts et
/// des retraits ; une demande relue est égale (`==`) à la même demande reconstituée avec ses tags triés.
async fn tags_read_sorted<T: Target>(t: &T) -> TestResult {
    let (id, agent) = open(t).await?;
    let mut tags = [t.tag("ecran", TagState::Active).await?, t.tag("son", TagState::Active).await?];
    tags.sort();
    let [low, high] = tags;
    let gestures = |tag, untag: bool| -> TestResult<Command> {
        Ok(if untag {
            Command::Untag { cap: handler(agent)?, tag }
        } else {
            Command::Tag { cap: handler(agent)?, tag }
        })
    };
    for (n, (tag, untag)) in [(high, false), (low, false), (high, true), (high, false)].into_iter().enumerate() {
        let at = now(i64::try_from(n)?)?;
        t.repo().commit(change(&decided(t, id, gestures(tag, untag)?, at).await?, at)).await?;
    }
    let expected = Conversation::restore(
        id,
        ConversationStatus::Open,
        None,
        Priority::Normal,
        &[low, high],
        None,
        Version::new(4)?,
    )?;
    assert_eq!(t.repo().load(id).await?, Some(expected));
    // Ajoutés du plus grand au plus petit sur une autre demande : même ordre relu.
    let other = t.conversation(ConversationStatus::Open, now(-60)?).await?;
    for (n, tag) in [high, low].into_iter().enumerate() {
        let at = now(i64::try_from(n)?)?;
        t.repo().commit(change(&decided(t, other, gestures(tag, false)?, at).await?, at)).await?;
    }
    let expected = Conversation::restore(
        other,
        ConversationStatus::Open,
        None,
        Priority::Normal,
        &[low, high],
        None,
        Version::new(2)?,
    )?;
    assert_eq!(t.repo().load(other).await?, Some(expected));
    Ok(())
}

/// Revue de la PR 298 (F2) : l'auteur d'une résolution ou d'un classement en indésirable est une clé étrangère vers
/// `agents` (`status_by_agent`) : un agent inconnu est refusé (23503) et rien n'est écrit. Un geste sans auteur de statut
/// (priorité) n'a pas cette contrainte.
async fn status_author_must_exist<T: Target>(t: &T) -> TestResult {
    let (id, _) = open(t).await?;
    let ghost = AgentId::parse("0190a8f0-0000-7000-8000-0000000000d9")?;
    for command in [Command::Resolve { cap: handler(ghost)? }, Command::MarkSpam { cap: handler(ghost)? }] {
        let refused = decided(t, id, command, now(0)?).await?;
        let result = t.repo().commit(change(&refused, now(0)?)).await;
        assert_eq!(sqlstate(&result), Some("23503"), "{result:?}");
    }
    assert_eq!((version(t, id).await?, t.events(id).await?), (0, 0));
    let raise =
        decided(t, id, Command::SetPriority { cap: handler(ghost)?, priority: Priority::High }, now(1)?).await?;
    assert_eq!(t.repo().commit(change(&raise, now(1)?)).await?.version.get(), 1);
    Ok(())
}

/// Sens de `ac_p1_t11_assignee_checked_in_write_transaction` : un agent désactivé, un `viewer` ou un inconnu n'est jamais
/// assigné, et rien n'est écrit. Une assignation par un autre agent annonce la demande à l'assigné (P1-T10c), jamais à soi.
async fn assignee_checked<T: Target>(t: &T) -> TestResult {
    let (id, agent) = open(t).await?;
    let disabled = t.agent("0190a8f0-0000-7000-8000-0000000000d1", Role::Agent, AgentState::Disabled).await?;
    let viewer = t.agent("0190a8f0-0000-7000-8000-0000000000d2", Role::Viewer, AgentState::Active).await?;
    let unknown = AgentId::parse("0190a8f0-0000-7000-8000-0000000000d3")?;
    for target in [disabled, viewer, unknown] {
        let refused = decided(t, id, Command::Assign { cap: handler(agent)?, agent: target }, now(1)?).await?;
        let result = t.repo().commit(change(&refused, now(1)?)).await;
        assert!(matches!(result, Err(RepoError::AssigneeUnavailable)), "{target} : {result:?}");
    }
    assert_eq!((version(t, id).await?, t.events(id).await?, t.outbox().await?.len()), (0, 0, 0));
    let to_self = decided(t, id, Command::Assign { cap: handler(agent)?, agent }, now(2)?).await?;
    t.repo().commit(change(&to_self, now(2)?)).await?;
    assert_eq!(t.outbox().await?, [], "jamais d'annonce à soi-même");
    let other = t.agent(OTHER, Role::Admin, AgentState::Active).await?;
    let to_other = decided(t, id, Command::Assign { cap: handler(agent)?, agent: other }, now(3)?).await?;
    t.repo().commit(change(&to_other, now(3)?)).await?;
    let key = format!("conversation_assigned:{id}:2");
    assert_eq!(t.outbox().await?, [("notify_agent".to_owned(), key)]);
    Ok(())
}

/// Audit du 22 déc. 2026 (D-4, S1) : le système ne retire une demande qu'à quelqu'un qui ne peut plus la traiter, vérifié
/// dans la transaction d'écriture (compte réactivé entre-temps : version périmée, rien n'est écrit) ; un agent la rend
/// quand il veut. Ni l'un ni l'autre n'envoie d'annonce.
async fn assignee_released<T: Target>(t: &T) -> TestResult {
    let (id, agent) = open(t).await?;
    let assign = decided(t, id, Command::Assign { cap: handler(agent)?, agent }, now(1)?).await?;
    t.repo().commit(change(&assign, now(1)?)).await?;
    let early = decided(t, id, Command::ReleaseAssignee, now(2)?).await?;
    let result = t.repo().commit(change(&early, now(2)?)).await;
    assert!(matches!(result, Err(RepoError::StaleVersion)), "encore assignable : {result:?}");
    assert_eq!((version(t, id).await?, t.events(id).await?), (1, 1));
    let given_back = decided(t, id, Command::Unassign { cap: handler(agent)? }, now(3)?).await?;
    let done = t.repo().commit(change(&given_back, now(3)?)).await?;
    assert_eq!((done.version.get(), done.events), (2, vec![Event::Unassigned { agent }]));
    let again = decided(t, id, Command::Assign { cap: handler(agent)?, agent }, now(4)?).await?;
    t.repo().commit(change(&again, now(4)?)).await?;
    t.disable(agent).await?;
    let release = decided(t, id, Command::ReleaseAssignee, now(5)?).await?;
    let done = t.repo().commit(change(&release, now(5)?)).await?;
    assert_eq!((done.version.get(), done.events), (4, vec![Event::Unassigned { agent }]));
    assert_eq!(t.repo().load(id).await?.and_then(|c| c.assignee()), None);
    assert_eq!(t.outbox().await?, []);
    Ok(())
}

/// Sens de `ac_p0_t5c_atomic_state_event_outbox` : un effet refusé par l'outbox (clé déjà prise, clé mal formée, email
/// sans message ou vers un message inconnu) annule toute la décision ; sans refus, tout est écrit ensemble.
async fn outbox_all_or_nothing<T: Target>(t: &T) -> TestResult {
    let (id, agent) = open(t).await?;
    let item = |kind, key: &str, message: Option<MessageId>| OutboxItem {
        kind,
        idempotency_key: key.to_owned(),
        payload: json!({ "conversation_id": id.to_string() }),
        message_id: message,
        recipient: None,
    };
    let ghost = MessageId::parse("0190a8f0-0000-7000-8000-0000000000cc")?;
    let duplicate = [item(OutboxKind::NotifyAgent, "test:0a", None), item(OutboxKind::NotifyAgent, "test:0a", None)];
    let prefix_42 = format!("{}:1", "a".repeat(42));
    let refused: [(&[OutboxItem], &str); 10] = [
        (&duplicate, "23505"),
        (&[item(OutboxKind::NotifyAgent, "Test:0a", None)], "23514"),
        (&[item(OutboxKind::NotifyAgent, "test:0A", None)], "23514"),
        (&[item(OutboxKind::SendEmail, "test:0b", None)], "23514"),
        (&[item(OutboxKind::NotifyAgent, "test:0c", Some(ghost))], "23503"),
        // Bornes du préfixe (au plus 41 caractères) et forme minimale (préfixe puis au moins un segment non vide).
        (&[item(OutboxKind::NotifyAgent, &prefix_42, None)], "23514"),
        (&[item(OutboxKind::NotifyAgent, "a", None)], "23514"),
        (&[item(OutboxKind::NotifyAgent, "a:", None)], "23514"),
        // Un caractère nul ne passe pas dans un texte de PostgreSQL : refusé avant toute contrainte (revue PR 298, M1).
        (&[item(OutboxKind::NotifyAgent, "test:0\u{0}", None)], "22021"),
        (
            &[OutboxItem { payload: json!({ "note": "a\u{0}b" }), ..item(OutboxKind::NotifyAgent, "test:0d", None) }],
            "22P05",
        ),
    ];
    let decision = decided(t, id, Command::Resolve { cap: handler(agent)? }, now(0)?).await?;
    for (outbox, code) in refused {
        let result = t.repo().commit(Change { outbox, ..change(&decision, now(0)?) }).await;
        assert_eq!(sqlstate(&result), Some(code), "{outbox:?} : {result:?}");
    }
    assert_eq!((version(t, id).await?, t.events(id).await?, t.outbox().await?.len()), (0, 0, 0));
    let keys =
        ["test.x_y:0d", "test:0e:1f-2a:3", &format!("test:{}", "f".repeat(80)), &format!("{}:1", "a".repeat(41))];
    let working: Vec<_> = keys.iter().map(|k| item(OutboxKind::NotifyAgent, k, None)).collect();
    t.repo().commit(Change { outbox: &working, ..change(&decision, now(0)?) }).await?;
    let mut expected: Vec<_> = keys.iter().map(|k| ("notify_agent".to_owned(), (*k).to_owned())).collect();
    expected.sort_by(|a, b| a.1.cmp(&b.1));
    assert_eq!(t.outbox().await?, expected);
    // Une clé déjà écrite par une décision précédente est refusée aussi : jamais deux effets pour la même clé.
    let reopen = decided(t, id, Command::Reopen { cap: handler(agent)? }, now(1)?).await?;
    let again = [item(OutboxKind::NotifyAgent, "test.x_y:0d", None)];
    let result = t.repo().commit(Change { outbox: &again, ..change(&reopen, now(1)?) }).await;
    assert_eq!(sqlstate(&result), Some("23505"));
    let too_long = [item(OutboxKind::NotifyAgent, &format!("test:{}", "f".repeat(81)), None)];
    let result = t.repo().commit(Change { outbox: &too_long, ..change(&reopen, now(1)?) }).await;
    assert_eq!(sqlstate(&result), Some("23514"));
    let four = [item(OutboxKind::NotifyAgent, "test:1:2:3:4", None)];
    let result = t.repo().commit(Change { outbox: &four, ..change(&reopen, now(1)?) }).await;
    assert_eq!(sqlstate(&result), Some("23514"));
    // Destinataire mal formé (contrainte de `recipient`), au plus 254 caractères.
    let to = |recipient: &str| OutboxItem {
        recipient: Some(recipient.to_owned()),
        ..item(OutboxKind::NotifyAgent, "test:5", None)
    };
    let long = format!("{}@example.org", "a".repeat(242));
    for bad in [
        "pas une adresse",
        "a b@example.org",
        "<a@example.org>",
        "a@b@example.org",
        "@example.org",
        "a@",
        "a\u{7}@b.org",
        &format!("a{long}"),
    ] {
        let result = t.repo().commit(Change { outbox: &[to(bad)], ..change(&reopen, now(1)?) }).await;
        assert_eq!(sqlstate(&result), Some("23514"), "{bad:?}");
    }
    let result = t.repo().commit(Change { outbox: &[to("a\u{0}@b.org")], ..change(&reopen, now(1)?) }).await;
    assert_eq!(sqlstate(&result), Some("22021"), "{result:?}");
    // Email sans `message_id` mais dont la charge utile en porte un : la base le recopie (déclencheur), puis le lien
    // vers un message inconnu est refusé ; une valeur qui n'est pas un UUID est refusée à la recopie.
    let with_payload = |value: serde_json::Value| OutboxItem {
        payload: json!({ "message_id": value }),
        ..item(OutboxKind::SendEmail, "test:6", None)
    };
    let result =
        t.repo().commit(Change { outbox: &[with_payload(json!(ghost.to_string()))], ..change(&reopen, now(1)?) }).await;
    assert_eq!(sqlstate(&result), Some("23503"), "{result:?}");
    let result =
        t.repo().commit(Change { outbox: &[with_payload(json!("pas-un-uuid"))], ..change(&reopen, now(1)?) }).await;
    assert_eq!(sqlstate(&result), Some("22P02"), "{result:?}");
    // Le type `uuid` lit aussi d'autres graphies (revue PR 298, M2) : la recopie réussit, puis le lien est refusé.
    let plain = ghost.to_string();
    for other in [
        format!("{{{plain}}}"),
        plain.replace('-', ""),
        plain.to_uppercase(),
        format!("{}-{}", &plain[..4], &plain[4..]),
    ] {
        let result =
            t.repo().commit(Change { outbox: &[with_payload(json!(other))], ..change(&reopen, now(1)?) }).await;
        assert_eq!(sqlstate(&result), Some("23503"), "{other} : {result:?}");
    }
    for bad in [
        format!("{{{plain}"),
        format!("-{plain}"),
        format!("{plain}-"),
        plain.replacen('-', "--", 1),
        format!("{plain}0"),
    ] {
        let result = t.repo().commit(Change { outbox: &[with_payload(json!(bad))], ..change(&reopen, now(1)?) }).await;
        assert_eq!(sqlstate(&result), Some("22P02"), "{bad} : {result:?}");
    }
    let result =
        t.repo().commit(Change { outbox: &[with_payload(serde_json::Value::Null)], ..change(&reopen, now(1)?) }).await;
    assert_eq!(sqlstate(&result), Some("23514"), "{result:?}");
    assert_eq!(version(t, id).await?, 1);
    let fine = [to(&long), OutboxItem { idempotency_key: "test:7".into(), ..to("contact@example.org") }];
    t.repo().commit(Change { outbox: &fine, ..change(&reopen, now(1)?) }).await?;
    assert_eq!(version(t, id).await?, 2);
    Ok(())
}

/// Sens de `ac_p0_t5c_atomic_state_event_outbox` (auteur) : l'audit est au nom de l'auteur de la décision ; une réponse
/// publique et son envoi ne passent pas par `commit` (`reply`, `send`). Rien n'est écrit.
async fn refused_before_writing<T: Target>(t: &T) -> TestResult {
    let (id, agent) = open(t).await?;
    let decision = decided(t, id, Command::Resolve { cap: handler(agent)? }, now(0)?).await?;
    let other = AgentId::parse(OTHER)?;
    for actor in [AuditActor::Agent(other), AuditActor::System] {
        let forged = AuditEntry {
            actor,
            action: AuditCode::from_static("conversation.resolved")?,
            target: None,
            ip_hash: None,
            details: AuditDetails::new(),
        };
        let result = t.repo().commit(Change { audit: Some(&forged), ..change(&decision, now(0)?) }).await;
        assert!(matches!(result, Err(RepoError::ActorMismatch)), "{actor:?} : {result:?}");
    }
    let message = MessageId::parse("0190a8f0-0000-7000-8000-0000000000cd")?;
    let cap = can_reply(&testkit::active_principal(agent, Role::Agent)?)?;
    let reply = decided(t, id, Command::SendPublicReply { cap, expected: Version::new(0)?, message }, now(0)?).await?;
    let sent = decided(
        t,
        id,
        Command::RecordPublicReplySent { cap: testkit::send_worker_capability(), message, since: SinceQueued::Nothing },
        now(0)?,
    )
    .await?;
    let failed =
        decided(t, id, Command::RecordPublicReplyFailed { cap: testkit::send_worker_capability(), message }, now(0)?)
            .await?;
    for decision in [reply, sent, failed] {
        let result = t.repo().commit(change(&decision, now(0)?)).await;
        assert!(matches!(result, Err(RepoError::Unsupported)), "{result:?}");
        let result = t.repo().commit_aged(change(&decision, now(0)?)).await;
        assert!(matches!(result, Err(RepoError::Unsupported)), "{result:?}");
    }
    assert_eq!((version(t, id).await?, t.events(id).await?), (0, 0));
    Ok(())
}

/// Sens de `ac_p2_t4_due_snoozed_pages_oldest_first`.
async fn due_snoozed_pages<T: Target>(t: &T) -> TestResult {
    let (open, agent) = open(t).await?;
    let snoozed = |until_s: i64| async move {
        let id = t.conversation(ConversationStatus::Open, now(-60)?).await?;
        let snooze = decided(t, id, Command::Snooze { cap: handler(agent)?, until: now(until_s)? }, now(0)?).await?;
        t.repo().commit(change(&snooze, now(0)?)).await?;
        TestResult::Ok(id)
    };
    let later = snoozed(200).await?;
    let first = snoozed(100).await?;
    snoozed(900).await?;
    let unsnoozed = snoozed(50).await?;
    let unsnooze = decided(t, unsnoozed, Command::Unsnooze { cap: handler(agent)? }, now(10)?).await?;
    t.repo().commit(change(&unsnooze, now(10)?)).await?;

    let repo = t.repo();
    let (first_due, later_due) = (Due { id: first, until: now(100)? }, Due { id: later, until: now(200)? });
    assert_eq!(repo.due_snoozed(now(300)?, None, 1).await?, [first_due], "borné, la plus ancienne échéance d'abord");
    assert_eq!(
        repo.due_snoozed(now(300)?, None, 10).await?,
        [first_due, later_due],
        "ni l'ouverte {open}, ni la future"
    );
    assert_eq!(repo.due_snoozed(now(100)?, None, 10).await?, [first_due], "l'échéance atteinte compte");
    assert_eq!(repo.due_snoozed(now(99)?, None, 10).await?, []);
    assert_eq!(repo.due_snoozed(now(300)?, Some(first_due), 10).await?, [later_due], "après le repère");
    assert_eq!(repo.due_snoozed(now(300)?, Some(later_due), 10).await?, []);
    assert_eq!(repo.due_snoozed(now(300)?, None, 0).await?, []);
    Ok(())
}

/// Sens de `ac_p2_t4_due_aged_pages_oldest_first`, avec des échéances égales départagées par l'identifiant.
async fn due_aged_pages<T: Target>(t: &T) -> TestResult {
    let (open, _) = open(t).await?;
    let pending = |s: i64| async move { t.conversation(ConversationStatus::Pending { since: now(s)? }, now(s)?).await };
    let later = pending(200).await?;
    let first = pending(100).await?;
    pending(900).await?;
    let resolved = t.conversation(ConversationStatus::Resolved { at: now(50)?, by: Actor::System }, now(50)?).await?;
    let (first_due, later_due) = (Due { id: first, until: now(100)? }, Due { id: later, until: now(200)? });
    let repo = t.repo();
    assert_eq!(
        repo.due_aged(Aging::Pending, now(300)?, None, 1).await?,
        [first_due],
        "borné, la plus ancienne d'abord"
    );
    assert_eq!(repo.due_aged(Aging::Pending, now(300)?, None, 10).await?, [first_due, later_due], "sans {open}");
    assert_eq!(repo.due_aged(Aging::Pending, now(100)?, None, 10).await?, [first_due], "le seuil atteint compte");
    assert_eq!(repo.due_aged(Aging::Pending, now(99)?, None, 10).await?, []);
    assert_eq!(repo.due_aged(Aging::Pending, now(300)?, Some(first_due), 10).await?, [later_due]);
    assert_eq!(repo.due_aged(Aging::Pending, now(300)?, Some(later_due), 10).await?, []);
    assert_eq!(repo.due_aged(Aging::Resolved, now(300)?, None, 10).await?, [Due { id: resolved, until: now(50)? }]);
    // Même début : l'identifiant départage, et le repère reprend au bon endroit.
    let mut twins = [pending(150).await?, pending(150).await?, pending(150).await?];
    twins.sort();
    let twin = |n: usize| -> TestResult<Due> { Ok(Due { id: *twins.get(n).ok_or("jumeau")?, until: now(150)? }) };
    assert_eq!(repo.due_aged(Aging::Pending, now(150)?, Some(first_due), 2).await?, [twin(0)?, twin(1)?]);
    assert_eq!(repo.due_aged(Aging::Pending, now(150)?, Some(twin(1)?), 5).await?, [twin(2)?]);
    Ok(())
}

/// Sens de `ac_p2_t4_commit_aged_refused_after_inbound` : un message du contact entré après le début du statut retire la
/// demande des échéances et empêche l'écriture ; une auto-réponse, ou un message entré au plus tard au début, non.
async fn commit_aged_refused_after_inbound<T: Target>(t: &T) -> TestResult {
    open(t).await?;
    let pending = || async { t.conversation(ConversationStatus::Pending { since: now(0)? }, now(0)?).await };
    let (quiet, wrote, auto, before) = (pending().await?, pending().await?, pending().await?, pending().await?);
    t.inbound(wrote, now(1)?, Inbound::Contact).await?;
    t.inbound(auto, now(1)?, Inbound::AutoReply).await?;
    t.inbound(before, now(0)?, Inbound::Contact).await?;
    t.inbound(before, now(-1)?, Inbound::Contact).await?;
    let mut due: Vec<_> =
        [quiet, auto, before].into_iter().map(|id| Ok(Due { id, until: now(0)? })).collect::<TestResult<_>>()?;
    due.sort_by_key(|d| d.id);
    assert_eq!(t.repo().due_aged(Aging::Pending, now(0)?, None, 10).await?, due);
    let at = now(168 * 3600)?;
    let decision = decided(t, wrote, Command::AutoResolve { delays: domain::sla::AutoDelays::default() }, at).await?;
    assert!(t.repo().commit_aged(change(&decision, at)).await?.is_none(), "le message du contact l'emporte");
    assert_eq!((version(t, wrote).await?, t.events(wrote).await?), (0, 0));
    for id in [quiet, auto, before] {
        let decision = decided(t, id, Command::AutoResolve { delays: domain::sla::AutoDelays::default() }, at).await?;
        let done = t.repo().commit_aged(change(&decision, at)).await?.ok_or("échéance écrite")?;
        assert_eq!(done.version.get(), 1);
        let resolved = ConversationStatus::Resolved { at, by: Actor::System };
        assert_eq!(t.repo().load(id).await?.map(|c| c.status()), Some(resolved));
    }
    // Une décision prise avant une autre écriture est refusée par `commit_aged` comme par `commit`, sans rien écrire.
    let (_, agent) = (0, AgentId::parse(AGENT)?);
    let late = pending().await?;
    let stale = decided(t, late, Command::AutoResolve { delays: domain::sla::AutoDelays::default() }, at).await?;
    let raise =
        decided(t, late, Command::SetPriority { cap: handler(agent)?, priority: Priority::High }, now(1)?).await?;
    t.repo().commit(change(&raise, now(1)?)).await?;
    let result = t.repo().commit_aged(change(&stale, at)).await;
    assert!(matches!(result, Err(RepoError::StaleVersion)), "{result:?}");
    assert_eq!((version(t, late).await?, t.events(late).await?), (1, 1));
    Ok(())
}

/// Chaque cas sur un vrai PostgreSQL, une base neuve par test.
mod pg {
    use super::*;

    async fn target() -> TestResult<(Pg, testkit::db::TestDb)> {
        let (pool, db) = testkit::db::fresh().await?;
        Ok((pg(pool).await?, db))
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_stale_version_rejected() -> TestResult {
        let (t, _db) = target().await?;
        stale_version_rejected(&t).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_every_change_roundtrips() -> TestResult {
        let (t, _db) = target().await?;
        every_change_roundtrips(&t).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_unknown_conversation() -> TestResult {
        let (t, _db) = target().await?;
        unknown_conversation(&t).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_tag_unavailable() -> TestResult {
        let (t, _db) = target().await?;
        tag_unavailable(&t).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_assignee_checked() -> TestResult {
        let (t, _db) = target().await?;
        assignee_checked(&t).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_assignee_released() -> TestResult {
        let (t, _db) = target().await?;
        assignee_released(&t).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_outbox_all_or_nothing() -> TestResult {
        let (t, _db) = target().await?;
        outbox_all_or_nothing(&t).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_refused_before_writing() -> TestResult {
        let (t, _db) = target().await?;
        refused_before_writing(&t).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_due_snoozed_pages() -> TestResult {
        let (t, _db) = target().await?;
        due_snoozed_pages(&t).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_due_aged_pages() -> TestResult {
        let (t, _db) = target().await?;
        due_aged_pages(&t).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_commit_aged_refused_after_inbound() -> TestResult {
        let (t, _db) = target().await?;
        commit_aged_refused_after_inbound(&t).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_tags_read_sorted() -> TestResult {
        let (t, _db) = target().await?;
        tags_read_sorted(&t).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_status_author_must_exist() -> TestResult {
        let (t, _db) = target().await?;
        status_author_must_exist(&t).await
    }
}

/// Les mêmes cas sur `MemoryRepo`.
mod memory {
    use super::*;

    #[tokio::test]
    async fn ac_p2_t1_contract_stale_version_rejected() -> TestResult {
        stale_version_rejected(&memory()).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_every_change_roundtrips() -> TestResult {
        every_change_roundtrips(&memory()).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_unknown_conversation() -> TestResult {
        unknown_conversation(&memory()).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_tag_unavailable() -> TestResult {
        tag_unavailable(&memory()).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_assignee_checked() -> TestResult {
        assignee_checked(&memory()).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_assignee_released() -> TestResult {
        assignee_released(&memory()).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_outbox_all_or_nothing() -> TestResult {
        outbox_all_or_nothing(&memory()).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_refused_before_writing() -> TestResult {
        refused_before_writing(&memory()).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_due_snoozed_pages() -> TestResult {
        due_snoozed_pages(&memory()).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_due_aged_pages() -> TestResult {
        due_aged_pages(&memory()).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_commit_aged_refused_after_inbound() -> TestResult {
        commit_aged_refused_after_inbound(&memory()).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_tags_read_sorted() -> TestResult {
        tags_read_sorted(&memory()).await
    }

    #[tokio::test]
    async fn ac_p2_t1_contract_status_author_must_exist() -> TestResult {
        status_author_must_exist(&memory()).await
    }

    /// Revue de la PR 298 (bornes) : la mémoire ne grandit pas sans fin ; au-delà de la borne, l'écriture est refusée
    /// comme une base pleine (`53100`, une panne : le lot s'arrête), sans rien écrire.
    #[tokio::test]
    async fn ac_p2_t1_memory_rows_bounded() -> TestResult {
        let repo = MemoryRepo::with_max_rows(5);
        // Chaque table compte : un tag du catalogue occupe une ligne comme le reste.
        repo.add_tag(TagId::parse("0190a8f0-0000-7000-8000-0000000000e1")?, TagState::Active)?;
        let agent = AgentId::parse(AGENT)?;
        repo.add_agent(agent, Role::Agent, AgentState::Active)?;
        let id = |n: u8| ConversationId::parse(&format!("0190a8f0-0000-7000-8000-0000000000{n:02x}"));
        repo.insert(id(1)?, ConversationStatus::Open, now(0)?)?;
        repo.insert(id(2)?, ConversationStatus::Open, now(0)?)?;
        let resolve = decide(
            &State::Opened(Box::new(repo.load(id(1)?).await?.ok_or("absente")?)),
            Command::Resolve { cap: handler(agent)? },
            now(1)?,
        )?;
        repo.commit(change(&resolve, now(1)?)).await?;
        let full = repo.insert(id(3)?, ConversationStatus::Open, now(0)?);
        assert!(matches!(&full, Err(e) if e.is_outage()), "{full:?}");
        let reopen = decide(
            &State::Opened(Box::new(repo.load(id(1)?).await?.ok_or("absente")?)),
            Command::Reopen { cap: handler(agent)? },
            now(2)?,
        )?;
        let result = repo.commit(change(&reopen, now(2)?)).await;
        assert_eq!(sqlstate(&result), Some("53100"));
        assert!(repo.add_inbound(id(2)?, now(3)?, Inbound::Contact).is_err());
        assert_eq!((repo.load(id(1)?).await?.map(|c| c.version().get()), repo.event_count(id(1)?)), (Some(1), 1));
        assert!(repo.load(id(3)?).await?.is_none());
        assert_eq!(sim::memory::MEMORY_MAX_ROWS, 200_000);
        Ok(())
    }

    /// Revue de la PR 298 (M4) : un message entrant vise une demande qui existe (clé étrangère, 23503), sans rien écrire.
    #[tokio::test]
    async fn ac_p2_t1_memory_inbound_needs_conversation() -> TestResult {
        let repo = MemoryRepo::new();
        let ghost = ConversationId::parse("0190a8f0-0000-7000-8000-0000000000ff")?;
        let result = repo.add_inbound(ghost, now(0)?, Inbound::Contact);
        assert_eq!(sqlstate(&result), Some("23503"), "{result:?}");
        Ok(())
    }

    /// Une ligne qui existe déjà ne compte pas deux fois contre la borne ; une nouvelle, si. INV-8 lu sur les comptes.
    #[tokio::test]
    async fn ac_p2_t1_memory_existing_rows_free() -> TestResult {
        let repo = MemoryRepo::with_max_rows(2);
        let (admin, other) = (AgentId::parse(AGENT)?, AgentId::parse(OTHER)?);
        let (tag, tag2) = (
            TagId::parse("0190a8f0-0000-7000-8000-0000000000e1")?,
            TagId::parse("0190a8f0-0000-7000-8000-0000000000e2")?,
        );
        assert!(!repo.has_active_admin(), "aucun compte");
        repo.add_agent(admin, Role::Admin, AgentState::Disabled)?;
        repo.add_tag(tag, TagState::Active)?;
        assert!(!repo.has_active_admin(), "administrateur désactivé");
        repo.add_agent(admin, Role::Admin, AgentState::Active)?;
        repo.add_tag(tag, TagState::Archived)?;
        assert!(repo.has_active_admin());
        assert!(matches!(repo.add_agent(other, Role::Agent, AgentState::Active), Err(e) if e.is_outage()));
        assert!(matches!(repo.add_tag(tag2, TagState::Active), Err(e) if e.is_outage()));
        Ok(())
    }

    /// Réception par empreinte : un email n'est stocké qu'une fois, ne vise qu'une demande qui existe, n'en écrase
    /// aucune ; il compte deux lignes contre la borne (l'empreinte et la demande ou le message).
    #[tokio::test]
    async fn ac_p2_t1_memory_ingest_once() -> TestResult {
        use sim::memory::{EmailKey, Ingested};
        let repo = MemoryRepo::new();
        let id = |n: u8| ConversationId::parse(&format!("0190a8f0-0000-7000-8000-0000000000{n:02x}"));
        assert_eq!(repo.ingest(EmailKey(1), None, id(1)?, None, now(0)?)?, Ingested::Opened(id(1)?));
        assert_eq!(repo.ingest(EmailKey(1), None, id(2)?, None, now(1)?)?, Ingested::Duplicate);
        assert_eq!(sqlstate(&repo.ingest(EmailKey(2), Some(id(9)?), id(2)?, None, now(1)?)), Some("23503"));
        assert_eq!(sqlstate(&repo.ingest(EmailKey(3), None, id(1)?, None, now(1)?)), Some("23505"));
        assert_eq!(repo.ingest(EmailKey(4), Some(id(1)?), id(3)?, None, now(2)?)?, Ingested::Added(id(1)?));
        assert_eq!(repo.emails().into_iter().collect::<Vec<_>>(), [(EmailKey(1), id(1)?), (EmailKey(4), id(1)?)]);
        let small = MemoryRepo::with_max_rows(5);
        small.ingest(EmailKey(1), None, id(1)?, None, now(0)?)?;
        let full = small.ingest(EmailKey(2), Some(id(1)?), id(2)?, None, now(1)?);
        assert!(matches!(&full, Err(e) if e.is_outage()), "{full:?}");
        Ok(())
    }

    /// Livraison de l'outbox comme `jobs::notices` : réservée quand elle est prête, rendue après un échec passager,
    /// close après `OUTBOX_MAX_ATTEMPTS` essais ; une réservation balayée n'est plus notée.
    #[tokio::test]
    async fn ac_p2_t1_memory_outbox_delivery() -> TestResult {
        use domain::ports::SendFailure;
        use sim::memory::{DeadReason, Delivery};
        let repo = MemoryRepo::new();
        let agent = AgentId::parse(AGENT)?;
        repo.add_agent(agent, Role::Agent, AgentState::Active)?;
        let id = ConversationId::parse("0190a8f0-0000-7000-8000-000000000001")?;
        repo.insert(id, ConversationStatus::Open, now(0)?)?;
        let state = State::Opened(Box::new(repo.load(id).await?.ok_or("absente")?));
        let resolve = decide(&state, Command::Resolve { cap: handler(agent)? }, now(0)?)?;
        let item = |key: &str| OutboxItem {
            kind: OutboxKind::NotifyAgent,
            idempotency_key: key.to_owned(),
            payload: json!({}),
            message_id: None,
            recipient: None,
        };
        repo.commit(Change { outbox: &[item("test:1"), item("test:2")], ..change(&resolve, now(0)?) }).await?;
        let delivery = |key: &str| repo.outbox().into_iter().find(|o| o.key == key).map(|o| o.delivery);
        let mut at = 0;
        for attempt in 1..=domain::limits::OUTBOX_MAX_ATTEMPTS {
            let claim = repo.claim(OutboxKind::NotifyAgent, now(at)?)?.ok_or("rien de prêt")?;
            assert_eq!((claim.key.as_str(), claim.attempts), ("test:1", attempt));
            assert!(repo.finish(&claim, Err(SendFailure::Transient { code: None }), now(at)?)?);
            if attempt < domain::limits::OUTBOX_MAX_ATTEMPTS {
                assert!(matches!(delivery("test:1"), Some(Delivery::Queued { attempts, .. }) if attempts == attempt));
            }
            let next = repo.claim(OutboxKind::NotifyAgent, now(at)?)?;
            if attempt == 1 {
                let late = next.ok_or("test:2 prête")?;
                assert_eq!(late.key, "test:2");
                assert_eq!(repo.sweep(now(at + 300)?)?.lost, 1, "bail expiré : résultat inconnu");
                assert!(!repo.finish(&late, Ok(()), now(at + 301)?)?, "jamais notée après le balayage");
            } else {
                assert_eq!(next, None, "pas avant le délai, et jamais une ligne balayée");
            }
            at += 3_600;
        }
        assert_eq!(delivery("test:1"), Some(Delivery::Dead(DeadReason::Exhausted)));
        assert_eq!(delivery("test:2"), Some(Delivery::Dead(DeadReason::Unknown)));
        Ok(())
    }
}
