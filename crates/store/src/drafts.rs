//! Brouillons d'une réponse (P1-T12f, SPEC F-COLLAB-5) : un par agent et par demande. Le texte reste privé à son
//! auteur (la capacité `CanReply` désigne l'agent) ; il est effacé quand la réponse part en file
//! (`reply::queue_public_reply`, même transaction) et oublié après `DRAFT_KEEP`.

use domain::authz::CanReply;
use domain::reply::ReplyBody;
use domain::{ConversationId, Timestamp, Version, limits};
use sqlx::{PgConnection, PgPool};

use crate::conversation::RepoError;

/// Brouillon relu : texte, version de la demande vue par l'agent, dernier enregistrement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub body: String,
    pub base_version: Version,
    pub updated_at: Timestamp,
}

/// Enregistre (ou remplace) le brouillon de l'agent. `NotFound` si la demande n'existe pas : rien n'est écrit.
pub async fn save(
    pool: &PgPool,
    cap: &CanReply,
    conversation: ConversationId,
    body: &ReplyBody,
    base: Version,
    now: Timestamp,
) -> Result<(), RepoError> {
    let base = i64::try_from(base.get()).map_err(|_| RepoError::Corrupt)?;
    let written = sqlx::query(
        "INSERT INTO drafts (conversation_id, agent_id, body, base_version, updated_at)
         SELECT c.id, $2::uuid, $3, $4, 'epoch'::timestamptz + $5 * interval '1 microsecond'
           FROM conversations c WHERE c.id = $1::uuid
         ON CONFLICT (conversation_id, agent_id)
         DO UPDATE SET body = EXCLUDED.body, base_version = EXCLUDED.base_version, updated_at = EXCLUDED.updated_at",
    )
    .bind(conversation.to_string())
    .bind(cap.agent().to_string())
    .bind(body.as_str())
    .bind(base)
    .bind(now.as_unix_micros())
    .execute(pool)
    .await?;
    if written.rows_affected() == 0 { Err(RepoError::NotFound) } else { Ok(()) }
}

/// Le brouillon de l'agent sur cette demande, s'il en a un.
pub async fn read(pool: &PgPool, cap: &CanReply, conversation: ConversationId) -> Result<Option<Draft>, RepoError> {
    let row: Option<(String, i64, i64)> = sqlx::query_as(
        "SELECT body, base_version, (extract(epoch FROM updated_at) * 1000000)::bigint
           FROM drafts WHERE conversation_id = $1::uuid AND agent_id = $2::uuid",
    )
    .bind(conversation.to_string())
    .bind(cap.agent().to_string())
    .fetch_optional(pool)
    .await?;
    let Some((body, base, at)) = row else { return Ok(None) };
    let base = u64::try_from(base).ok().and_then(|v| Version::new(v).ok()).ok_or(RepoError::Corrupt)?;
    let updated_at = Timestamp::from_unix_micros(at).map_err(|_| RepoError::Corrupt)?;
    Ok(Some(Draft { body, base_version: base, updated_at }))
}

/// Efface le brouillon de l'agent (texte vidé). Sans brouillon, rien ne change.
pub async fn clear(pool: &PgPool, cap: &CanReply, conversation: ConversationId) -> Result<(), RepoError> {
    let mut conn = pool.acquire().await?;
    clear_in(&mut conn, &cap.agent().to_string(), &conversation.to_string()).await
}

/// Effacement dans une transaction déjà ouverte (la mise en file d'une réponse).
pub(crate) async fn clear_in(conn: &mut PgConnection, agent: &str, conversation: &str) -> Result<(), RepoError> {
    sqlx::query("DELETE FROM drafts WHERE conversation_id = $1::uuid AND agent_id = $2::uuid")
        .bind(conversation)
        .bind(agent)
        .execute(conn)
        .await?;
    Ok(())
}

/// Oublie au plus `DRAFT_PURGE_BATCH_MAX` brouillons non enregistrés depuis plus de `DRAFT_KEEP` ; rend leur nombre.
pub async fn purge(pool: &PgPool, now: Timestamp) -> Result<u64, RepoError> {
    let keep = i64::try_from(limits::DRAFT_KEEP.as_secs()).map_err(|_| RepoError::Corrupt)?;
    let deleted = sqlx::query(
        "DELETE FROM drafts WHERE (conversation_id, agent_id) IN (
           SELECT conversation_id, agent_id FROM drafts
            WHERE updated_at < 'epoch'::timestamptz + $1 * interval '1 microsecond' - $2 * interval '1 second'
            ORDER BY updated_at LIMIT $3)",
    )
    .bind(now.as_unix_micros())
    .bind(keep)
    .bind(limits::DRAFT_PURGE_BATCH_MAX)
    .execute(pool)
    .await?;
    Ok(deleted.rows_affected())
}
