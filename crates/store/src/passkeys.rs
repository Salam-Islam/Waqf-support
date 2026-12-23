//! Passkeys pour la connexion (P0-T8b2) : lecture par adresse d'un agent actif, enregistrement de l'usage ; ajout
//! d'une passkey à son compte (P0-T8b3b2).

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry};
use domain::{AgentId, EmailAddress, Timestamp, limits};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, Postgres, Transaction};

use crate::audit;
use crate::sessions::SessionError;

/// Agent actif et ses passkeys (sérialisation JSON de webauthn-rs), au plus `limits::PASSKEYS_PER_AGENT_MAX`.
#[derive(Debug)]
pub struct LoginAccount {
    pub agent: AgentId,
    pub passkeys: Vec<String>,
}

/// Compte actif qui a au moins une passkey, pour cette adresse (casse ignorée). `None` pour une adresse inconnue,
/// un compte désactivé ou sans passkey : l'appelant leur donne la même réponse.
pub async fn for_login(conn: &mut PgConnection, email: &EmailAddress) -> Result<Option<LoginAccount>, SessionError> {
    let max = i64::try_from(limits::PASSKEYS_PER_AGENT_MAX).map_err(|_| SessionError::Corrupt)?;
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT a.id::text, p.passkey_json::text
         FROM agents a JOIN agent_passkeys p ON p.agent_id = a.id
         WHERE a.email = $1::citext AND a.disabled_at IS NULL
         ORDER BY p.created_at, p.credential_id LIMIT $2",
    )
    .bind(email.as_str())
    .bind(max)
    .fetch_all(conn)
    .await?;
    let Some((agent, _)) = rows.first() else { return Ok(None) };
    let agent = AgentId::parse(agent).map_err(|_| SessionError::Corrupt)?;
    Ok(Some(LoginAccount { agent, passkeys: rows.into_iter().map(|(_, passkey)| passkey).collect() }))
}

/// Après une connexion vérifiée : dernier usage de la passkey `credential_id` d'`agent` (compte actif) et, s'il a
/// changé, son nouvel état (compteur de signatures). `false` si aucune passkey ne correspond.
pub async fn record_use(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    credential_id: &[u8],
    passkey_json: Option<&str>,
    now: Timestamp,
) -> Result<bool, SessionError> {
    let conn: &mut PgConnection = tx;
    let updated = sqlx::query(
        "UPDATE agent_passkeys p SET passkey_json = coalesce($3::jsonb, p.passkey_json),
                last_used_at = to_timestamp(0) + ($4 / 1000000) * interval '1 second' + ($4 % 1000000) * interval '1 microsecond'
         FROM agents a
         WHERE p.credential_id = $1 AND p.agent_id = $2::uuid AND a.id = p.agent_id AND a.disabled_at IS NULL",
    )
    .bind(credential_id)
    .bind(agent.as_uuid().to_string())
    .bind(passkey_json)
    .bind(now.as_unix_micros())
    .execute(conn)
    .await?
    .rows_affected();
    Ok(updated == 1)
}

/// Plafond appliqué à un ajout de passkey.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasskeyCap {
    /// Au plus `limits::PASSKEYS_PER_AGENT_MAX` passkeys.
    Enforced,
    /// Récupération : l'appelant retire toutes les autres (`remove_others`) dans la même transaction, juste après. Le
    /// plafond ne joue pas : un voleur qui a rempli le compte ne bloque pas la récupération (audit du 9 déc. 2026).
    ReplacingOthers,
}

