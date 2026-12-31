//! Persistance transactionnelle des conversations (P0-T5c) : l'application décide (`decide`, pur) sur l'état lu, puis
//! `PgRepo::commit` verrouille la ligne, compare la version, écrit l'état, les événements, l'outbox, `NOTIFY` et l'audit,
//! en une seule transaction. Il agit en `app_rw`.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry};
use domain::authz::{CanAssign, CanNote, can_assign, can_note};
use domain::bulletin::BulletinState;
use domain::catalogue::CatalogueField;
use domain::conversation::Priority;
use domain::conversation::{Actor, ConversationStatus, DomainError};
use domain::decide::{Command, Decided, Event, State, decide};
use domain::role::Role;
use domain::{AgentId, BulletinId, CatalogueItemId, ConversationId, Locale, TagId, Timestamp};
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::{PgListener, PgPoolOptions};
use store::conversation::{Aging, Change, Due, OutboxItem, OutboxKind, PgRepo, RepoError, event_record};
use store::timeline::Change as Shown;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const NOW: i64 = 1_796_205_600_000_000; // 2026-12-02 10:00 UTC

/// Une conversation ouverte (version 0) et un agent, insérés par le superutilisateur.
async fn fixture(pool: &PgPool) -> TestResult<(ConversationId, AgentId)> {
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'a@example.org', 'Agent', 'agent')",
    )
    .bind(AGENT)
    .execute(pool)
    .await?;
    let id: String = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since)
         SELECT id, 'email', 'open', now() FROM c RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    Ok((ConversationId::parse(&id)?, AgentId::parse(AGENT)?))
}

/// Le dépôt tel que l'application le verra : chaque connexion agit en `app_rw`.
async fn app_repo(pool: &PgPool) -> TestResult<PgRepo> {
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
    Ok(PgRepo::new(app))
}

fn now(offset_s: i64) -> TestResult<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW + offset_s * 1_000_000)?)
}

/// L'état actuel, tel que l'application le lit avant de décider.
async fn state(repo: &PgRepo, id: ConversationId) -> TestResult<State> {
    Ok(State::Opened(Box::new(repo.load(id).await?.ok_or("conversation absente")?)))
}

/// `command` décidée sur l'état actuel.
async fn decided(repo: &PgRepo, id: ConversationId, command: Command, at: Timestamp) -> TestResult<Decided> {
    Ok(decide(&state(repo, id).await?, command, at)?)
}

/// Capacités d'un agent actif, comme après la vérification de sa session.
fn handler(agent: AgentId) -> TestResult<CanAssign> {
    Ok(can_assign(&testkit::active_principal(agent, Role::Agent)?)?)
}

fn noter(agent: AgentId) -> TestResult<CanNote> {
    Ok(can_note(&testkit::active_principal(agent, Role::Agent)?)?)
}

fn change(decided: &Decided, at: Timestamp) -> Change<'_> {
    Change { decided, now: at, outbox: &[], audit: None }
}

async fn count(pool: &PgPool, sql: &'static str) -> TestResult<i64> {
    Ok(sqlx::query_scalar(sql).fetch_one(pool).await?)
}

#[tokio::test]
async fn ac_p0_t5c_stale_version_rejected() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, agent) = fixture(&pool).await?;
    let repo = app_repo(&pool).await?;

    let since_sql = "SELECT (extract(epoch FROM status_since) * 1000000)::bigint FROM conversations";
    let since_before = count(&pool, since_sql).await?;
    let version0 = state(&repo, id).await?;
    let assign = decide(&version0, Command::Assign { cap: handler(agent)?, agent }, now(0)?)?;
    let done = repo.commit(change(&assign, now(0)?)).await?;
    assert_eq!((done.version.get(), done.events), (1, vec![Event::Assigned { agent, rule: None }]));
    assert_eq!(count(&pool, since_sql).await?, since_before, "une assignation ne change pas status_since");
    // Une seconde décision prise sur la version 0 est refusée, sans rien écrire.
    let note = decide(&version0, Command::AddNote { cap: noter(agent)? }, now(1)?)?;
    let stale = repo.commit(change(&note, now(1)?)).await;
    assert!(matches!(stale, Err(RepoError::StaleVersion)), "{stale:?}");
    // Un tag absent du catalogue est refusé plutôt que perdu (le catalogue est testé dans `tags.rs`).
    let tag =
        decided(&repo, id, Command::Tag { cap: handler(agent)?, tag: TagId::from_uuid(agent.as_uuid())? }, now(1)?)
            .await?;
    assert!(matches!(repo.commit(change(&tag, now(1)?)).await, Err(RepoError::TagUnavailable)));

    // Un autre écrivain tient la ligne (verrou de ligne), la modifie et valide : la commande attend son verrou, puis trouve
    // la version 2 au lieu de 1 et est refusée. Sans `FOR UPDATE`, elle aurait lu la version 1 et écrasé l'autre écriture.
    let mut other = pool.begin().await?;
    sqlx::query("SELECT 1 FROM conversations FOR UPDATE").execute(&mut *other).await?;
    let (waiting_repo, note, at) =
        (repo.clone(), decided(&repo, id, Command::AddNote { cap: noter(agent)? }, now(2)?).await?, now(2)?);
    let waiting = tokio::spawn(async move { waiting_repo.commit(change(&note, at)).await.map_err(|e| e.to_string()) });
    testkit::db::wait_for_locks(&pool, 1).await?;
    assert!(!waiting.is_finished(), "la commande doit attendre le verrou de ligne");
    sqlx::query("UPDATE conversations SET version = 2").execute(&mut *other).await?;
    sqlx::query("INSERT INTO conversation_events (conversation_id, type, payload, actor_kind) SELECT id, 'Assigned', '{}', 'system' FROM conversations")
        .execute(&mut *other)
        .await?;
    other.commit().await?;
    let refused = waiting.await?;
    assert_eq!(refused.err().as_deref(), Some("version périmée"));
    assert_eq!(count(&pool, "SELECT version FROM conversations").await?, 2);
    assert_eq!(count(&pool, "SELECT count(*) FROM conversation_events").await?, 2);
    Ok(())
}

