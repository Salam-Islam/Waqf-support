//! Codes de récupération (P0-T8b3a, SPEC F-AUTH-3, AC-AUTH-4) : seule l'empreinte SHA-256 de chaque code est en base
//! (128 bits d'aléa : un hachage lent est inutile, SECURITY §3). Un code ne sert qu'une fois et n'ouvre qu'une session
//! « recovery » de 15 min, qui ne permet que d'ajouter une passkey (`authn::can_add_passkey`).

use std::fmt;

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, IpHash};
use domain::authz::Principal;
use domain::{AgentId, EmailAddress, Timestamp, limits};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, Postgres, Transaction};

use crate::agents::NewAgent;
use crate::audit;
use crate::sessions::{self, ReauthTokenHash, SessionError, SessionHash};

/// Empreinte SHA-256 d'un code : on ne peut la construire qu'en hachant un code.
#[derive(PartialEq, Eq)]
pub struct RecoveryCodeHash([u8; 32]);

impl RecoveryCodeHash {
    #[must_use]
    pub fn of_code(code: &[u8; limits::RECOVERY_CODE_BYTES]) -> Self {
        Self(Sha256::digest(code).into())
    }
}

impl fmt::Debug for RecoveryCodeHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RecoveryCodeHash(<masquée>)")
    }
}

/// Agent à qui sont émis des codes, tiré d'une preuve vérifiée dans la même requête, jamais de la requête elle-même.
pub enum CodesOwner<'a> {
    /// Fin d'enrôlement : l'agent que vient de créer l'invitation acceptée.
    NewAgent(&'a NewAgent),
    /// Régénération (P0-T8b4c2) : l'agent d'une session vérifiée par `authn`, qui doit avoir une ré-authentification
    /// récente et présenter son jeton pour `ReauthPurpose::RenewCodes` ; `replace` la consomme dans sa transaction.
    Reauthenticated { principal: &'a Principal, session: &'a SessionHash, token: &'a ReauthTokenHash },
}

/// Remplace toute la série de codes de l'agent (les anciens ne servent plus) et l'inscrit à l'audit. Une régénération
/// consomme la ré-authentification de la session et prévient l'agent par email (outbox `notify_agent`) ; `false`
/// (rien d'écrit) si la ré-authentification manque, a servi ou a expiré.
pub async fn replace(
    tx: &mut Transaction<'_, Postgres>,
    owner: CodesOwner<'_>,
    codes: &[RecoveryCodeHash; limits::RECOVERY_CODE_COUNT],
    now: Timestamp,
) -> Result<bool, SessionError> {
    let agent = match owner {
        CodesOwner::NewAgent(new) => new.agent(),
        CodesOwner::Reauthenticated { principal, session, token } => {
            if !sessions::consume_reauth(tx, session, principal.agent(), token, now).await? {
                return Ok(false);
            }
            sqlx::query(
                "INSERT INTO outbox (kind, idempotency_key, payload)
                 VALUES ('notify_agent', $1, jsonb_build_object('template', 'agent_recovery_codes_renewed', 'agent_id', $2::text, 'about', $2::text))",
            )
            .bind(format!("{}:{}", sessions::alert_key("agent.recovery_codes", session), now.as_unix_micros()))
            .bind(principal.agent().as_uuid().to_string())
            .execute(&mut **tx)
            .await?;
            principal.agent()
        }
    };
    let conn: &mut PgConnection = tx;
    sqlx::query("DELETE FROM agent_recovery_codes WHERE agent_id = $1::uuid")
        .bind(agent.as_uuid().to_string())
        .execute(&mut *conn)
        .await?;
    let hashes: Vec<&[u8]> = codes.iter().map(|code| code.0.as_slice()).collect();
    sqlx::query(
        "INSERT INTO agent_recovery_codes (agent_id, code_hash, created_at)
         SELECT $1::uuid, hash, to_timestamp(0) + ($3 / 1000000) * interval '1 second' + ($3 % 1000000) * interval '1 microsecond'
         FROM unnest($2::bytea[]) AS hash",
    )
    .bind(agent.as_uuid().to_string())
    .bind(hashes)
    .bind(now.as_unix_micros())
    .execute(&mut *conn)
    .await?;
    let entry = AuditEntry {
        actor: AuditActor::Agent(agent),
        action: AuditCode::from_static("agent.recovery_codes.issued")?,
        target: None,
        ip_hash: None,
        details: AuditDetails::new(),
    };
    audit::append(conn, &entry).await?;
    Ok(true)
}

/// Connexion par code de récupération : l'adresse saisie (comparée sans casse) et l'empreinte du code saisi.
pub struct RecoveryLogin<'a> {
    pub email: &'a EmailAddress,
    pub code: &'a RecoveryCodeHash,
    pub new_session: &'a SessionHash,
    /// Session déjà présente dans ce navigateur : révoquée, comme à la connexion par passkey.
    pub old_session: Option<&'a SessionHash>,
    pub ip_hash: IpHash,
}

/// Utilise le code, dans la transaction : marqué utilisé (une seule fois, même pour deux usages simultanés), session
/// du navigateur et toutes les autres sessions de l'agent révoquées, session « recovery » ouverte, alerte par email
/// (outbox `notify_agent`), puis l'audit `agent.login.recovery_code` en dernier. `None` (rien d'écrit) si le code n'est pas un code inutilisé
/// d'un agent actif à cette adresse.
pub async fn consume(
    tx: &mut Transaction<'_, Postgres>,
    login: RecoveryLogin<'_>,
    now: Timestamp,
) -> Result<Option<AgentId>, SessionError> {
    // Sous READ COMMITTED, un second UPDATE simultané attend le premier puis relit `used_at` : il ne trouve plus rien.
    let found: Option<String> = sqlx::query_scalar(
        "UPDATE agent_recovery_codes c
         SET used_at = to_timestamp(0) + ($3 / 1000000) * interval '1 second' + ($3 % 1000000) * interval '1 microsecond'
         FROM agents a
         WHERE c.agent_id = a.id AND a.email = $1 AND a.disabled_at IS NULL AND c.code_hash = $2 AND c.used_at IS NULL
         RETURNING a.id::text",
    )
    .bind(login.email.as_str())
    .bind(login.code.0.as_slice())
    .bind(now.as_unix_micros())
    .fetch_optional(&mut **tx)
    .await?;
    let Some(agent) = found else { return Ok(None) };
    let agent = AgentId::parse(&agent).map_err(|_| SessionError::Corrupt)?;
    sessions::revoke_browser_session(tx, login.old_session, now).await?;
    sessions::create_recovery(tx, login.new_session, agent, now).await?;
    let conn: &mut PgConnection = tx;
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload)
         VALUES ('notify_agent', $1, jsonb_build_object('template', 'agent_recovery_code', 'agent_id', $2::text, 'about', $2::text))",
    )
    .bind(sessions::alert_key("agent.recovery_code", login.new_session))
    .bind(agent.as_uuid().to_string())
    .execute(&mut *conn)
    .await?;
    let entry = AuditEntry {
        actor: AuditActor::Agent(agent),
        action: AuditCode::from_static("agent.login.recovery_code")?,
        target: None,
        ip_hash: Some(login.ip_hash),
        details: AuditDetails::new(),
    };
    audit::append(conn, &entry).await?;
    Ok(Some(agent))
}