/// Ajoute une passkey vérifiée par l'appelant (webauthn-rs) au compte actif `agent`, au plus
/// `limits::PASSKEYS_PER_AGENT_MAX` selon `cap` (compte verrouillé : deux ajouts simultanés ne dépassent pas). Alerte par email
/// (outbox `notify_agent`) puis audit `agent.passkey.added` en dernier. `false` (rien d'écrit) si le compte est
/// désactivé, ou a déjà le maximum avec `PasskeyCap::Enforced`.
pub async fn add(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    credential_id: &[u8],
    passkey_json: &str,
    now: Timestamp,
    cap: PasskeyCap,
) -> Result<bool, SessionError> {
    let conn: &mut PgConnection = tx;
    let id = agent.as_uuid().to_string();
    let locked = sqlx::query("SELECT 1 FROM agents WHERE id = $1::uuid AND disabled_at IS NULL FOR UPDATE")
        .bind(&id)
        .fetch_optional(&mut *conn)
        .await?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_passkeys WHERE agent_id = $1::uuid")
        .bind(&id)
        .fetch_one(&mut *conn)
        .await?;
    let max = i64::try_from(limits::PASSKEYS_PER_AGENT_MAX).map_err(|_| SessionError::Corrupt)?;
    if locked.is_none() || (cap == PasskeyCap::Enforced && count >= max) {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO agent_passkeys (credential_id, agent_id, passkey_json, label, created_at)
         VALUES ($1, $2::uuid, $3::jsonb, $4, to_timestamp(0) + ($5 / 1000000) * interval '1 second' + ($5 % 1000000) * interval '1 microsecond')",
    )
    .bind(credential_id)
    .bind(&id)
    .bind(passkey_json)
    .bind(format!("Passkey {}", count.saturating_add(1)))
    .bind(now.as_unix_micros())
    .execute(&mut *conn)
    .await?;
    let key =
        data_encoding::HEXLOWER.encode(&Sha256::digest([b"agent.passkey_added:".as_slice(), credential_id].concat()));
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload)
         VALUES ('notify_agent', $1, jsonb_build_object('template', 'agent_passkey_added', 'agent_id', $2::text, 'about', $2::text))",
    )
    .bind(format!("agent.passkey_added:{key}"))
    .bind(&id)
    .execute(&mut *conn)
    .await?;
    let entry = AuditEntry {
        actor: AuditActor::Agent(agent),
        action: AuditCode::from_static("agent.passkey.added")?,
        target: None,
        ip_hash: None,
        details: AuditDetails::new(),
    };
    audit::append(conn, &entry).await?;
    Ok(true)
}

/// Passkey montrée à son agent : identifiant, libellé, dates (UTC, `AAAA-MM-JJ`).
#[derive(Debug)]
pub struct PasskeyItem {
    pub credential_id: Vec<u8>,
    pub label: String,
    pub created: String,
    pub last_used: Option<String>,
}

/// Passkeys du compte `agent`, des plus anciennes aux plus récentes.
pub async fn list(conn: &mut PgConnection, agent: AgentId) -> Result<Vec<PasskeyItem>, SessionError> {
    let rows: Vec<(Vec<u8>, String, String, Option<String>)> = sqlx::query_as(
        "SELECT credential_id, label, to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD'),
                to_char(last_used_at AT TIME ZONE 'UTC', 'YYYY-MM-DD')
         FROM agent_passkeys WHERE agent_id = $1::uuid ORDER BY created_at, credential_id",
    )
    .bind(agent.as_uuid().to_string())
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(credential_id, label, created, last_used)| PasskeyItem { credential_id, label, created, last_used })
        .collect())
}

/// Issue d'un retrait de passkey.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removal {
    Removed,
    /// Dernière passkey du compte : jamais retirée, l'agent perdrait l'accès.
    Last,
    /// Pas une passkey de ce compte actif.
    NotFound,
}

/// Alerte (outbox `notify_agent`) et audit `agent.passkey.removed` d'un retrait, dans la transaction.
async fn removed(conn: &mut PgConnection, agent: AgentId, key: &[u8], now: Timestamp) -> Result<(), SessionError> {
    let key = data_encoding::HEXLOWER.encode(&Sha256::digest([b"agent.passkey_removed:".as_slice(), key].concat()));
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload)
         VALUES ('notify_agent', $1, jsonb_build_object('template', 'agent_passkey_removed', 'agent_id', $2::text, 'about', $2::text))",
    )
    .bind(format!("agent.passkey_removed:{key}:{}", now.as_unix_micros()))
    .bind(agent.as_uuid().to_string())
    .execute(&mut *conn)
    .await?;
    let entry = AuditEntry {
        actor: AuditActor::Agent(agent),
        action: AuditCode::from_static("agent.passkey.removed")?,
        target: None,
        ip_hash: None,
        details: AuditDetails::new(),
    };
    audit::append(conn, &entry).await?;
    Ok(())
}

