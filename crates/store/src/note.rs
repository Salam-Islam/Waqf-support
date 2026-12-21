//! Note interne (P1-T10, SPEC F-COLLAB-2). En une transaction, sous le verrou de la conversation : la décision
//! (`AddNote`, prise sur l'état lu sous ce verrou, donc jamais périmée), son événement et le message `internal_note`.
//! Aucune ligne d'outbox : la base refuse d'ailleurs qu'une note soit autre chose que `delivery = 'none'`.

use domain::audit::AuditActor;
use domain::authz::CanNote;
use domain::decide::{Command, State, decide};
use domain::note::NoteBody;
use domain::{ConversationId, Timestamp};
use sqlx::PgPool;

use crate::conversation::{Change, Committed, RepoError, read, write_change};

/// `NotFound` : conversation inconnue, rien n'est écrit.
pub async fn add(
    pool: &PgPool,
    cap: CanNote,
    conversation: ConversationId,
    body: &NoteBody,
    now: Timestamp,
) -> Result<Committed, RepoError> {
    let author = cap.agent();
    let id = conversation.to_string();
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT 1 FROM conversations WHERE id = $1::uuid FOR UPDATE").bind(&id).execute(&mut *tx).await?;
    let current = read(&mut tx, &id).await?.ok_or(RepoError::NotFound)?;
    let expected = current.version();
    let decided = decide(&State::Opened(Box::new(current)), Command::AddNote { cap }, now)?;
    let change = Change { decided: &decided, now, outbox: &[], audit: None };
    let committed = write_change(&mut tx, change, AuditActor::Agent(author), expected).await?;
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery, created_at)
         VALUES ($1::uuid, 'internal_note', $2::uuid, $3, 'none', 'epoch'::timestamptz + $4 * interval '1 microsecond')",
    )
    .bind(&id)
    .bind(author.to_string())
    .bind(body.as_str())
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(committed)
}