#[tokio::test]
async fn ac_p0_t5c_atomic_state_event_outbox() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, agent) = fixture(&pool).await?;
    let repo = app_repo(&pool).await?;
    let mut listener = PgListener::connect_with(&pool).await?;
    listener.listen("conv_changed").await?;

    // Panne injectée au milieu : l'outbox refuse l'insertion, après l'état et les événements.
    sqlx::query(
        "CREATE FUNCTION panne() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN IF NEW.idempotency_key = 'test:0b' THEN RAISE EXCEPTION 'panne injectée'; END IF; RETURN NEW; END $$",
    )
    .execute(&pool)
    .await?;
    sqlx::query("CREATE TRIGGER panne BEFORE INSERT ON outbox FOR EACH ROW EXECUTE FUNCTION panne()")
        .execute(&pool)
        .await?;

    let entry = AuditEntry {
        actor: AuditActor::Agent(agent),
        action: AuditCode::from_static("conversation.resolved")?,
        target: None,
        ip_hash: None,
        details: AuditDetails::new(),
    };
    let item = |key: &str| OutboxItem {
        kind: OutboxKind::NotifyAgent,
        idempotency_key: key.to_string(),
        payload: json!({ "conversation_id": id.to_string() }),
        message_id: None,
        recipient: None,
    };
    // La panne frappe le second effet : le premier, déjà écrit, doit disparaître avec la transaction.
    let failing = [item("test:0a"), item("test:0b")];
    let decision = decided(&repo, id, Command::Resolve { cap: handler(agent)? }, now(0)?).await?;
    assert_eq!(decision.actor(), Actor::Agent(agent), "l'auteur vient de la capacité");
    let mut resolve = change(&decision, now(0)?);
    // L'audit est au nom de l'auteur de la décision, et de personne d'autre : sinon rien n'est écrit.
    let other = AgentId::parse("0190a8f0-0000-7000-8000-00000000000b")?;
    for actor in [AuditActor::Agent(other), AuditActor::System] {
        let forged = AuditEntry { actor, ..entry.clone() };
        let attempt = Change { audit: Some(&forged), ..resolve.clone() };
        assert!(matches!(repo.commit(attempt).await, Err(RepoError::ActorMismatch)), "{actor:?}");
    }
    resolve.audit = Some(&entry);
    resolve.outbox = &failing;
    assert!(matches!(repo.commit(resolve.clone()).await, Err(RepoError::Database { .. })));

    // Rien n'a été écrit : ni l'état, ni les événements, ni l'outbox, ni l'audit, ni la notification.
    let status: String = sqlx::query_scalar("SELECT status::text FROM conversations").fetch_one(&pool).await?;
    assert_eq!(status, "open");
    assert_eq!(count(&pool, "SELECT version FROM conversations").await?, 0);
    assert_eq!(count(&pool, "SELECT count(*) FROM conversation_events").await?, 0);
    assert_eq!(count(&pool, "SELECT count(*) FROM outbox").await?, 0);
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log").await?, 0);
    let silent = tokio::time::timeout(std::time::Duration::from_millis(300), listener.recv()).await;
    assert!(silent.is_err(), "aucun NOTIFY : {silent:?}");

    // Sans panne : tout est écrit ensemble, et la notification part au COMMIT.
    let working = [item("test:0c")];
    resolve.outbox = &working;
    let done = repo.commit(resolve).await?;
    let resolved = ConversationStatus::Resolved { at: now(0)?, by: Actor::Agent(agent) };
    assert_eq!(done.events, vec![Event::StatusChanged { to: resolved }]);
    assert_eq!(repo.load(id).await?.map(|c| (c.status(), c.version().get())), Some((resolved, 1)));
    let author: (String, Option<String>) =
        sqlx::query_as("SELECT actor_kind, actor_id::text FROM conversation_events").fetch_one(&pool).await?;
    assert_eq!(author, ("agent".to_owned(), Some(AGENT.to_owned())), "événement au nom de l'agent de la capacité");
    let audit_author: (String, Option<String>) =
        sqlx::query_as("SELECT actor_kind, actor_id::text FROM audit.audit_log").fetch_one(&pool).await?;
    assert_eq!(audit_author, author, "audit au nom du même agent");
    assert_eq!(count(&pool, "SELECT count(*) FROM outbox WHERE kind = 'notify_agent'").await?, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log").await?, 1);
    let notification = tokio::time::timeout(std::time::Duration::from_secs(5), listener.recv()).await??;
    assert_eq!(notification.payload(), id.to_string());

    // Une règle du domaine refusée ne donne aucune décision : il n'y a rien à écrire.
    let second = fixture_second(&pool).await?;
    let refused = decide(&state(&repo, second).await?, Command::Reopen { cap: handler(agent)? }, now(1)?);
    assert_eq!(refused.err(), Some(DomainError::InvalidTransition));
    Ok(())
}

