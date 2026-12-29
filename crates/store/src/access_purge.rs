//! Purge des traces d'accès (audit du 22 déc. 2026, C1) : sessions finies, invitations expirées et liens de suivi
//! échus (P3-T3 : `TRACKING_TOKEN_VALIDITY` après la dernière activité) ou révoqués (P3-T1d2), oubliés après `ACCESS_TRACE_KEEP`. Rien ici ne ferme un accès : ils ne servent déjà plus.
//! La même tâche oublie les avis du centre d'aide après la durée réglée (P4-T2c), et ce que gardent trop longtemps les listes
//! sans demande (`bot_lists::purge`, P5-T16a) ; et les signalements traités du bot (`bot_reports::purge`, P5-T5d) et ses vieux
//! compteurs (`bot_stats::purge`, P5-T8a).

use std::time::Duration;

use domain::service_settings::Kept;
use domain::{Timestamp, limits};
use sqlx::PgPool;

use crate::conversation::RepoError;
use crate::{bot_lists, bot_reports, bot_stats};

/// Oublie au plus `ACCESS_PURGE_BATCH_MAX` sessions, autant d'invitations et autant de liens de suivi ; rend leur nombre.
/// La session la plus récemment vue de chaque compte reste : `team::members` y lit sa dernière activité (G12).
pub async fn purge(pool: &PgPool, kept: Kept, now: Timestamp) -> Result<u64, RepoError> {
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
           SELECT t.token_hash FROM tracking_tokens t, (SELECT 'epoch'::timestamptz + $1 * interval '1 microsecond' AS at) cut
            WHERE t.revoked_at < cut.at
               OR (t.expires_at < cut.at
                   AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.conversation_id = t.conversation_id
                                     AND m.kind IN ('inbound', 'public_reply')
                                     AND m.created_at >= cut.at - $3::bigint * interval '1 second'))
            LIMIT $2)",
    )
    .bind(cutoff)
    .bind(limits::ACCESS_PURGE_BATCH_MAX)
    .bind(crate::tracking::validity()?)
    .execute(pool)
    .await?;
    Ok(sessions.rows_affected()
        + invitations.rows_affected()
        + links.rows_affected()
        + feedback(pool, kept.feedback(), now).await?
        + bot_lists::purge(pool, kept, now).await?
        + bot_reports::purge(pool, kept.report(), now).await?
        + bot_stats::purge(pool, now).await?)
}

/// Les avis trop vieux, par lots de `ACCESS_PURGE_BATCH_MAX`.
async fn feedback(pool: &PgPool, keep: Duration, now: Timestamp) -> Result<u64, RepoError> {
    let Ok(cutoff) = now.checked_sub(keep) else { return Ok(0) };
    let done = sqlx::query(
        "DELETE FROM article_feedback WHERE id IN (
           SELECT id FROM article_feedback
            WHERE created_at < 'epoch'::timestamptz + $1 * interval '1 microsecond' LIMIT $2)",
    )
    .bind(cutoff.as_unix_micros())
    .bind(limits::ACCESS_PURGE_BATCH_MAX)
    .execute(pool)
    .await?;
    Ok(done.rows_affected())
}
