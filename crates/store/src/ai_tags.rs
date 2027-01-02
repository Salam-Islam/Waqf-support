//! Étiquette que l'IA propose à l'arrivée d'une demande (P6-T4a, F-COLLAB-7, migration 0219). La tâche de fond prend chaque nouvelle
//! demande une fois (`claim`) et note au plus une étiquette du catalogue (`finish`). Rien ici n'en pose une : un agent l'ajoute, ou
//! l'écarte (`dismiss`).

use std::fmt;

use domain::ai_run::Usage;
use domain::authz::CanAssign;
use domain::{ConversationId, TagId, Timestamp, limits};
use sqlx::{PgConnection, PgPool};

use crate::ai_runs::{Plan, known};
use crate::conversation::RepoError;

/// Une demande à lire. Pas de `Debug` dérivé : elle porte le message et l'identité du contact, à masquer avant tout appel.
pub struct Job {
    pub conversation: ConversationId,
    /// L'objet, puis le premier message reçu. Un objet trop long est laissé : le couper montrerait le début d'un nom que le
    /// masquage ne reconnaît qu'entier.
    pub text: String,
    pub names: Vec<String>,
    pub addresses: Vec<String>,
}

impl fmt::Debug for Job {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Job({}, {} octets)", self.conversation, self.text.len())
    }
}

fn secs(age: std::time::Duration) -> Result<i64, RepoError> {
    i64::try_from(age.as_secs()).map_err(|_| RepoError::Corrupt)
}

/// Prend la plus ancienne demande arrivée depuis moins de `AI_TAG_MAX_AGE`, encore en cours, écrite par une personne, et que ni
/// l'IA ni une étiquette n'a encore classée. La demande d'abord, sa personne ensuite : l'ordre des verrous de l'effacement et de la
/// fusion, qui la gardent pour le passage suivant. Sans étiquette au catalogue, il n'y a rien à lire.
pub async fn claim(conn: &mut PgConnection, plan: Plan<'_>, now: Timestamp) -> Result<Option<Job>, RepoError> {
    let row: Option<(String, String, Option<String>, String)> = sqlx::query_as(
        "WITH next AS (
           SELECT c.id, c.channel, c.subject, m.id AS message_id, coalesce(m.body_new_text, m.body_text) AS body
           FROM conversations c JOIN contacts p ON p.id = c.contact_id AND p.erased_at IS NULL
           CROSS JOIN LATERAL (SELECT f.* FROM messages f WHERE f.conversation_id = c.id AND f.kind = 'inbound'
                               ORDER BY f.created_at, f.id LIMIT 1) m
           WHERE c.created_at > 'epoch'::timestamptz + $1 * interval '1 microsecond' - $7 * interval '1 second'
             AND c.status NOT IN ('resolved', 'closed', 'spam')
             AND NOT EXISTS (SELECT 1 FROM ai_tags a WHERE a.conversation_id = c.id)
             AND NOT EXISTS (SELECT 1 FROM conversation_tags t WHERE t.conversation_id = c.id)
             AND NOT EXISTS (SELECT 1 FROM email_meta e WHERE e.message_id_pk = m.id AND e.category <> 'human')
             AND NOT EXISTS (SELECT 1 FROM contacts w WHERE w.id = m.author_contact_id AND w.erased_at IS NOT NULL)
             AND EXISTS (SELECT 1 FROM tags WHERE archived_at IS NULL)
           ORDER BY c.created_at, c.id LIMIT 1 FOR KEY SHARE OF c SKIP LOCKED),
         taken AS (
           INSERT INTO ai_tags (conversation_id, message_id, started_at, model, rules_version, calls, input_used, output_used)
           SELECT id, message_id, 'epoch'::timestamptz + $1 * interval '1 microsecond', $2, $3, $4, $5, $6 FROM next
           ON CONFLICT (conversation_id) DO NOTHING RETURNING conversation_id)
         SELECT n.id::text, n.message_id::text, CASE WHEN n.channel = 'email' THEN nullif(btrim(n.subject), '') END, n.body
         FROM next n JOIN taken t ON t.conversation_id = n.id",
    )
    .bind(now.as_unix_micros())
    .bind(plan.model)
    .bind(i64::from(plan.rules_version))
    .bind(i64::from(plan.worst.calls))
    .bind(i64::from(plan.worst.input_tokens))
    .bind(i64::from(plan.worst.output_tokens))
    .bind(secs(limits::AI_TAG_MAX_AGE)?)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((id, message, subject, body)) = row else { return Ok(None) };
    let (names, addresses) = known(conn, &message).await?;
    let conversation = ConversationId::parse(&id).map_err(|_| RepoError::Corrupt)?;
    let text = match subject.filter(|subject| subject.chars().count() <= limits::AI_SUBJECT_MAX_CHARS) {
        Some(subject) => format!("Objet : {subject}\n\n{body}"),
        None => body,
    };
    Ok(Some(Job { conversation, text, names, addresses }))
}

