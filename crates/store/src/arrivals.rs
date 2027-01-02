//! Nouvelles demandes à annoncer dans le navigateur d'un agent (P2-T12g, SPEC F-NOTIF-3) : des numéros, rien d'autre.

use domain::timestamp::Timestamp;
use domain::{AgentId, ConversationNumber, limits};
use sqlx::PgPool;

use crate::conversation::RepoError;

/// Demandes ouvertes depuis moins de `ARRIVALS_WINDOW`, libres ou données à `agent`, de la plus récente à la plus ancienne :
/// écrites par une personne (email ou formulaire), et pas encore traitées. Rien pour un lecteur ou un compte désactivé, ni
/// pendant les heures calmes de l'agent, à l'heure de son fuseau (même règle que `notices::claim`). `pg_timezone_names` se lit sur
/// le disque (13 ms mesurées) : seulement s'il y a une demande à dire.
pub async fn recent(pool: &PgPool, agent: AgentId, now: Timestamp) -> Result<Vec<ConversationNumber>, RepoError> {
    let window = i64::try_from(limits::ARRIVALS_WINDOW.as_micros()).map_err(|_| RepoError::Corrupt)?;
    let numbers: Vec<i64> = sqlx::query_scalar(
        "WITH found AS MATERIALIZED (
         SELECT c.number, c.created_at, a.quiet_from, a.quiet_until, a.quiet_zone FROM conversations c
         JOIN agents a ON a.id = $1::uuid AND a.disabled_at IS NULL AND a.role <> 'viewer'
         WHERE c.created_at > 'epoch'::timestamptz + ($2::bigint - $3::bigint) * interval '1 microsecond'
           AND c.status = 'open' AND (c.assignee_id IS NULL OR c.assignee_id = a.id)
           AND EXISTS (SELECT 1 FROM messages m LEFT JOIN email_meta e ON e.message_id_pk = m.id
                       WHERE m.conversation_id = c.id AND m.kind = 'inbound' AND (e.category IS NULL OR e.category = 'human'))
         ORDER BY c.created_at DESC, c.number DESC LIMIT $4)
         SELECT number FROM found
         WHERE NOT CASE WHEN quiet_zone IS NULL THEN false
               WHEN quiet_zone IN (SELECT name FROM pg_timezone_names)
               THEN ((('epoch'::timestamptz + $2::bigint * interval '1 microsecond') AT TIME ZONE quiet_zone)::time - quiet_from)::time
                    < (quiet_until - quiet_from)::time ELSE false END
         ORDER BY created_at DESC, number DESC",
    )
    .bind(agent.to_string())
    .bind(now.as_unix_micros())
    .bind(window)
    .bind(i64::from(limits::ARRIVALS_MAX))
    .fetch_all(pool)
    .await?;
    let number = |n| u64::try_from(n).ok().and_then(|n| ConversationNumber::new(n).ok()).ok_or(RepoError::Corrupt);
    numbers.into_iter().map(number).collect()
}
