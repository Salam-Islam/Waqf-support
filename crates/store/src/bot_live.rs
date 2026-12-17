//! Arrêter et relancer le bot (BOT §6.6, §7, V4). La version désignée ne change pas. Tout agent arrête, avec un motif
//! en liste fermée ; l'administrateur seul relance, et seulement s'il y a au moins deux administrateurs actifs.
//! Pointeur, alerte aux administrateurs et audit sont écrits dans la même transaction. Arrêter un bot arrêté ou relancer
//! un bot en marche ne fait rien (double clic).
//! Capacités provisoires (`CanNote`, `CanAdmin`) : celles du bot et la clé d'accès viennent en P5-T3c.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditValue};
use domain::authz::{CanAdmin, CanNote};
use domain::bot::StopReason;
use domain::{AgentId, Timestamp};
use sqlx::{Connection, PgConnection, Postgres, Transaction};

use crate::audit;
use crate::bot::{BotStoreError, Live, live};

/// Administrateurs actifs exigés pour relancer (V4).
const ADMINS_TO_RESUME: i64 = 2;

pub async fn stop(
    conn: &mut PgConnection,
    agent: &CanNote,
    reason: StopReason,
    now: Timestamp,
) -> Result<Live, BotStoreError> {
    let mut tx = conn.begin().await?;
    let version = match locked(&mut tx).await? {
        Live::Running { version } => version,
        stopped => return Ok(stopped),
    };
    change(&mut tx, "stopped", Some(reason), agent.agent(), now).await?;
    let details =
        vec![("version", AuditValue::Int(as_i64(version)?)), ("reason", AuditValue::Code(code(reason.code())?))];
    let event = record(&mut tx, agent.agent(), "bot.stopped", details).await?;
    alert(&mut tx, "bot_stopped", event).await?;
    tx.commit().await?;
    Ok(Live::Stopped { version: Some(version) })
}

pub async fn resume(conn: &mut PgConnection, admin: &CanAdmin, now: Timestamp) -> Result<Live, BotStoreError> {
    let mut tx = conn.begin().await?;
    let version = match locked(&mut tx).await? {
        Live::Stopped { version: Some(version) } => version,
        Live::Stopped { version: None } => return Err(BotStoreError::NoVersion),
        running => return Ok(running),
    };
    let admins: i64 = sqlx::query_scalar("SELECT count(*) FROM agents WHERE role = 'admin' AND disabled_at IS NULL")
        .fetch_one(&mut *tx)
        .await?;
    if admins < ADMINS_TO_RESUME {
        return Err(BotStoreError::TooFewAdmins);
    }
    change(&mut tx, "running", None, admin.agent(), now).await?;
    let event =
        record(&mut tx, admin.agent(), "bot.resumed", vec![("version", AuditValue::Int(as_i64(version)?))]).await?;
    alert(&mut tx, "bot_resumed", event).await?;
    tx.commit().await?;
    Ok(Live::Running { version })
}

/// Le pointeur, verrouillé : deux gestes passent l'un après l'autre.
async fn locked(tx: &mut Transaction<'_, Postgres>) -> Result<Live, BotStoreError> {
    sqlx::query("SELECT id FROM bot_live WHERE id = 1 FOR UPDATE").execute(&mut **tx).await?;
    live(tx).await
}

async fn change(
    tx: &mut Transaction<'_, Postgres>,
    state: &str,
    reason: Option<StopReason>,
    by: AgentId,
    now: Timestamp,
) -> Result<(), BotStoreError> {
    sqlx::query(
        "UPDATE bot_live SET state = $1, stop_reason = $2, changed_by = $3::uuid,
                changed_at = to_timestamp(0) + ($4 / 1000000) * interval '1 second' + ($4 % 1000000) * interval '1 microsecond'
         WHERE id = 1",
    )
    .bind(state)
    .bind(reason.map(StopReason::code))
    .bind(by.as_uuid().to_string())
    .bind(now.as_unix_micros())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Alerte à chaque administrateur actif, sans texte : seulement le modèle. La clé reprend le numéro de la ligne d'audit
/// du geste, unique.
async fn alert(tx: &mut Transaction<'_, Postgres>, template: &str, event: i64) -> Result<(), BotStoreError> {
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload)
         SELECT 'notify_agent', $1 || ':' || $2 || ':' || id, jsonb_build_object('template', $1, 'agent_id', id::text)
         FROM agents WHERE role = 'admin' AND disabled_at IS NULL",
    )
    .bind(template)
    .bind(event)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn record(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    action: &'static str,
    values: Vec<(&'static str, AuditValue)>,
) -> Result<i64, BotStoreError> {
    let mut details = AuditDetails::new();
    for (key, value) in values {
        details.insert(code(key)?, value).map_err(|_| BotStoreError::Corrupt)?;
    }
    let entry =
        AuditEntry { actor: AuditActor::Agent(agent), action: code(action)?, target: None, ip_hash: None, details };
    audit::append(tx, &entry).await.map_err(|e| match e {
        audit::AuditStoreError::Database { sqlstate } => BotStoreError::Database { code: sqlstate },
        _ => BotStoreError::Corrupt,
    })
}

fn code(text: &'static str) -> Result<AuditCode, BotStoreError> {
    AuditCode::from_static(text).map_err(|_| BotStoreError::Corrupt)
}

fn as_i64(version: u64) -> Result<i64, BotStoreError> {
    i64::try_from(version).map_err(|_| BotStoreError::Corrupt)
}
