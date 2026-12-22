//! Remise à zéro de l'accès d'un compte (audit du 22 déc. 2026, E1), par une commande lancée sur le serveur seulement
//! (`app agent-reset`), comme les propriétaires (ADR 0020, point 5) : pour qui a perdu ses passkeys et ses codes, ou
//! après un compte volé.
//!
//! Dans une seule transaction, tout ce qui ouvre le compte tombe (passkeys, codes de récupération, sessions) avec les
//! invitations qu'il a envoyées et que personne n'a encore acceptées ; un lien à usage unique, valable
//! `limits::ACCESS_RESET_VALIDITY`, devient la seule porte. Ce lien est un code de récupération : mêmes limites, même
//! session de 15 min qui ne sert qu'à ajouter une passkey, même alerte à l'usage. Un compte désactivé le reste.

use domain::{AgentId, EmailAddress, Timestamp};
use sqlx::{Connection, PgConnection};

use crate::owners::{self, OwnerError};
use crate::recovery::{self, RecoveryCodeHash};

/// Ferme tous les accès du compte actif de cette adresse et n'ouvre que `code`. Audit `agent.access.reset` (rôle, sans
/// adresse) et annonce à la personne et à l'administration. Rien d'écrit en cas de refus.
///
/// Le verrou `FOR UPDATE` du compte attend toute écriture en cours qui le cite (session, passkey, codes, invitation),
/// puis la voit : rien d'ouvert juste avant n'y échappe. Une écriture commencée mais bloquée par ce verrou tient déjà
/// une ligne effacée ici : PostgreSQL arrête l'une des deux (interblocage), et la commande peut être relancée.
pub async fn reset(
    conn: &mut PgConnection,
    email: &EmailAddress,
    code: &RecoveryCodeHash,
    now: Timestamp,
) -> Result<AgentId, OwnerError> {
    let mut tx = conn.begin().await?;
    let (agent, role, disabled) = owners::locked_account(&mut tx, email).await?;
    if disabled {
        return Err(OwnerError::Disabled);
    }
    for closed in [
        "DELETE FROM agent_passkeys WHERE agent_id = $1::uuid",
        "DELETE FROM agent_recovery_codes WHERE agent_id = $1::uuid",
        "DELETE FROM agent_invitations WHERE created_by = $1::uuid AND used_at IS NULL",
    ] {
        sqlx::query(closed).bind(agent.to_string()).execute(&mut *tx).await?;
    }
    sqlx::query(
        "UPDATE sessions SET revoked_at = to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond'
         WHERE agent_id = $1::uuid AND revoked_at IS NULL",
    )
    .bind(agent.to_string())
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    recovery::open_reset(&mut tx, agent, code, now).await?;
    owners::announce(&mut tx, agent, "agent.access.reset", "agent_access_reset", ("role", &role), now).await?;
    tx.commit().await?;
    Ok(agent)
}
