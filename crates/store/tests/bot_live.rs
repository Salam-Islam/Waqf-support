//! P5-T3b3a : arrêter et relancer le bot (BOT §6.6, §7, V4). Tout agent arrête, avec un motif en liste fermée ;
//! l'administrateur seul relance, s'il y a au moins deux administrateurs actifs ; la version désignée ne change pas ;
//! pointeur, alerte et audit écrits ensemble ou pas du tout.

use domain::authz::{can_admin, can_note};
use domain::bot::StopReason;
use domain::response::AllowedLinks;
use domain::role::Role;
use domain::{AgentId, Timestamp};
use sqlx::PgPool;
use store::bot::{self, BotStoreError, Live};
use store::bot_live::{self, Instance};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const ADMIN: &str = "0190a8f0-0000-7000-8000-00000000000c";
const ADMIN2: &str = "0190a8f0-0000-7000-8000-00000000000d";
const NOW: i64 = 1_796_205_600_000_000;

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

async fn stop(pool: &PgPool, reason: StopReason) -> Result<Live, BotStoreError> {
    let principal = testkit::active_principal(AgentId::parse(AGENT).map_err(|_| BotStoreError::Corrupt)?, Role::Agent)
        .map_err(|_| BotStoreError::Corrupt)?;
    let cap = can_note(&principal).map_err(|_| BotStoreError::Corrupt)?;
    let mut conn = pool.acquire().await.map_err(BotStoreError::from)?;
    bot_live::stop(&mut conn, &cap, reason, now().map_err(|_| BotStoreError::Corrupt)?).await
}

async fn resume(pool: &PgPool) -> Result<Live, BotStoreError> {
    let principal = testkit::active_principal(AgentId::parse(ADMIN).map_err(|_| BotStoreError::Corrupt)?, Role::Admin)
        .map_err(|_| BotStoreError::Corrupt)?;
    let cap = can_admin(&principal).map_err(|_| BotStoreError::Corrupt)?;
    let mut conn = pool.acquire().await.map_err(BotStoreError::from)?;
    let allowed = AllowedLinks::parse(&["aide.example.org/articles"]).map_err(|_| BotStoreError::Corrupt)?;
    bot_live::resume(&mut conn, None, &cap, &allowed, now().map_err(|_| BotStoreError::Corrupt)?).await
}

async fn count(pool: &PgPool, sql: &'static str) -> R<i64> {
    Ok(sqlx::query_scalar(sql).fetch_one(pool).await?)
}

/// Trois comptes ; avec `version`, une version 2 désignée, en marche.
async fn setup(pool: &PgPool, version: bool) -> R {
    for (id, role) in [(AGENT, "agent"), (ADMIN, "admin"), (ADMIN2, "admin")] {
        sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, $1 || '@example.org', 'A', $2::agent_role)")
            .bind(id)
            .bind(role)
            .execute(pool)
            .await?;
    }
    if version {
        sqlx::query(
            "INSERT INTO bot_versions (number, origin, languages, plan, texts, content_digest, record_digest, created_at)
             VALUES (1, 'first', '{fr}', '{}', '{}', sha256('a'), sha256('b'), now())",
        )
        .execute(pool)
        .await?;
        // Version 2 lisible, aux empreintes exactes : la relance la recontrôle.
        sqlx::query(
            "INSERT INTO bot_versions (number, origin, languages, plan, texts, content_digest, record_digest, author_id, created_at)
             SELECT 2, 'publish', '{fr}', '{}', t, c,
                    sha256(convert_to('waqf-bot-version/1' || chr(10) || '2' || chr(10) || 'publish' || chr(10), 'UTF8') || c),
                    $1::uuid, now()
             FROM (SELECT t, sha256(convert_to('waqf-bot-content/format-1' || chr(10) || 'fr,' || chr(10) || t, 'UTF8')) AS c
                   FROM (SELECT $2::text AS t) AS texts) AS content",
        )
        .bind(AGENT)
        .bind(r#"{"format":1,"welcome":{"fr":"Bonjour."},"themes":[],"responses":[]}"#)
        .execute(pool)
        .await?;
        sqlx::query("UPDATE bot_live SET version = 2, state = 'running'").execute(pool).await?;
    }
    Ok(())
}

#[sqlx::test]
async fn ac_p5_t3_any_agent_stops_with_reason(pool: PgPool) -> R {
    setup(&pool, true).await?;
    assert_eq!(stop(&pool, StopReason::WrongAnswer).await, Ok(Live::Stopped { version: Some(2) }));
    assert_eq!(bot::live(&mut *pool.acquire().await?).await?, Live::Stopped { version: Some(2) });
    let (reason, by): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT stop_reason, changed_by::text FROM bot_live").fetch_one(&pool).await?;
    assert_eq!((reason.as_deref(), by.as_deref()), (Some("wrong_answer"), Some(AGENT)));
    let details: serde_json::Value =
        sqlx::query_scalar("SELECT details FROM audit.audit_log WHERE action = 'bot.stopped'").fetch_one(&pool).await?;
    assert_eq!(details, serde_json::json!({"version": 2, "reason": "wrong_answer"}));
    let alerts: Vec<String> = sqlx::query_scalar(
        "SELECT payload->>'agent_id' FROM outbox WHERE payload->>'template' = 'bot_stopped' ORDER BY 1",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(alerts, [ADMIN, ADMIN2]);
    // Déjà arrêté : rien de plus, ni audit ni alerte.
    assert_eq!(stop(&pool, StopReason::Other).await, Ok(Live::Stopped { version: Some(2) }));
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action LIKE 'bot.%'").await?, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM outbox").await?, 2);
    Ok(())
}

