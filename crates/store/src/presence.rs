//! Présence sur une demande (P1-T11c, SPEC F-COLLAB-4) : battement d'une page ouverte et lecture des autres agents
//! présents. Purement informative : la sécurité contre deux réponses vient du verrou optimiste (`version`). Les heures
//! viennent de l'horloge injectée (`now`), jamais de celle de la base.

use domain::presence::{PresenceKind, expires_at};
use domain::{AgentId, ConversationId, Timestamp, limits};
use sqlx::PgPool;

use crate::conversation::RepoError;

/// Un autre agent présent sur la demande (nom affiché tel qu'en base : à neutraliser avant affichage).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Present {
    pub agent: AgentId,
    pub name: String,
    pub kind: PresenceKind,
}

/// Battement de `agent` sur `conversation` à `now` : sa présence vaut jusqu'à `now + PRESENCE_TTL` et remplace la
/// précédente. Efface au passage au plus `PRESENCE_PURGE_MAX` présences expirées, sur toutes les demandes (l'échéance est
/// revérifiée sur la ligne effacée : un battement concurrent qui vient de la renouveler la garde).
pub async fn beat(
    pool: &PgPool,
    conversation: ConversationId,
    agent: AgentId,
    kind: PresenceKind,
    now: Timestamp,
) -> Result<(), RepoError> {
    let until = expires_at(now).map_err(|_| RepoError::Corrupt)?;
    sqlx::query(
        "INSERT INTO presence (conversation_id, agent_id, kind, expires_at)
         VALUES ($1::uuid, $2::uuid, $3::presence_kind, 'epoch'::timestamptz + $4::bigint * interval '1 microsecond')
         ON CONFLICT (conversation_id, agent_id) DO UPDATE SET kind = EXCLUDED.kind, expires_at = EXCLUDED.expires_at",
    )
    .bind(conversation.as_uuid().to_string())
    .bind(agent.as_uuid().to_string())
    .bind(kind.as_str())
    .bind(until.as_unix_micros())
    .execute(pool)
    .await?;
    sqlx::query(
        "DELETE FROM presence WHERE (conversation_id, agent_id) IN
           (SELECT conversation_id, agent_id FROM presence
            WHERE expires_at <= 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' LIMIT $2)
         AND expires_at <= 'epoch'::timestamptz + $1::bigint * interval '1 microsecond'",
    )
    .bind(now.as_unix_micros())
    .bind(i64::from(limits::PRESENCE_PURGE_MAX))
    .execute(pool)
    .await?;
    Ok(())
}

/// Les autres agents actifs présents sur `conversation` à `now` : ceux qui écrivent d'abord, puis par nom ; au plus
/// `PRESENCE_SHOWN_MAX`.
pub async fn others(
    pool: &PgPool,
    conversation: ConversationId,
    me: AgentId,
    now: Timestamp,
) -> Result<Vec<Present>, RepoError> {
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT a.id::text, a.display_name, p.kind::text FROM presence p JOIN agents a ON a.id = p.agent_id
         WHERE p.conversation_id = $1::uuid AND p.agent_id <> $2::uuid AND a.disabled_at IS NULL
           AND p.expires_at > 'epoch'::timestamptz + $3::bigint * interval '1 microsecond'
         ORDER BY p.kind = 'composing' DESC, a.display_name, a.id LIMIT $4",
    )
    .bind(conversation.as_uuid().to_string())
    .bind(me.as_uuid().to_string())
    .bind(now.as_unix_micros())
    .bind(i64::from(limits::PRESENCE_SHOWN_MAX))
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|(agent, name, kind)| {
            let agent = AgentId::parse(&agent).map_err(|_| RepoError::Corrupt)?;
            Ok(Present { agent, name, kind: PresenceKind::parse(&kind).ok_or(RepoError::Corrupt)? })
        })
        .collect()
}