/// Une seconde conversation ouverte, pour le même agent.
async fn fixture_second(pool: &PgPool) -> TestResult<ConversationId> {
    let id: String = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since)
         SELECT id, 'email', 'open', now() FROM c RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    Ok(ConversationId::parse(&id)?)
}

#[tokio::test]
async fn ac_p0_t5c_every_status_roundtrips() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    // Chaque statut écrit puis relu redonne exactement l'état du domaine (colonnes status_*, snoozed_until).
    let (id, agent) = fixture(&pool).await?;
    let repo = app_repo(&pool).await?;
    let steps = [
        Command::Snooze { cap: handler(agent)?, until: now(3600)? },
        Command::Unsnooze { cap: handler(agent)? },
        Command::Resolve { cap: handler(agent)? },
        Command::Reopen { cap: handler(agent)? },
        Command::MarkSpam { cap: handler(agent)? },
    ];
    let mut expected = repo.load(id).await?.map(|c| State::Opened(Box::new(c))).ok_or("conversation absente")?;
    for (n, command) in steps.into_iter().enumerate() {
        let at = now(i64::try_from(n)?)?;
        let label = format!("{command:?}");
        let done = repo.commit(change(&decided(&repo, id, command, at).await?, at)).await?;
        expected = domain::decide::apply(&expected, &done.events)?;
        let loaded = repo.load(id).await?.map(|c| State::Opened(Box::new(c)));
        let since: i64 =
            sqlx::query_scalar("SELECT (extract(epoch FROM status_since) * 1000000)::bigint FROM conversations")
                .fetch_one(&pool)
                .await?;
        assert_eq!(since, at.as_unix_micros(), "status_since = date du changement de statut");
        assert_eq!(loaded.as_ref(), Some(&expected), "après {label}");
    }
    assert!(repo.load(ConversationId::parse("0190a8f0-0000-7000-8000-0000000000ff")?).await?.is_none());
    Ok(())
}

#[test]
fn ac_p0_t5c_events_have_no_personal_data() -> TestResult {
    // INV-11 : chaque type d'événement, sérialisé, ne contient que des identifiants, des codes et des nombres.
    let agent = AgentId::parse(AGENT)?;
    let at = now(0)?;
    let statuses = [
        ConversationStatus::Open,
        ConversationStatus::Pending { since: at },
        ConversationStatus::Snoozed { until: at },
        ConversationStatus::Resolved { at, by: Actor::Agent(agent) },
        ConversationStatus::Closed { at },
        ConversationStatus::Spam { at, by: Actor::System },
    ];
    let mut events = vec![
        Event::ConversationOpened { id: ConversationId::parse(AGENT)? },
        Event::InternalNoteAdded { author: agent },
        Event::Assigned { agent, rule: None },
        Event::GivenBack { agent },
        Event::Unassigned { agent },
        Event::Tagged { tag: TagId::from_uuid(agent.as_uuid())? },
        Event::Untagged { tag: TagId::from_uuid(agent.as_uuid())? },
    ];
    events.extend(statuses.map(|to| Event::StatusChanged { to }));
    let code = |s: &str| !s.is_empty() && s.len() <= 32 && s.chars().all(|c| c.is_ascii_lowercase() || c == '_');
    let uuid = |s: &str| s.len() == 36 && s.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    for event in &events {
        let (kind, payload) = event_record(event);
        assert!(kind.chars().all(|c| c.is_ascii_alphabetic()) && kind.len() <= 64, "{kind}");
        let Value::Object(fields) = &payload else { panic!("{kind} : objet attendu") };
        for (key, value) in fields {
            assert!(code(key), "{kind}.{key}");
            match value {
                Value::String(s) => assert!(code(s) || uuid(s), "{kind}.{key} = {s}"),
                Value::Number(_) | Value::Bool(_) | Value::Null => {}
                other => panic!("{kind}.{key} : valeur composée {other}"),
            }
        }
        assert!(payload.to_string().len() <= domain::limits::EVENT_PAYLOAD_MAX_BYTES);
    }
    Ok(())
}