#[sqlx::test]
async fn ac_p5_t3_stop_atomic_with_audit(pool: PgPool) -> R {
    setup(&pool, true).await?;
    sqlx::query("CREATE FUNCTION fail() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'échec'; END $$")
        .execute(&pool)
        .await?;
    sqlx::query("CREATE TRIGGER fail BEFORE INSERT ON audit.audit_log FOR EACH ROW EXECUTE FUNCTION fail()")
        .execute(&pool)
        .await?;
    assert_eq!(stop(&pool, StopReason::Broken).await, Err(BotStoreError::Database { code: Some("P0001".to_owned()) }));
    let mut conn = pool.acquire().await?;
    assert_eq!(bot::live(&mut conn).await?, Live::Running { version: 2 });
    assert_eq!(count(&pool, "SELECT count(*) FROM outbox").await?, 0);
    Ok(())
}

#[sqlx::test]
async fn ac_p5_t3_resume_admin_needs_two_admins(pool: PgPool) -> R {
    setup(&pool, true).await?;
    stop(&pool, StopReason::AccountAtRisk).await?;
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid").bind(ADMIN2).execute(&pool).await?;
    assert_eq!(resume(&pool).await, Err(BotStoreError::TooFewAdmins));
    sqlx::query("UPDATE agents SET disabled_at = NULL WHERE id = $1::uuid").bind(ADMIN2).execute(&pool).await?;
    assert_eq!(resume(&pool).await, Ok(Live::Running { version: 2 }));
    assert_eq!(bot::live(&mut *pool.acquire().await?).await?, Live::Running { version: 2 });
    let (reason, by): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT stop_reason, changed_by::text FROM bot_live").fetch_one(&pool).await?;
    assert_eq!((reason, by.as_deref()), (None, Some(ADMIN)));
    let details: serde_json::Value =
        sqlx::query_scalar("SELECT details FROM audit.audit_log WHERE action = 'bot.resumed'").fetch_one(&pool).await?;
    assert_eq!(details, serde_json::json!({"version": 2}));
    // Déjà en marche : rien de plus.
    assert_eq!(resume(&pool).await, Ok(Live::Running { version: 2 }));
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.resumed'").await?, 1);
    Ok(())
}

#[sqlx::test]
async fn ac_p5_t3_resume_without_version_refused(pool: PgPool) -> R {
    setup(&pool, false).await?;
    assert_eq!(resume(&pool).await, Err(BotStoreError::NoVersion));
    assert_eq!(stop(&pool, StopReason::Other).await, Ok(Live::Stopped { version: None }));
    Ok(())
}

/// Le motif est une valeur de la liste ; jamais de motif pour un bot en marche.
#[sqlx::test]
async fn ac_p5_t3_stop_reason_checked_by_database(pool: PgPool) -> R {
    setup(&pool, true).await?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL ROLE app_rw").execute(&mut *tx).await?;
    let free =
        sqlx::query("UPDATE bot_live SET state = 'stopped', stop_reason = 'texte libre'").execute(&mut *tx).await;
    assert_eq!(
        free.err().and_then(|e| e.as_database_error().and_then(|d| d.code()).map(|c| c.into_owned())),
        Some("23514".to_owned())
    );
    tx.rollback().await?;
    let running = sqlx::query("UPDATE bot_live SET stop_reason = 'broken'").execute(&pool).await;
    assert_eq!(
        running.err().and_then(|e| e.as_database_error().and_then(|d| d.code()).map(|c| c.into_owned())),
        Some("23514".to_owned())
    );
    Ok(())
}

/// Deux arrêts en même temps : un seul arrêt écrit, une seule alerte par administrateur.
#[sqlx::test]
async fn ac_p5_t3_concurrent_stops_one_effect(pool: PgPool) -> R {
    setup(&pool, true).await?;
    let mut hold = pool.begin().await?;
    sqlx::query("SELECT id FROM bot_live WHERE id = 1 FOR UPDATE").execute(&mut *hold).await?;
    let (p1, p2) = (pool.clone(), pool.clone());
    let a = tokio::spawn(async move { stop(&p1, StopReason::Broken).await });
    let b = tokio::spawn(async move { stop(&p2, StopReason::Other).await });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    hold.commit().await?;
    assert_eq!([a.await?, b.await?], [Ok(Live::Stopped { version: Some(2) }), Ok(Live::Stopped { version: Some(2) })]);
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.stopped'").await?, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM outbox").await?, 2);
    Ok(())
}