/// Note l'étiquette proposée, ou qu'il n'y en a pas, et la dépense réelle. Faux : la personne a été effacée entre-temps.
pub async fn finish(
    conn: &mut PgConnection,
    conversation: ConversationId,
    tag: Option<TagId>,
    used: Usage,
    now: Timestamp,
) -> Result<bool, RepoError> {
    let noted: Option<String> = sqlx::query_scalar(
        "WITH done AS (
           UPDATE ai_tags SET finished_at = greatest('epoch'::timestamptz + $2 * interval '1 microsecond', started_at),
                              tag_id = $3::uuid, calls = $4, input_used = $5, output_used = $6
           WHERE conversation_id = $1::uuid AND finished_at IS NULL RETURNING conversation_id, tag_id)
         SELECT coalesce(CASE WHEN tag_id IS NOT NULL THEN pg_notify('conv_changed', conversation_id::text)::text END, '') FROM done",
    )
    .bind(conversation.to_string())
    .bind(now.as_unix_micros())
    .bind(tag.map(|tag| tag.as_uuid().to_string()))
    .bind(i64::from(used.calls))
    .bind(i64::from(used.input_tokens))
    .bind(i64::from(used.output_tokens))
    .fetch_optional(conn)
    .await?;
    Ok(noted.is_some())
}

/// La lecture est-elle toujours voulue ? Non si l'IA ou cette fonction vient d'être éteinte, ou la personne effacée.
pub async fn wanted(conn: &mut PgConnection, conversation: ConversationId) -> Result<bool, RepoError> {
    let wanted = sqlx::query_scalar(
        "SELECT ai_on AND 'tags:server' = ANY (ai_uses)
                AND EXISTS (SELECT 1 FROM ai_tags WHERE conversation_id = $1::uuid AND finished_at IS NULL) FROM service_settings",
    );
    Ok(wanted.bind(conversation.to_string()).fetch_one(conn).await?)
}

/// Une lecture commencée et pas finie n'a plus personne pour la finir : rien n'est proposé, et sa dépense au pire reste comptée.
pub async fn interrupt(conn: &mut PgConnection, now: Timestamp) -> Result<u64, RepoError> {
    let cut = sqlx::query(
        "UPDATE ai_tags SET finished_at = greatest('epoch'::timestamptz + $1 * interval '1 microsecond', started_at) WHERE finished_at IS NULL",
    );
    Ok(cut.bind(now.as_unix_micros()).execute(conn).await?.rows_affected())
}

/// L'étiquette proposée pour cette demande, tant que personne ne l'a écartée, qu'aucune n'a été posée, et qu'elle est au catalogue.
pub async fn proposed(
    conn: &mut PgConnection,
    _cap: &CanAssign,
    conversation: ConversationId,
) -> Result<Option<TagId>, RepoError> {
    let tag: Option<String> = sqlx::query_scalar(
        "SELECT a.tag_id::text FROM ai_tags a JOIN tags t ON t.id = a.tag_id AND t.archived_at IS NULL
         WHERE a.conversation_id = $1::uuid AND a.dismissed_at IS NULL
           AND NOT EXISTS (SELECT 1 FROM conversation_events e WHERE e.conversation_id = a.conversation_id AND e.type = 'Tagged')",
    )
    .bind(conversation.to_string())
    .fetch_optional(conn)
    .await?;
    tag.map(|tag| TagId::parse(&tag)).transpose().map_err(|_| RepoError::Corrupt)
}

/// Écarte la proposition `tag`, pour toute l'équipe. Faux : il n'y en a pas, ou plus.
pub async fn dismiss(
    conn: &mut PgConnection,
    cap: &CanAssign,
    conversation: ConversationId,
    tag: TagId,
    now: Timestamp,
) -> Result<bool, RepoError> {
    let gone: Option<String> = sqlx::query_scalar(
        "WITH gone AS (
           UPDATE ai_tags SET dismissed_at = 'epoch'::timestamptz + $3 * interval '1 microsecond', dismissed_by = $4::uuid
           WHERE conversation_id = $1::uuid AND tag_id = $2::uuid AND dismissed_at IS NULL RETURNING conversation_id)
         SELECT pg_notify('conv_changed', conversation_id::text)::text FROM gone",
    )
    .bind(conversation.to_string())
    .bind(tag.as_uuid().to_string())
    .bind(now.as_unix_micros())
    .bind(cap.agent().to_string())
    .fetch_optional(conn)
    .await?;
    Ok(gone.is_some())
}

/// Oublie les lectures d'il y a plus de `DRAFT_KEEP`, comme les autres textes de l'IA ; rend leur nombre. La demande est alors trop
/// vieille pour être relue.
pub async fn purge(pool: &PgPool, now: Timestamp) -> Result<u64, RepoError> {
    let deleted = sqlx::query(
        "DELETE FROM ai_tags WHERE conversation_id IN (
           SELECT conversation_id FROM ai_tags
            WHERE started_at < 'epoch'::timestamptz + $1 * interval '1 microsecond' - $2 * interval '1 second' LIMIT $3)",
    )
    .bind(now.as_unix_micros())
    .bind(secs(limits::DRAFT_KEEP)?)
    .bind(limits::DRAFT_PURGE_BATCH_MAX)
    .execute(pool)
    .await?;
    Ok(deleted.rows_affected())
}