/// F-INBOX-2 : la file trie par priorité puis `updated_at`, la plus ancienne d'abord. Ranger une demande (assigner,
/// désassigner, priorité, langue, étiquettes, note) n'est pas une activité pour le contact : elle garde sa place.
#[tokio::test]
async fn ac_p1_t14_filing_keeps_queue_place() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, agent) = fixture(&pool).await?;
    let repo = app_repo(&pool).await?;
    let tag: String = sqlx::query_scalar(
        r#"INSERT INTO tags (slug, label, color) VALUES ('panne', '{"fr":"Panne","ar":"عطل","en":"Outage"}', '#aa0000')
           RETURNING id::text"#,
    )
    .fetch_one(&pool)
    .await?;
    let tag = TagId::parse(&tag)?;
    sqlx::query("UPDATE conversations SET updated_at = 'epoch'").execute(&pool).await?;
    let place = "SELECT (extract(epoch FROM updated_at) * 1000000)::bigint FROM conversations";
    let filing = [
        ("assigner", Command::Assign { cap: handler(agent)?, agent }),
        ("désassigner", Command::Unassign { cap: handler(agent)? }),
        ("étiqueter", Command::Tag { cap: handler(agent)?, tag }),
        ("retirer l'étiquette", Command::Untag { cap: handler(agent)?, tag }),
        ("priorité", Command::SetPriority { cap: handler(agent)?, priority: Priority::High }),
        ("langue", Command::SetLanguage { cap: handler(agent)?, language: Locale::parse("ar")? }),
        ("note", Command::AddNote { cap: noter(agent)? }),
    ];
    for (label, command) in filing {
        let decision = decided(&repo, id, command, now(1)?).await?;
        repo.commit(change(&decision, now(1)?)).await?;
        assert_eq!(count(&pool, place).await?, 0, "après « {label} », la demande garde sa place");
    }
    // Un changement de statut reste une activité.
    let resolve = decided(&repo, id, Command::Resolve { cap: handler(agent)? }, now(2)?).await?;
    repo.commit(change(&resolve, now(2)?)).await?;
    assert!(count(&pool, place).await? > 0, "résoudre est une activité");
    Ok(())
}

/// F-BULLETIN-3 : le lien avec un bulletin est écrit, relu et montré dans l'historique ; il ne change pas la place de la
/// demande. Un bulletin inconnu est refusé par la base.
#[tokio::test]
async fn ac_p4_t4_link_is_stored_and_read_back() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, agent) = fixture(&pool).await?;
    let repo = app_repo(&pool).await?;
    let bulletin: String = sqlx::query_scalar(
        "WITH b AS (INSERT INTO bulletins (severity, created_by, created_at) VALUES (1, $1::uuid, now()) RETURNING id)
         INSERT INTO bulletin_texts SELECT id, 'fr', 'Panne', 'Message', NULL FROM b RETURNING bulletin_id::text",
    )
    .bind(agent.to_string())
    .fetch_one(&pool)
    .await?;
    let bulletin = BulletinId::parse(&bulletin)?;
    let mut conn = pool.acquire().await?;
    let found = store::bulletins::get(&mut conn, bulletin).await?.map(|b| (b.id, b.state));
    assert_eq!(found, Some((bulletin, BulletinState::Draft)));
    let unknown = BulletinId::parse(&agent.to_string())?;
    assert!(store::bulletins::get(&mut conn, unknown).await?.is_none());

    sqlx::query("UPDATE conversations SET updated_at = 'epoch'").execute(&pool).await?;
    let number: i64 = sqlx::query_scalar("SELECT number FROM conversations").fetch_one(&pool).await?;
    let number = domain::ConversationNumber::new(u64::try_from(number)?)?;
    for (to, shown) in [(Some(bulletin), Shown::Bulletin(true)), (None, Shown::Bulletin(false))] {
        let link = decided(&repo, id, Command::LinkBulletin { cap: handler(agent)?, bulletin: to }, now(1)?).await?;
        repo.commit(change(&link, now(1)?)).await?;
        assert_eq!(repo.load(id).await?.ok_or("demande absente")?.bulletin(), to);
        assert_eq!(count(&pool, "SELECT extract(epoch FROM updated_at)::bigint FROM conversations").await?, 0);
        let page = store::inbox::conversation(&mut conn, number, None).await?.ok_or("demande absente")?;
        assert!(page.events.iter().any(|e| e.change == shown), "{shown:?}");
    }
    let link = Command::LinkBulletin { cap: handler(agent)?, bulletin: Some(unknown) };
    let link = decided(&repo, id, link, now(2)?).await?;
    let refused = repo.commit(change(&link, now(2)?)).await;
    assert!(
        matches!(&refused, Err(RepoError::Database { sqlstate }) if sqlstate.as_deref() == Some("23503")),
        "{refused:?}"
    );
    Ok(())
}

