//! Brouillons d'une réponse (P1-T12f, SPEC F-COLLAB-5) : un par agent et par demande. Le texte reste privé à son
//! auteur (la capacité `CanReply` désigne l'agent) ; il est effacé quand la réponse part en file
//! (`reply::queue_public_reply`, même transaction) et oublié après `DRAFT_KEEP`, comme la trace de cet envoi.

use domain::authz::CanReply;
use domain::reply::ReplyBody;
use domain::{AgentId, ConversationId, Timestamp, Version, limits};
use sqlx::{PgConnection, PgPool};

use crate::conversation::RepoError;

/// Brouillon relu : texte, version de la demande vue par l'agent, dernier enregistrement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub body: String,
    pub base_version: Version,
    pub updated_at: Timestamp,
}

/// Issue d'un enregistrement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Saved {
    /// Enregistré, à cet instant (`Draft::updated_at`).
    Written(Timestamp),
    /// Effacé, ou rien à effacer (`clear`).
    Cleared,
    /// Ignoré : la réponse est partie depuis la version vue par l'agent.
    Superseded,
    /// Refusé : ce brouillon, que l'onglet ne connaît pas, a été écrit ailleurs depuis.
    Newer(Draft),
}

/// Enregistre (ou remplace) le brouillon de l'agent. `NotFound` si la demande n'existe pas : rien n'est écrit. `seen` est
/// l'instant du dernier brouillon que l'onglet connaît (`Draft::updated_at`) : un vieil onglet, ou un enregistrement
/// arrivé dans le désordre, ne remplace pas un texte écrit ailleurs depuis. Le même texte est accepté sans condition.
/// L'instant enregistré avance toujours, même si l'horloge recule : il désigne un seul texte.
pub async fn save(
    pool: &PgPool,
    cap: &CanReply,
    conversation: ConversationId,
    body: &ReplyBody,
    base: Version,
    seen: Option<Timestamp>,
    now: Timestamp,
) -> Result<Saved, RepoError> {
    let base = i64::try_from(base.get()).map_err(|_| RepoError::Corrupt)?;
    let mut tx = pool.begin().await?;
    // La demande avant le brouillon, comme l'envoi (`sent`) : la clé étrangère la verrouillerait de toute façon, mais
    // après la ligne, et un envoi du même agent au même moment finirait en interblocage.
    let exists: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM conversations WHERE id = $1::uuid FOR KEY SHARE")
        .bind(conversation.to_string())
        .fetch_optional(&mut *tx)
        .await?;
    if exists.is_none() {
        return Err(RepoError::NotFound);
    }
    let written: Option<(i64,)> = sqlx::query_as(
        "INSERT INTO drafts (conversation_id, agent_id, body, base_version, updated_at)
         VALUES ($1::uuid, $2::uuid, $3, $4, 'epoch'::timestamptz + $5 * interval '1 microsecond')
         ON CONFLICT (conversation_id, agent_id)
         DO UPDATE SET body = EXCLUDED.body, base_version = EXCLUDED.base_version,
                       updated_at = greatest(EXCLUDED.updated_at, drafts.updated_at + interval '1 microsecond')
         WHERE CASE WHEN drafts.body IS NULL THEN drafts.base_version <= EXCLUDED.base_version
                    ELSE drafts.body = EXCLUDED.body
                      OR drafts.updated_at IS NOT DISTINCT FROM 'epoch'::timestamptz + $6 * interval '1 microsecond' END
         RETURNING (extract(epoch FROM updated_at) * 1000000)::bigint",
    )
    .bind(conversation.to_string())
    .bind(cap.agent().to_string())
    .bind(body.as_str())
    .bind(base)
    .bind(now.as_unix_micros())
    .bind(seen.map(|at| at.as_unix_micros()))
    .fetch_optional(&mut *tx)
    .await?;
    let saved = match written {
        Some((at,)) => Saved::Written(Timestamp::from_unix_micros(at).map_err(|_| RepoError::Corrupt)?),
        None => read(&mut tx, cap, conversation).await?.map_or(Saved::Superseded, Saved::Newer),
    };
    tx.commit().await?;
    Ok(saved)
}

/// Le brouillon de l'agent sur cette demande, s'il en a un.
pub async fn read(
    conn: &mut PgConnection,
    cap: &CanReply,
    conversation: ConversationId,
) -> Result<Option<Draft>, RepoError> {
    let row: Option<(String, i64, i64)> = sqlx::query_as(
        "SELECT body, base_version, (extract(epoch FROM updated_at) * 1000000)::bigint
           FROM drafts WHERE conversation_id = $1::uuid AND agent_id = $2::uuid AND body IS NOT NULL",
    )
    .bind(conversation.to_string())
    .bind(cap.agent().to_string())
    .fetch_optional(conn)
    .await?;
    let Some((body, base, at)) = row else { return Ok(None) };
    let base = u64::try_from(base).ok().and_then(|v| Version::new(v).ok()).ok_or(RepoError::Corrupt)?;
    let updated_at = Timestamp::from_unix_micros(at).map_err(|_| RepoError::Corrupt)?;
    Ok(Some(Draft { body, base_version: base, updated_at }))
}

/// Efface le brouillon de l'agent (texte vidé), seulement s'il est celui que l'onglet connaît (`seen`, comme `save`).
/// Sans brouillon, rien ne change.
pub async fn clear(
    pool: &PgPool,
    cap: &CanReply,
    conversation: ConversationId,
    seen: Option<Timestamp>,
) -> Result<Saved, RepoError> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "DELETE FROM drafts WHERE conversation_id = $1::uuid AND agent_id = $2::uuid AND body IS NOT NULL
           AND updated_at = 'epoch'::timestamptz + $3 * interval '1 microsecond'",
    )
    .bind(conversation.to_string())
    .bind(cap.agent().to_string())
    .bind(seen.map(|at| at.as_unix_micros()))
    .execute(&mut *tx)
    .await?;
    let left = read(&mut tx, cap, conversation).await?;
    tx.commit().await?;
    Ok(left.map_or(Saved::Cleared, Saved::Newer))
}

/// Réponse mise en file (dans sa transaction) : le texte de l'auteur est effacé, la ligne garde la version écrite.
pub(crate) async fn sent(
    conn: &mut PgConnection,
    author: AgentId,
    conversation: ConversationId,
    version: Version,
    now: Timestamp,
) -> Result<(), RepoError> {
    let version = i64::try_from(version.get()).map_err(|_| RepoError::Corrupt)?;
    sqlx::query(
        "INSERT INTO drafts (conversation_id, agent_id, body, base_version, updated_at)
         VALUES ($1::uuid, $2::uuid, NULL, $3, 'epoch'::timestamptz + $4 * interval '1 microsecond')
         ON CONFLICT (conversation_id, agent_id)
         DO UPDATE SET body = NULL, base_version = EXCLUDED.base_version,
                       updated_at = greatest(drafts.updated_at, EXCLUDED.updated_at)",
    )
    .bind(conversation.to_string())
    .bind(author.to_string())
    .bind(version)
    .bind(now.as_unix_micros())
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
            ORDER BY updated_at LIMIT $3)
           AND updated_at < 'epoch'::timestamptz + $1 * interval '1 microsecond' - $2 * interval '1 second'",
    )
    .bind(now.as_unix_micros())
    .bind(keep)
    .bind(limits::DRAFT_PURGE_BATCH_MAX)
    .execute(pool)
    .await?;
    Ok(deleted.rows_affected())
}
