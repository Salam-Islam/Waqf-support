//! Dépense des phrases de « Demander » lues par le modèle (P1-T25b, migration 0208) : le pire au départ, puis le réel. La phrase, la
//! personne et l'ordre choisi ne sont jamais écrits.

use domain::ai_run::Usage;
use domain::authz::CanReply;
use domain::{ConversationId, Locale, Timestamp, limits};
use sqlx::{PgConnection, PgPool};

use crate::conversation::RepoError;

/// Une lecture commencée.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reading(String);

/// Note la dépense au pire, avant l'appel : une lecture coupée reste comptée.
pub async fn start(conn: &mut PgConnection, model: &str, worst: Usage, now: Timestamp) -> Result<Reading, RepoError> {
    let id = sqlx::query_scalar(
        "INSERT INTO ai_orders (started_at, model, calls, input_used, output_used)
         VALUES ('epoch'::timestamptz + $1 * interval '1 microsecond', $2, $3, $4, $5) RETURNING id::text",
    )
    .bind(now.as_unix_micros())
    .bind(model)
    .bind(i64::from(worst.calls))
    .bind(i64::from(worst.input_tokens))
    .bind(i64::from(worst.output_tokens))
    .fetch_one(conn)
    .await?;
    Ok(Reading(id))
}

/// Remplace le pire par la dépense réelle.
pub async fn settle(conn: &mut PgConnection, reading: &Reading, used: Usage) -> Result<(), RepoError> {
    sqlx::query("UPDATE ai_orders SET calls = $2, input_used = $3, output_used = $4 WHERE id = $1::uuid")
        .bind(&reading.0)
        .bind(i64::from(used.calls))
        .bind(i64::from(used.input_tokens))
        .bind(i64::from(used.output_tokens))
        .execute(conn)
        .await?;
    Ok(())
}

/// Langue d'une réponse dictée : celle de la demande, sinon celle de l'organisation ; `None` : demande absente, close ou indésirable.
pub async fn language(
    conn: &mut PgConnection,
    _cap: &CanReply,
    conversation: ConversationId,
) -> Result<Option<Locale>, RepoError> {
    let lang: Option<String> = sqlx::query_scalar(
        "SELECT coalesce(c.language, t.responses_unknown_lang) FROM conversations c CROSS JOIN team_settings t
         WHERE c.id = $1::uuid AND c.status NOT IN ('closed', 'spam')",
    )
    .bind(conversation.to_string())
    .fetch_optional(conn)
    .await?;
    lang.map(|lang| Locale::parse(&lang)).transpose().map_err(|_| RepoError::Corrupt)
}

/// Oublie les lectures d'il y a plus de `AI_ORDERS_KEEP`, rend leur nombre.
pub async fn purge(pool: &PgPool, now: Timestamp) -> Result<u64, RepoError> {
    let keep = i64::try_from(limits::AI_ORDERS_KEEP.as_secs()).map_err(|_| RepoError::Corrupt)?;
    let deleted = sqlx::query(
        "DELETE FROM ai_orders WHERE id IN (
           SELECT id FROM ai_orders WHERE started_at < 'epoch'::timestamptz + $1 * interval '1 microsecond' - $2 * interval '1 second' LIMIT $3)",
    )
    .bind(now.as_unix_micros())
    .bind(keep)
    .bind(limits::DRAFT_PURGE_BATCH_MAX)
    .execute(pool)
    .await?;
    Ok(deleted.rows_affected())
}
