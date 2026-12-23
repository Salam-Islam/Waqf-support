//! Purge des traces d'accès (audit du 22 déc. 2026, C1) : sessions finies, invitations expirées et liens de suivi
//! échus ou révoqués (P3-T1d2), oubliés après `ACCESS_TRACE_KEEP`. Rien ici ne ferme un accès : ils ne servent déjà plus.

use domain::{Timestamp, limits};
use sqlx::PgPool;

use crate::conversation::RepoError;

/// Oublie au plus `ACCESS_PURGE_BATCH_MAX` sessions, autant d'invitations et autant de liens de suivi ; rend leur nombre.
/// La session la plus récemment vue de chaque compte reste : `team::members` y lit sa dernière activité (G12).
pub async fn purge(pool: &PgPool, now: Timestamp) -> Result<u64, RepoError> {
    // Avant le premier instant représentable plus le délai, rien ne peut être trop vieux.
    let Ok(cutoff) = now.checked_sub(limits::ACCESS_TRACE_KEEP) else { return Ok(0) };
    let cutoff = cutoff.as_unix_micros();
    let sessions = sqlx::query(
        "DELETE FROM sessions WHERE id_hash IN (
           SELECT s.id_hash FROM sessions s
             JOIN (SELECT agent_id, max(last_seen_at) AS seen FROM sessions GROUP BY agent_id) l
               ON l.agent_id = s.agent_id AND s.last_seen_at < l.seen
            WHERE least(s.expires_at, s.revoked_at) < 'epoch'::timestamptz + $1 * interval '1 microsecond'
            LIMIT $2)",
    )
    .bind(cutoff)
    .bind(limits::ACCESS_PURGE_BATCH_MAX)
    .execute(pool)
    .await?;
    let invitations = sqlx::query(
        "DELETE FROM agent_invitations WHERE token_hash IN (
           SELECT token_hash FROM agent_invitations
            WHERE expires_at < 'epoch'::timestamptz + $1 * interval '1 microsecond' LIMIT $2)",
    )
    .bind(cutoff)
    .bind(limits::ACCESS_PURGE_BATCH_MAX)
    .execute(pool)
    .await?;
    let links = sqlx::query(
        "DELETE FROM tracking_tokens WHERE token_hash IN (
           SELECT token_hash FROM tracking_tokens
            WHERE least(expires_at, revoked_at) < 'epoch'::timestamptz + $1 * interval '1 microsecond' LIMIT $2)",
    )
    .bind(cutoff)
    .bind(limits::ACCESS_PURGE_BATCH_MAX)
    .execute(pool)
    .await?;
    Ok(sessions.rows_affected() + invitations.rows_affected() + links.rows_affected())
}
