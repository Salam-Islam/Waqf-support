//! Note interne (P1-T10, SPEC F-COLLAB-2). En une transaction, sous le verrou de la conversation : la décision
//! (`AddNote`, prise sur l'état lu sous ce verrou, donc jamais périmée), son événement et le message `internal_note`.
//! Aucune ligne d'outbox vers le contact (seulement les annonces `notify_agent` aux collègues nommés) : la base refuse d'ailleurs qu'une note soit autre chose que `delivery = 'none'`. Les collègues
//! nommés (`@nom`, P1-T10b) sont gardés avec elle, dans la même transaction : seulement ceux qui sont encore actifs et
//! peuvent traiter les demandes au moment d'écrire, jamais l'auteur lui-même ; chacun reçoit une annonce par email
//! (`notify_agent`, P1-T10c), qui ne porte que le numéro de la demande. Aucun email au contact.

use domain::audit::AuditActor;
use domain::authz::CanNote;
use domain::decide::{Command, State, decide};
use domain::note::NoteBody;
use domain::rights::Right;
use domain::{AgentId, ConversationId, Timestamp, Version, limits};
use sqlx::{PgConnection, PgPool};

use crate::agents::still_allowed;
use crate::conversation::{Change, Committed, RepoError, read, write_change};

/// Une note écrite : la décision enregistrée et les collègues qu'elle nomme, dans l'ordre du texte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Added {
    /// Version de la demande juste avant la note.
    pub before: Version,
    pub committed: Committed,
    pub mentioned: Vec<AgentId>,
}

/// `NotFound` : conversation inconnue ; `Denied` : l'auteur ne traite plus les demandes ; rien n'est écrit. `mentions` : au plus `NOTE_MENTIONS_MAX` sont gardées.
pub async fn add(
    pool: &PgPool,
    cap: CanNote,
    conversation: ConversationId,
    body: &NoteBody,
    mentions: &[AgentId],
    now: Timestamp,
) -> Result<Added, RepoError> {
    let author = cap.agent();
    let id = conversation.to_string();
    let mut tx = pool.begin().await?;
    still_allowed(&mut tx, author, Right::HandleConversations, now).await?;
    sqlx::query("SELECT 1 FROM conversations WHERE id = $1::uuid FOR UPDATE").bind(&id).execute(&mut *tx).await?;
    let current = read(&mut tx, &id).await?.ok_or(RepoError::NotFound)?;
    let expected = current.version();
    let decided = decide(&State::Opened(Box::new(current)), Command::AddNote { cap }, now)?;
    let change = Change { decided: &decided, now, outbox: &[], audit: None };
    let committed = write_change(&mut tx, change, AuditActor::Agent(author), expected).await?;
    let message: String = sqlx::query_scalar(
        "INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery, created_at)
         VALUES ($1::uuid, 'internal_note', $2::uuid, $3, 'none', 'epoch'::timestamptz + $4 * interval '1 microsecond')
         RETURNING id::text",
    )
    .bind(&id)
    .bind(author.to_string())
    .bind(body.as_str())
    .bind(now.as_unix_micros())
    .fetch_one(&mut *tx)
    .await?;
    let mut named: Vec<String> = Vec::new();
    for agent in mentions.iter().filter(|a| **a != author).map(AgentId::to_string) {
        if named.len() < limits::NOTE_MENTIONS_MAX && !named.contains(&agent) {
            named.push(agent);
        }
    }
    let kept: Vec<String> = sqlx::query_scalar(
        "INSERT INTO note_mentions (message_id, agent_id, conversation_id, created_at)
         SELECT $1::uuid, a.id, $2::uuid, 'epoch'::timestamptz + $4 * interval '1 microsecond'
         FROM unnest($3::uuid[]) WITH ORDINALITY AS n(id, at) JOIN agents a ON a.id = n.id
         WHERE a.disabled_at IS NULL AND a.role IN ('owner', 'admin', 'agent', 'kb_editor')
         ORDER BY n.at
         ON CONFLICT DO NOTHING RETURNING agent_id::text",
    )
    .bind(&message)
    .bind(&id)
    .bind(&named)
    .bind(now.as_unix_micros())
    .fetch_all(&mut *tx)
    .await?;
    // Une annonce par collègue nommé (P1-T10c), sans texte : le numéro de la demande seul.
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload)
         SELECT 'notify_agent', 'conversation_mentioned:' || $1 || ':' || a.id,
                jsonb_build_object('template', 'conversation_mentioned', 'agent_id', a.id::text, 'about', a.id::text,
                                   'at_us', $3::bigint, 'conversation', c.number)
         FROM unnest($2::uuid[]) AS a(id) JOIN agents g ON g.id = a.id AND NOT 'conversation_mentioned' = ANY(g.muted_notices)
         CROSS JOIN conversations c WHERE c.id = $4::uuid",
    )
    .bind(&message)
    .bind(&kept)
    .bind(now.as_unix_micros())
    .bind(&id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    // L'ordre du texte, pas celui que rend la base.
    let mentioned = named.iter().filter(|a| kept.contains(a)).filter_map(|a| AgentId::parse(a).ok()).collect();
    Ok(Added { before: expected, committed, mentioned })
}

/// L'agent `me` a ouvert la demande : ses mentions non lues y deviennent lues (P1-T10c), seulement celles des notes
/// `shown` (identifiants des messages que la page affiche) ; une note plus ancienne que la page, ou arrivée après sa
/// lecture, reste non lue. Celles des autres agents restent. Renvoie le nombre de mentions marquées.
pub async fn mark_seen(
    conn: &mut PgConnection,
    me: AgentId,
    conversation: ConversationId,
    shown: &[String],
    now: Timestamp,
) -> Result<u64, RepoError> {
    let done = sqlx::query(
        "UPDATE note_mentions SET seen_at = 'epoch'::timestamptz + $3 * interval '1 microsecond'
         WHERE agent_id = $1::uuid AND conversation_id = $2::uuid AND seen_at IS NULL
           AND message_id = ANY($4::uuid[])",
    )
    .bind(me.to_string())
    .bind(conversation.to_string())
    .bind(now.as_unix_micros())
    .bind(shown)
    .execute(conn)
    .await?;
    Ok(done.rows_affected())
}
