//! Réponse publique mise en file (P1-T9a, EMAIL §4). En une transaction : la décision (`write_change` : verrou, version,
//! événement), l'effet `send_email` de l'outbox et le message `public_reply` en file. Le destinataire n'est pas choisi
//! ici, seulement vérifié : un email du contact de la conversation, qui ne rebondit pas (jamais le `From` ni le
//! `Reply-To` d'un message reçu). L'outbox ne porte que des identifiants : ni adresse, ni corps.

use domain::audit::AuditActor;
use domain::authz::ReadScope;
use domain::decide::{Decided, Event};
use domain::reply::ReplyBody;
use domain::{ConversationId, ConversationNumber, EmailAddress, MessageId, Timestamp};
use serde_json::json;
use sqlx::PgPool;

use crate::conversation::{Change, Committed, OutboxItem, OutboxKind, RepoError, write_change};

/// La conversation `number`, si elle est dans la portée de lecture (sinon `None`, comme un numéro inconnu).
pub async fn find(
    pool: &PgPool,
    number: ConversationNumber,
    scope: ReadScope,
) -> Result<Option<ConversationId>, RepoError> {
    let number = i64::try_from(number.get()).map_err(|_| RepoError::Corrupt)?;
    let id: Option<String> =
        sqlx::query_scalar("SELECT id::text FROM conversations WHERE number = $1 AND ($2 OR NOT sensitive)")
            .bind(number)
            .bind(scope == ReadScope::All)
            .fetch_optional(pool)
            .await?;
    id.map(|id| ConversationId::parse(&id).map_err(|_| RepoError::Corrupt)).transpose()
}

/// Identifiant du futur message, tiré par la base (`uuidv7()`) avant la décision, qui le porte.
pub async fn new_message_id(pool: &PgPool) -> Result<MessageId, RepoError> {
    let id: String = sqlx::query_scalar("SELECT uuidv7()::text").fetch_one(pool).await?;
    MessageId::parse(&id).map_err(|_| RepoError::Corrupt)
}

#[derive(Debug, Clone)]
pub struct QueuedReply<'a> {
    /// Une décision `SendPublicReply` : un seul événement `PublicReplyQueued`.
    pub decided: &'a Decided,
    pub body: &'a ReplyBody,
    pub now: Timestamp,
}

/// Refusée sans boîte (`NoMailbox`) ou sans email utilisable du contact (`NoRecipient`), avant toute écriture.
pub async fn queue_public_reply(pool: &PgPool, reply: QueuedReply<'_>) -> Result<Committed, RepoError> {
    let [Event::PublicReplyQueued { author, message }] = reply.decided.events() else {
        return Err(RepoError::Unsupported);
    };
    let expected = reply.decided.expected_version().ok_or(RepoError::Unsupported)?;
    let id = reply.decided.conversation().to_string();
    let mut tx = pool.begin().await?;
    let found: Option<(Option<String>,)> = sqlx::query_as(
        "SELECT m.reply_domain FROM conversations c LEFT JOIN mailboxes m ON m.id = c.mailbox_id
         WHERE c.id = $1::uuid FOR UPDATE OF c",
    )
    .bind(&id)
    .fetch_optional(&mut *tx)
    .await?;
    let (domain,) = found.ok_or(RepoError::NotFound)?;
    let domain = domain.ok_or(RepoError::NoMailbox)?;
    // Le destinataire est celui que la page affiche ; une adresse que l'envoi refuserait ne met rien en file.
    let recipient = crate::recipient::primary(&mut tx, &id).await?;
    if recipient.is_none_or(|r| EmailAddress::parse(&r.email).is_err()) {
        return Err(RepoError::NoRecipient);
    }
    // `Message-ID` fixé avant la mise en file (EMAIL §4.1) : un renvoi après un résultat inconnu garde le même.
    let item = OutboxItem {
        kind: OutboxKind::SendEmail,
        idempotency_key: format!("send_email:{message}"),
        payload: json!({
            "message_id": message.to_string(),
            "conversation_id": id,
            "rfc_message_id": format!("<{message}@{domain}>"),
        }),
    };
    let change = Change { decided: reply.decided, now: reply.now, outbox: std::slice::from_ref(&item), audit: None };
    let committed = write_change(&mut tx, change, AuditActor::Agent(*author), expected).await?;
    sqlx::query(
        "INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery, created_at)
         VALUES ($1::uuid, $2::uuid, 'public_reply', $3::uuid, $4, 'queued',
                 'epoch'::timestamptz + $5 * interval '1 microsecond')",
    )
    .bind(message.to_string())
    .bind(&id)
    .bind(author.to_string())
    .bind(reply.body.as_str())
    .bind(reply.now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(committed)
}
