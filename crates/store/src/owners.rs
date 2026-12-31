//! Propriétaires (P5-T14b2, G9, ADR 0020) : nommés ou retirés seulement par une commande lancée sur le serveur
//! (`app owner-add`, `app owner-remove`), jamais par une route de l'application. Chaque geste est écrit au journal
//! d'audit et annoncé (outbox) à la personne, à chaque administrateur et à chaque propriétaire actifs, dans la même
//! transaction (G5). Le dernier propriétaire actif ne peut pas être retiré.
//!
//! Limite connue : le rôle SQL `app_rw` peut modifier `agents` ; G9 tient au code (aucune route n'écrit `owner`), pas
//! à la base.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget, AuditValue};
use domain::{AgentId, EmailAddress, Role, Timestamp};
use sqlx::{Connection, PgConnection, Postgres, Transaction};

use crate::agents;
use crate::audit;

#[derive(Debug, thiserror::Error)]
pub enum OwnerError {
    #[error("aucun compte avec cette adresse")]
    NoAccount,
    #[error("compte désactivé")]
    Disabled,
    #[error("déjà propriétaire")]
    AlreadyOwner,
    #[error("ce compte n'est pas propriétaire")]
    NotOwner,
    #[error("dernier propriétaire actif : nommer un autre propriétaire d'abord")]
    LastOwner,
    #[error("base de données ({code:?})")]
    Database { code: Option<String> },
    #[error(transparent)]
    Audit(#[from] audit::AuditStoreError),
    #[error("ligne illisible ou audit refusé")]
    Corrupt,
}

impl From<sqlx::Error> for OwnerError {
    fn from(error: sqlx::Error) -> Self {
        crate::tally::note_error(&error);
        match error {
            sqlx::Error::Database(e) => OwnerError::Database { code: e.code().map(|c| c.into_owned()) },
            _ => OwnerError::Database { code: None },
        }
    }
}

/// Nomme propriétaire le compte actif de cette adresse ; ses droits en plus sont retirés (un propriétaire les a tous).
pub async fn name(conn: &mut PgConnection, email: &EmailAddress, now: Timestamp) -> Result<AgentId, OwnerError> {
    let mut tx = conn.begin().await?;
    let (agent, role, disabled) = locked_account(&mut tx, email).await?;
    if disabled {
        return Err(OwnerError::Disabled);
    }
    if role == "owner" {
        return Err(OwnerError::AlreadyOwner);
    }
    set_role(&mut tx, agent, "owner", now).await?;
    sqlx::query("DELETE FROM agent_grants WHERE agent_id = $1::uuid").bind(agent.to_string()).execute(&mut *tx).await?;
    announce(&mut tx, agent, "agent.owner.named", "owner_named", ("from", &role), now).await?;
    tx.commit().await?;
    Ok(agent)
}

/// Retire le rôle propriétaire (le compte redevient administrateur), sauf au dernier propriétaire actif.
pub async fn remove(conn: &mut PgConnection, email: &EmailAddress, now: Timestamp) -> Result<AgentId, OwnerError> {
    let mut tx = conn.begin().await?;
    // Verrou de tous les propriétaires actifs et du compte visé, dans l'ordre des identifiants, comme l'écran Équipe
    // (`team::hold`) : deux gestes simultanés se suivent.
    let owners: Vec<(String, bool)> = sqlx::query_as(
        "SELECT id::text, role = 'owner' AND disabled_at IS NULL FROM agents
         WHERE (role = 'owner' AND disabled_at IS NULL) OR email = $1::citext ORDER BY id FOR UPDATE",
    )
    .bind(email.as_str())
    .fetch_all(&mut *tx)
    .await?;
    // Un compte désactivé peut être retiré : il ne compte pas parmi les propriétaires actifs.
    let (agent, role, _) = locked_account(&mut tx, email).await?;
    if role != "owner" {
        return Err(OwnerError::NotOwner);
    }
    if !owners.iter().any(|(id, active)| *active && *id != agent.to_string()) {
        return Err(OwnerError::LastOwner);
    }
    set_role(&mut tx, agent, "admin", now).await?;
    announce(&mut tx, agent, "agent.owner.removed", "owner_removed", ("from", &role), now).await?;
    tx.commit().await?;
    Ok(agent)
}

/// Compte de cette adresse, verrouillé, son rôle et s'il est désactivé.
pub(crate) async fn locked_account(
    tx: &mut Transaction<'_, Postgres>,
    email: &EmailAddress,
) -> Result<(AgentId, String, bool), OwnerError> {
    let row: Option<(String, String, bool)> = sqlx::query_as(
        "SELECT id::text, role::text, disabled_at IS NOT NULL FROM agents WHERE email = $1::citext FOR UPDATE",
    )
    .bind(email.as_str())
    .fetch_optional(&mut **tx)
    .await?;
    let (id, role, disabled) = row.ok_or(OwnerError::NoAccount)?;
    Ok((AgentId::parse(&id).map_err(|_| OwnerError::Corrupt)?, role, disabled))
}

async fn set_role(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    role: &str,
    now: Timestamp,
) -> Result<(), OwnerError> {
    sqlx::query("UPDATE agents SET role = $2::agent_role WHERE id = $1::uuid")
        .bind(agent.to_string())
        .bind(role)
        .execute(&mut **tx)
        .await?;
    agents::security_changed(tx, agent, now).await?;
    Ok(())
}

/// Ligne d'audit (seul détail : `role`, son nom de champ et le rôle, jamais l'adresse) et annonce à la personne et à toute l'administration active.
pub(crate) async fn announce(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    action: &'static str,
    template: &str,
    role: (&'static str, &str),
    now: Timestamp,
) -> Result<(), OwnerError> {
    let (field, role) = (role.0, Role::parse(role.1).ok_or(OwnerError::Corrupt)?.as_str());
    let corrupt = |_| OwnerError::Corrupt;
    let mut details = AuditDetails::new();
    details
        .insert(
            AuditCode::from_static(field).map_err(corrupt)?,
            AuditValue::Code(AuditCode::from_static(role).map_err(corrupt)?),
        )
        .map_err(corrupt)?;
    let target = AuditTarget::new("agent", agent.as_uuid()).map_err(corrupt)?;
    let entry = AuditEntry {
        actor: AuditActor::System,
        action: AuditCode::from_static(action).map_err(corrupt)?,
        target: Some(target),
        ip_hash: None,
        details,
    };
    let seq = audit::append(tx, &entry).await?;
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload)
         SELECT 'notify_agent', $1 || ':' || $2 || ':' || id,
                jsonb_build_object('template', $1::text, 'agent_id', id::text, 'about', $3::text, 'at_us', $4::bigint)
         FROM agents WHERE disabled_at IS NULL AND (id = $3::uuid OR role IN ('admin', 'owner'))",
    )
    .bind(template)
    .bind(seq)
    .bind(agent.to_string())
    .bind(now.as_unix_micros())
    .execute(&mut **tx)
    .await?;
    Ok(())
}