/// Audit du 7 déc. (S6) : l'assigné est vérifié dans la transaction qui écrit, pas avant sur une autre connexion.
/// Un agent désactivé, un `viewer` ou un inconnu n'est jamais assigné, et rien n'est écrit ; un agent actif l'est.
#[tokio::test]
async fn ac_p1_t11_assignee_checked_in_write_transaction() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, agent) = fixture(&pool).await?;
    let repo = app_repo(&pool).await?;
    let insert = "INSERT INTO agents (id, email, display_name, role, disabled_at) VALUES ($1::uuid, $2, 'X', $3::agent_role, CASE WHEN $4 THEN now() END)";
    let disabled = "0190a8f0-0000-7000-8000-0000000000d1";
    let viewer = "0190a8f0-0000-7000-8000-0000000000d2";
    let unknown = "0190a8f0-0000-7000-8000-0000000000d3";
    sqlx::query(insert).bind(disabled).bind("d@example.org").bind("agent").bind(true).execute(&pool).await?;
    sqlx::query(insert).bind(viewer).bind("v@example.org").bind("viewer").bind(false).execute(&pool).await?;
    for target in [disabled, viewer, unknown] {
        let command = Command::Assign { cap: handler(agent)?, agent: AgentId::parse(target)? };
        let refused = decided(&repo, id, command, now(1)?).await?;
        let result = repo.commit(change(&refused, now(1)?)).await;
        assert!(matches!(result, Err(RepoError::AssigneeUnavailable)), "{target} : {result:?}");
    }
    assert_eq!(
        count(&pool, "SELECT count(*) FROM conversations WHERE assignee_id IS NOT NULL OR version <> 0").await?,
        0
    );
    assert_eq!(count(&pool, "SELECT count(*) FROM conversation_events").await?, 0);
    let accepted = decided(&repo, id, Command::Assign { cap: handler(agent)?, agent }, now(2)?).await?;
    repo.commit(change(&accepted, now(2)?)).await?;
    assert_eq!(
        count(&pool, "SELECT count(*) FROM conversations WHERE assignee_id IS NOT NULL AND version = 1").await?,
        1
    );
    Ok(())
}

/// Audit du 9 déc. 2026 (M1) : une base qui redémarre ou sature est une panne (le lot s'arrête) ; un verrou tenu ou
/// une requête annulée est une gêne propre à un élément (il attend, les autres passent). Ni l'une ni l'autre ne consomme
/// d'essai. Une erreur de données (contrainte violée) n'est ni l'une ni l'autre.
#[test]
fn ac_p1_t5_database_outage_is_transient() {
    let error = |code: Option<&str>| RepoError::Database { sqlstate: code.map(str::to_owned) };
    for code in [None, Some("57P01"), Some("57P03"), Some("53300"), Some("08006")] {
        assert!(error(code).is_outage() && !error(code).is_contention() && error(code).is_transient(), "{code:?}");
    }
    for code in [Some("57014"), Some("55P03"), Some("40001"), Some("40P01"), Some("25P03")] {
        assert!(error(code).is_contention() && !error(code).is_outage() && error(code).is_transient(), "{code:?}");
    }
    for code in [Some("23505"), Some("23514"), Some("42501"), Some("22001")] {
        assert!(!error(code).is_transient(), "{code:?}");
    }
    assert!(!RepoError::Corrupt.is_transient());
}

/// Une conversation de plus, reportée par l'agent jusqu'à `until_s` secondes après `NOW`.
async fn snoozed(pool: &PgPool, repo: &PgRepo, agent: AgentId, until_s: i64) -> TestResult<ConversationId> {
    let id = fixture_second(pool).await?;
    let snooze = decided(repo, id, Command::Snooze { cap: handler(agent)?, until: now(until_s)? }, now(0)?).await?;
    repo.commit(change(&snooze, now(0)?)).await?;
    Ok(id)
}

/// Une demande dans le statut `status` (`pending` ou `resolved`, par le système) depuis `since_s` secondes après `NOW`,
/// insérée par le superutilisateur.
async fn aged(pool: &PgPool, status: &str, since_s: i64) -> TestResult<ConversationId> {
    let id: String = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since, status_by_kind)
         SELECT id, 'email', $1::conv_status, 'epoch'::timestamptz + $2 * interval '1 microsecond',
                CASE WHEN $1 = 'resolved' THEN 'system' END
         FROM c RETURNING id::text",
    )
    .bind(status)
    .bind(now(since_s)?.as_unix_micros())
    .fetch_one(pool)
    .await?;
    Ok(ConversationId::parse(&id)?)
}

