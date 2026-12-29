//! Revues du bot (P5-T8b3b, BOT §13, migration 0160) : dites faites par qui le modifie (`CanEditBot`, D10), lues par qui le suit (D8).

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry};
use domain::authz::{CanEditBot, CanFollowBot};
use domain::bot::review::ReviewEvery;
use domain::{Timestamp, limits};
use sqlx::{Connection, PgConnection};

use crate::audit;
use crate::bot_reports::ReportError;
use crate::conversation::RepoError;

/// Verrou consultatif (transactionnel) : une seule revue s'écrit à la fois, la seconde voit la première.
const REVIEW_LOCK: i64 = 0x7773_7265_7675; // « wsrevu » en ASCII

/// L'intervalle réglé, sinon celui proposé.
pub async fn every(conn: &mut PgConnection) -> Result<ReviewEvery, RepoError> {
    let days: Option<i32> = sqlx::query_scalar("SELECT bot_review_days FROM service_settings").fetch_one(conn).await?;
    let Some(days) = days else { return Ok(ReviewEvery::default()) };
    u32::try_from(days).ok().and_then(|days| ReviewEvery::from_days(days).ok()).ok_or(RepoError::Corrupt)
}

/// La dernière revue : quand, et par qui.
pub async fn last(conn: &mut PgConnection, _cap: &CanFollowBot) -> Result<Option<(Timestamp, String)>, RepoError> {
    let last: Option<(i64, String)> = sqlx::query_as(
        "SELECT (extract(epoch FROM r.reviewed_at) * 1000000)::bigint, a.display_name
         FROM bot_reviews r JOIN agents a ON a.id = r.reviewer_id ORDER BY r.reviewed_at DESC LIMIT 1",
    )
    .fetch_optional(conn)
    .await?;
    last.map(|(at, by)| Ok((Timestamp::from_unix_micros(at).map_err(|_| RepoError::Corrupt)?, by))).transpose()
}

/// La première mise en ligne : sans revue, le délai se compte de là.
pub async fn first_online(conn: &mut PgConnection, _cap: &CanFollowBot) -> Result<Option<Timestamp>, RepoError> {
    let first: Option<i64> =
        sqlx::query_scalar("SELECT (extract(epoch FROM min(created_at)) * 1000000)::bigint FROM bot_versions")
            .fetch_one(conn)
            .await?;
    first.map(Timestamp::from_unix_micros).transpose().map_err(|_| RepoError::Corrupt)
}

/// Enregistre une revue (`bot.review.done`). Une autre vient d'être faite (double clic, collègue) : elle suffit.
pub async fn done(conn: &mut PgConnection, cap: &CanEditBot, now: Timestamp) -> Result<(), ReportError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SET LOCAL lock_timeout = '2s'").execute(&mut *tx).await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(REVIEW_LOCK).execute(&mut *tx).await?;
    let new = sqlx::query(
        "INSERT INTO bot_reviews (reviewer_id, reviewed_at)
         SELECT $1::uuid, t.now FROM (SELECT 'epoch'::timestamptz + $2 * interval '1 microsecond' AS now) AS t
         WHERE NOT EXISTS (SELECT FROM bot_reviews WHERE reviewed_at > t.now - $3 * interval '1 second')",
    )
    .bind(cap.agent().to_string())
    .bind(now.as_unix_micros())
    .bind(i64::try_from(limits::BOT_REVIEW_ONCE.as_secs()).unwrap_or(i64::MAX))
    .execute(&mut *tx)
    .await?;
    if new.rows_affected() == 1 {
        let action = AuditCode::from_static("bot.review.done")?;
        let actor = AuditActor::Agent(cap.agent());
        let entry = AuditEntry { actor, action, target: None, ip_hash: None, details: AuditDetails::new() };
        audit::append(&mut tx, &entry).await?;
    }
    tx.commit().await?;
    Ok(())
}