async fn instance(pool: &PgPool) -> Result<Instance, BotStoreError> {
    // Avec les droits de l'application : un retrait futur de ces droits ne doit pas couper le contrôle en silence.
    let mut conn = pool.acquire().await.map_err(BotStoreError::from)?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await.map_err(BotStoreError::from)?;
    let found = bot_live::check_instance(&mut conn, now().map_err(|_| BotStoreError::Corrupt)?).await;
    sqlx::query("RESET ROLE").execute(&mut *conn).await.map_err(BotStoreError::from)?;
    found
}

/// X39 : la base porte l'empreinte de l'instance PostgreSQL qui l'a servie (identifiant du système, ligne de temps,
/// base). Restaurée ailleurs, ou à un instant passé, elle ne correspond plus : le bot en marche s'arrête (motif
/// « broken ») avec audit et alerte ; déjà arrêté, il garde son motif, sans alerte. L'empreinte est ensuite mise à jour.
#[sqlx::test]
async fn ac_p5_t3_starts_stopped_after_restore(pool: PgPool) -> R {
    setup(&pool, true).await?;
    assert_eq!(instance(&pool).await?, Instance::Recorded);
    assert_eq!(instance(&pool).await?, Instance::Same);
    let mut conn = pool.acquire().await?;
    assert_eq!(bot::live(&mut conn).await?, Live::Running { version: 2 });
    let mine: String = sqlx::query_scalar(
        "SELECT format('%s/%s/%s', (pg_control_system()).system_identifier, (pg_control_checkpoint()).timeline_id,
                       (SELECT oid FROM pg_database WHERE datname = current_database()))",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(sqlx::query_scalar::<_, String>("SELECT instance FROM bot_live").fetch_one(&pool).await?, mine);
    // Copie servie par une autre instance : arrêt, audit, alerte, empreinte mise à jour.
    sqlx::query("UPDATE bot_live SET instance = '1/1/1'").execute(&pool).await?;
    assert_eq!(instance(&pool).await?, Instance::Restored);
    assert_eq!(bot::live(&mut conn).await?, Live::Stopped { version: Some(2) });
    let reason: Option<String> = sqlx::query_scalar("SELECT stop_reason FROM bot_live").fetch_one(&pool).await?;
    assert_eq!(reason.as_deref(), Some("broken"));
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.restore.detected'").await?, 1);
    let alerts = "SELECT count(*) FROM outbox WHERE payload->>'template' = 'bot_restored'";
    assert_eq!(count(&pool, alerts).await?, 2);
    assert_eq!(instance(&pool).await?, Instance::Same);
    // Déjà arrêté pour un autre motif : gardé, audit sans alerte.
    sqlx::query("UPDATE bot_live SET instance = '1/1/1', stop_reason = 'wrong_answer', state = 'stopped'")
        .execute(&pool)
        .await?;
    assert_eq!(instance(&pool).await?, Instance::Restored);
    let reason: Option<String> = sqlx::query_scalar("SELECT stop_reason FROM bot_live").fetch_one(&pool).await?;
    assert_eq!(reason.as_deref(), Some("wrong_answer"));
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.restore.detected'").await?, 2);
    assert_eq!(count(&pool, alerts).await?, 2);
    Ok(())
}

/// Sans version, une base restaurée garde le bot arrêté : l'empreinte est relevée, l'audit le note.
#[sqlx::test]
async fn ac_p5_t3_restore_without_version(pool: PgPool) -> R {
    setup(&pool, false).await?;
    sqlx::query("UPDATE bot_live SET instance = '1/1/1'").execute(&pool).await?;
    assert_eq!(instance(&pool).await?, Instance::Restored);
    let mut conn = pool.acquire().await?;
    assert_eq!(bot::live(&mut conn).await?, Live::Stopped { version: None });
    assert_eq!(count(&pool, "SELECT count(*) FROM outbox").await?, 0);
    Ok(())
}

/// P5-T14b1 : un propriétaire compte comme administrateur (ADR 0020) : il reçoit l'alerte d'arrêt et compte parmi les
/// deux administrateurs exigés pour relancer.
#[sqlx::test]
async fn ac_p5_t14_owner_counts_as_admin_for_bot(pool: PgPool) -> R {
    setup(&pool, true).await?;
    sqlx::query("UPDATE agents SET role = 'owner' WHERE id = $1::uuid").bind(ADMIN2).execute(&pool).await?;
    stop(&pool, StopReason::AccountAtRisk).await?;
    let alerts: Vec<String> = sqlx::query_scalar(
        "SELECT payload->>'agent_id' FROM outbox WHERE payload->>'template' = 'bot_stopped' ORDER BY 1",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(alerts, [ADMIN, ADMIN2]);
    assert_eq!(resume(&pool).await, Ok(Live::Running { version: 2 }));
    Ok(())
}