/// P2-T4 : seules les demandes du statut demandé, entrées dans ce statut au plus tard au seuil, sont rendues, la plus
/// ancienne d'abord, par pages bornées qui repartent après un repère.
#[tokio::test]
async fn ac_p2_t4_due_aged_pages_oldest_first() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (open, _) = fixture(&pool).await?;
    let repo = app_repo(&pool).await?;
    let later = aged(&pool, "pending", 200).await?;
    let first = aged(&pool, "pending", 100).await?;
    aged(&pool, "pending", 900).await?;
    let resolved = aged(&pool, "resolved", 50).await?;

    let (first_due, later_due) = (Due { id: first, until: now(100)? }, Due { id: later, until: now(200)? });
    let pending = |cutoff, after, limit| repo.due_aged(Aging::Pending, cutoff, after, limit);
    assert_eq!(pending(now(300)?, None, 1).await?, [first_due], "borné, la plus ancienne d'abord");
    assert_eq!(pending(now(300)?, None, 10).await?, [first_due, later_due], "ni l'ouverte {open}, ni la résolue");
    assert_eq!(pending(now(100)?, None, 10).await?, [first_due], "le seuil atteint compte");
    assert_eq!(pending(now(99)?, None, 10).await?, []);
    assert_eq!(pending(now(300)?, Some(first_due), 10).await?, [later_due], "la page suivante repart après le repère");
    assert_eq!(pending(now(300)?, Some(later_due), 10).await?, []);
    let resolved_due = [Due { id: resolved, until: now(50)? }];
    assert_eq!(repo.due_aged(Aging::Resolved, now(300)?, None, 10).await?, resolved_due, "seulement les résolues");
    Ok(())
}

/// P2-T8a : la page des réglages annonce le nombre exact de demandes que la tâche prendrait, toutes pages comprises ;
/// une demande où le contact a écrit depuis n'en est pas, une réponse automatique n'y change rien.
#[tokio::test]
async fn ac_p2_t8a_count_matches_what_is_due() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    aged(&pool, "pending", 10).await?;
    let mut ids = Vec::new();
    for since in [10, 20, 30, 900] {
        ids.push(aged(&pool, "resolved", since).await?);
    }
    for (id, category) in ids.iter().zip(["human", "auto_reply_header", "ack_bounce"]) {
        sqlx::query(
            "WITH m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
                        SELECT id, 'inbound', contact_id, 'x', status_since + interval '1 second' FROM conversations
                        WHERE id = $1::uuid RETURNING id)
             INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category)
             SELECT id, sha256(convert_to($2, 'UTF8')), sha256(convert_to($2, 'UTF8')), 'x@example.org', '{}', $2 FROM m",
        )
        .bind(id.to_string())
        .bind(category)
        .execute(&pool)
        .await?;
    }
    let due = repo.due_aged(Aging::Resolved, now(300)?, None, 10).await?;
    assert_eq!(due.iter().map(|due| due.id).collect::<Vec<_>>(), ids.get(1..3).ok_or("trop court")?);
    assert_eq!(repo.count_aged(Aging::Resolved, now(300)?).await?, 2);
    assert_eq!(repo.count_aged(Aging::Pending, now(300)?).await?, 1);
    Ok(())
}

/// Revue de la PR 275 : la décision d'échéance a été prise, puis un message du contact entre sans rouvrir (rangé en
/// indésirable) avant l'écriture : `commit_aged` n'écrit rien. Sans message, elle écrit.
#[tokio::test]
async fn ac_p2_t4_commit_aged_refused_after_inbound() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    let repo = app_repo(&pool).await?;
    let quiet = aged(&pool, "pending", 0).await?;
    let wrote = aged(&pool, "pending", 0).await?;
    let due = now(168 * 3600)?;
    let decided_quiet =
        decided(&repo, quiet, Command::AutoResolve { delays: domain::sla::AutoDelays::default() }, due).await?;
    let decided_wrote =
        decided(&repo, wrote, Command::AutoResolve { delays: domain::sla::AutoDelays::default() }, due).await?;
    sqlx::query(
        "WITH m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
                    SELECT id, 'inbound', contact_id, 'x', status_since + interval '1 second'
                    FROM conversations WHERE id = $1::uuid RETURNING id)
         INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category, from_junk)
         SELECT id, sha256(convert_to(id::text, 'UTF8')), sha256(convert_to(id::text || 'brut', 'UTF8')),
                'contact@example.org', '{}', 'spam', true
         FROM m",
    )
    .bind(wrote.to_string())
    .execute(&pool)
    .await?;
    let listed = repo.due_aged(Aging::Pending, now(0)?, None, 10).await?;
    assert_eq!(listed, [Due { id: quiet, until: now(0)? }], "présélection : sans la demande où le contact a écrit");
    assert!(repo.commit_aged(change(&decided_wrote, due)).await?.is_none(), "le message du contact l'emporte");
    assert!(repo.commit_aged(change(&decided_quiet, due)).await?.is_some());
    let status = |id: ConversationId| {
        sqlx::query_scalar::<_, String>("SELECT status::text FROM conversations WHERE id = $1::uuid")
            .bind(id.to_string())
            .fetch_one(&pool)
    };
    assert_eq!((status(wrote).await?, status(quiet).await?), ("pending".into(), "resolved".into()));
    Ok(())
}