/// Retire la passkey `credential_id` du compte actif `agent` (compte verrouillé : deux retraits simultanés ne retirent
/// jamais la dernière), puis alerte et audit. Rien d'écrit si ce n'est pas `Removed`.
pub async fn remove(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    credential_id: &[u8],
    now: Timestamp,
) -> Result<Removal, SessionError> {
    let conn: &mut PgConnection = tx;
    let id = agent.as_uuid().to_string();
    let locked = sqlx::query("SELECT 1 FROM agents WHERE id = $1::uuid AND disabled_at IS NULL FOR UPDATE")
        .bind(&id)
        .fetch_optional(&mut *conn)
        .await?;
    let (count, owned): (i64, bool) = sqlx::query_as(
        "SELECT count(*), coalesce(bool_or(credential_id = $2), false) FROM agent_passkeys WHERE agent_id = $1::uuid",
    )
    .bind(&id)
    .bind(credential_id)
    .fetch_one(&mut *conn)
    .await?;
    if locked.is_none() || !owned {
        return Ok(Removal::NotFound);
    }
    if count <= 1 {
        return Ok(Removal::Last);
    }
    sqlx::query("DELETE FROM agent_passkeys WHERE agent_id = $1::uuid AND credential_id = $2")
        .bind(&id)
        .bind(credential_id)
        .execute(&mut *conn)
        .await?;
    removed(conn, agent, credential_id, now).await?;
    Ok(Removal::Removed)
}

/// Retire toutes les passkeys du compte actif `agent` sauf `keep`, qui doit être la sienne (après l'ajout d'une passkey
/// depuis une session « recovery »), puis une alerte et un audit. Renvoie le nombre de passkeys retirées.
pub async fn remove_others(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    keep: &[u8],
    now: Timestamp,
) -> Result<u64, SessionError> {
    let conn: &mut PgConnection = tx;
    let removed_count = sqlx::query(
        "DELETE FROM agent_passkeys p USING agents a
         WHERE p.agent_id = $1::uuid AND p.credential_id <> $2 AND a.id = p.agent_id AND a.disabled_at IS NULL
           AND EXISTS (SELECT 1 FROM agent_passkeys k WHERE k.agent_id = p.agent_id AND k.credential_id = $2)",
    )
    .bind(agent.as_uuid().to_string())
    .bind(keep)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if removed_count > 0 {
        removed(conn, agent, keep, now).await?;
    }
    Ok(removed_count)
}

/// Compte actif qui ajoute une passkey : adresse et nom (montrés par l'authentificateur), passkeys déjà enregistrées.
#[derive(Debug)]
pub struct Registrant {
    pub email: String,
    pub display_name: String,
    pub passkeys: Vec<String>,
}

/// `None` pour un compte désactivé ou inconnu.
pub async fn registrant(conn: &mut PgConnection, agent: AgentId) -> Result<Option<Registrant>, SessionError> {
    let row: Option<(String, String, Vec<String>)> = sqlx::query_as(
        "SELECT a.email::text, a.display_name,
                coalesce(array_agg(p.passkey_json::text ORDER BY p.created_at) FILTER (WHERE p.agent_id IS NOT NULL), '{}')
         FROM agents a LEFT JOIN agent_passkeys p ON p.agent_id = a.id
         WHERE a.id = $1::uuid AND a.disabled_at IS NULL GROUP BY a.id",
    )
    .bind(agent.as_uuid().to_string())
    .fetch_optional(conn)
    .await?;
    Ok(row.map(|(email, display_name, passkeys)| Registrant { email, display_name, passkeys }))
}