/// P2-T4a : seules les demandes reportées dont l'échéance est passée sont rendues, la plus ancienne d'abord, par pages
/// bornées qui repartent après un repère. Une demande réveillée à la main entre-temps n'y figure plus.
#[tokio::test]
async fn ac_p2_t4_due_snoozed_pages_oldest_first() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (open, agent) = fixture(&pool).await?;
    let repo = app_repo(&pool).await?;
    let later = snoozed(&pool, &repo, agent, 200).await?;
    let first = snoozed(&pool, &repo, agent, 100).await?;
    snoozed(&pool, &repo, agent, 900).await?;
    let unsnoozed = snoozed(&pool, &repo, agent, 50).await?;
    let unsnooze = decided(&repo, unsnoozed, Command::Unsnooze { cap: handler(agent)? }, now(10)?).await?;
    repo.commit(change(&unsnooze, now(10)?)).await?;

    let (first_due, later_due) = (Due { id: first, until: now(100)? }, Due { id: later, until: now(200)? });
    assert_eq!(repo.due_snoozed(now(300)?, None, 1).await?, [first_due], "borné, la plus ancienne échéance d'abord");
    assert_eq!(
        repo.due_snoozed(now(300)?, None, 10).await?,
        [first_due, later_due],
        "ni l'ouverte {open}, ni la future"
    );
    assert_eq!(repo.due_snoozed(now(100)?, None, 10).await?, [first_due], "l'échéance atteinte compte");
    assert_eq!(repo.due_snoozed(now(99)?, None, 10).await?, []);
    assert_eq!(
        repo.due_snoozed(now(300)?, Some(first_due), 10).await?,
        [later_due],
        "la page suivante repart après le repère"
    );
    assert_eq!(repo.due_snoozed(now(300)?, Some(later_due), 10).await?, []);
    Ok(())
}

/// Audit du 22 déc. 2026 (D-4, S1) : les demandes encore à traiter au nom d'un compte désactivé ou passé observateur,
/// et elles seules, sont candidates à la libération, par pages dans l'ordre des identifiants.
#[tokio::test]
async fn ac_p1_t11_orphaned_requests_listed() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    sqlx::raw_sql(
        "INSERT INTO agents (email, display_name, role, disabled_at) VALUES
           ('gone@example.org', 'Parti', 'agent', now()), ('viewer@example.org', 'Observateur', 'viewer', NULL),
           ('agent@example.org', 'Agent', 'agent', NULL), ('admin@example.org', 'Admin', 'admin', NULL),
           ('owner@example.org', 'Owner', 'owner', NULL);
         INSERT INTO contacts DEFAULT VALUES;
         INSERT INTO conversations (contact_id, channel, subject, assignee_id, status, status_since, snoozed_until,
                                    status_by_kind)
         SELECT c.id, 'email', a.email || ' ' || s.name, a.id, s.name::conv_status, now(),
                CASE WHEN s.name = 'snoozed' THEN now() END, CASE WHEN s.name IN ('resolved', 'spam') THEN 'system' END
         FROM contacts c, agents a, unnest(ARRAY['open', 'pending', 'snoozed', 'resolved', 'closed', 'spam']) AS s (name);
         INSERT INTO conversations (contact_id, channel, status, status_since) SELECT id, 'email', 'open', now() FROM contacts;",
    )
    .execute(&pool)
    .await?;
    let want: Vec<String> = sqlx::query_scalar(
        "SELECT id::text FROM conversations WHERE subject IN ('gone@example.org open', 'gone@example.org pending',
           'gone@example.org snoozed', 'viewer@example.org open', 'viewer@example.org pending', 'viewer@example.org snoozed')
         ORDER BY id",
    )
    .fetch_all(&pool)
    .await?;
    let first = repo.orphaned(None, 4).await?;
    let rest = repo.orphaned(first.last().copied(), 4).await?;
    let got: Vec<String> = first.iter().chain(&rest).map(ToString::to_string).collect();
    assert_eq!((first.len(), got), (4, want));
    Ok(())
}

/// Audit du 22 déc. 2026 (D-4, S1), contrôle dans l'écriture : le système ne retire pas une demande à un agent qui peut
/// encore la traiter ; un agent, lui, la rend quand il veut ; le système la retire une fois le compte désactivé.
#[tokio::test]
async fn ac_p1_t11_release_checked_in_write_transaction() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, agent) = fixture(&pool).await?;
    let repo = app_repo(&pool).await?;
    let assign = decided(&repo, id, Command::Assign { cap: handler(agent)?, agent }, now(1)?).await?;
    repo.commit(change(&assign, now(1)?)).await?;
    let early = decided(&repo, id, Command::ReleaseAssignee, now(2)?).await?;
    let result = repo.commit(change(&early, now(2)?)).await;
    assert!(matches!(result, Err(RepoError::StaleVersion)), "{result:?}");
    let given_back = decided(&repo, id, Command::Unassign { cap: handler(agent)? }, now(3)?).await?;
    repo.commit(change(&given_back, now(3)?)).await?;
    let again = decided(&repo, id, Command::Assign { cap: handler(agent)?, agent }, now(4)?).await?;
    repo.commit(change(&again, now(4)?)).await?;
    sqlx::query("UPDATE agents SET disabled_at = now()").execute(&pool).await?;
    let release = decided(&repo, id, Command::ReleaseAssignee, now(5)?).await?;
    repo.commit(change(&release, now(5)?)).await?;
    assert_eq!(repo.load(id).await?.and_then(|c| c.assignee()), None);
    Ok(())
}

/// P2-T29b : le produit et le thème s'écrivent par leur code, chacun dans son champ, et se relisent ; le fil les nomme ;
/// la demande garde sa place dans la file. Une entrée retirée, d'une autre sorte ou inconnue est refusée sans rien écrire.
#[tokio::test]
async fn ac_p2_t29_choice_is_stored_by_its_code_and_read_back() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, agent) = fixture(&pool).await?;
    let repo = app_repo(&pool).await?;
    let items: Vec<String> = sqlx::query_scalar(
        "INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position, retired)
         VALUES ('product', 'tv', 'Télé', 'تلفاز', 'TV', 1, false), ('theme', 'tv', 'Écran', 'شاشة', 'Screen', 1, false),
                ('product', 'old', 'Ancien', 'قديم', 'Old', 2, true), ('platform', 'ios', 'iOS', 'iOS', 'iOS', 1, false)
         RETURNING id::text",
    )
    .fetch_all(&pool)
    .await?;
    let items = items.iter().map(|i| CatalogueItemId::parse(i)).collect::<Result<Vec<_>, _>>()?;
    let [tv, screen, old, ios] = items[..] else { return Err("quatre entrées attendues".into()) };
    sqlx::query("UPDATE conversations SET updated_at = 'epoch'").execute(&pool).await?;
    let number: i64 = sqlx::query_scalar("SELECT number FROM conversations").fetch_one(&pool).await?;
    let number = domain::ConversationNumber::new(u64::try_from(number)?)?;
    let choose = |field, item| -> TestResult<Command> { Ok(Command::Classify { cap: handler(agent)?, field, item }) };
    let name = |fr: &str, ar: &str, en: &str| Some((fr.to_owned(), ar.to_owned(), en.to_owned()));
    let (product, theme) = (CatalogueField::Product, CatalogueField::Theme);
    let mut conn = pool.acquire().await?;
    for (field, item, codes, shown) in [
        (product, Some(tv), (Some("tv"), None), name("Télé", "تلفاز", "TV")),
        (theme, Some(screen), (Some("tv"), Some("tv")), name("Écran", "شاشة", "Screen")),
        (product, None, (None, Some("tv")), None),
    ] {
        let change_to = decided(&repo, id, choose(field, item)?, now(1)?).await?;
        repo.commit(change(&change_to, now(1)?)).await?;
        let stored: (Option<String>, Option<String>, i64) =
            sqlx::query_as("SELECT product, topic, extract(epoch FROM updated_at)::bigint FROM conversations")
                .fetch_one(&pool)
                .await?;
        assert_eq!((stored.0.as_deref(), stored.1.as_deref(), stored.2), (codes.0, codes.1, 0));
        let read = repo.load(id).await?.ok_or("demande absente")?;
        assert_eq!((read.product(), read.theme()), (codes.0.map(|_| tv), codes.1.map(|_| screen)));
        let page = store::inbox::conversation(&mut conn, number, None).await?.ok_or("demande absente")?;
        assert_eq!(page.events.last().map(|e| e.change.clone()), Some(Shown::Classified(field, shown)));
        assert_eq!(page.head.product.map(|p| p.0).as_deref(), codes.0);
        assert_eq!(page.head.theme.map(|t| t.0).as_deref(), codes.1);
    }
    // Un autre geste ne touche ni l'un ni l'autre, même quand le code n'est plus au catalogue.
    sqlx::query("UPDATE conversations SET product = 'perdu'").execute(&pool).await?;
    let urgent = Command::SetPriority { cap: handler(agent)?, priority: Priority::Urgent };
    repo.commit(change(&decided(&repo, id, urgent, now(2)?).await?, now(2)?)).await?;
    let unknown = CatalogueItemId::parse(&agent.to_string())?;
    for (field, item) in [(product, old), (product, screen), (theme, tv), (theme, ios), (product, unknown)] {
        let refused = decided(&repo, id, choose(field, Some(item))?, now(3)?).await?;
        let refused = repo.commit(change(&refused, now(3)?)).await;
        assert!(matches!(refused, Err(RepoError::CatalogueItemUnavailable)), "{refused:?}");
    }
    let kept: (Option<String>, Option<String>, i64) =
        sqlx::query_as("SELECT product, topic, version FROM conversations").fetch_one(&pool).await?;
    assert_eq!(kept, (Some("perdu".to_owned()), Some("tv".to_owned()), 4));
    // Un événement qui nomme une entrée disparue ne dit pas « retiré ».
    sqlx::query(
        "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind)
         VALUES ($1::uuid, 'ThemeChanged', jsonb_build_object('item_id', $2::text), 'system')",
    )
    .bind(id.to_string())
    .bind(agent.to_string())
    .execute(&pool)
    .await?;
    let page = store::inbox::conversation(&mut conn, number, None).await?.ok_or("demande absente")?;
    let choices = page.events.iter().filter(|e| matches!(e.change, Shown::Classified(..))).count();
    assert_eq!(choices, 3);
    Ok(())
}
