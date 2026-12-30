//! Avis de non-remise relié à la réponse qu'il cite (P2-T4c2, EMAIL §4.4). `cited` cherche cette réponse, `record`
//! inscrit l'échec dans la transaction de la réception. L'avis d'un accusé de réception (P1-T16c) suit le même chemin
//! (`record_ack`), sans toucher au statut de la demande. Règles et comparaisons : `domain::bounce`.

use domain::authz::CanIngest;
use domain::bounce::{BounceOutcome, bounce_thread, cited_ack, cited_reply, outcome_for};
use domain::conversation::ConversationStatus;
use domain::decide::{Command, State, decide};
use domain::parsed::DsnReport;
use domain::threading::ThreadDecision;
use domain::{AckId, ConversationId, MailboxId, MessageId, Timestamp, Version};
use sqlx::PgConnection;

use crate::conversation::{Change, RepoError, read, write_change};
use crate::ingest::conversation_state;
use domain::audit::AuditActor;

/// Où va l'avis `dsn` reçu par la boîte `mailbox`, s'il cite une réponse que cette boîte a remise au serveur de courrier
/// et parle de l'adresse à laquelle elle a été remise en dernier (`outbound_emails`). `None` : l'avis suit le chemin
/// ordinaire. Une adresse effacée (RGPD, `erased@invalid`) ne correspond à rien, même si l'avis la nomme : sinon un faux
/// avis viserait une demande effacée, que la base refuse d'écrire, et serait repris sans fin.
pub async fn cited(
    conn: &mut PgConnection,
    mailbox: MailboxId,
    dsn: &DsnReport,
) -> Result<Option<ThreadDecision>, RepoError> {
    let Some(cited) = cited_reply(dsn) else { return cited_by_ack(conn, mailbox, dsn).await };
    let row: Option<(String, String, String)> = sqlx::query_as(
        "SELECT c.id::text, c.status::text, handed.recipient
         FROM messages m JOIN conversations c ON c.id = m.conversation_id JOIN mailboxes b ON b.id = c.mailbox_id
         JOIN LATERAL (SELECT recipient FROM outbound_emails WHERE message_id = m.id
                       ORDER BY handed_at DESC, id DESC LIMIT 1) handed ON true
         WHERE m.id = $1::uuid AND m.kind = 'public_reply' AND b.id = $2::uuid AND lower(b.reply_domain) = lower($3)
           AND handed.recipient <> 'erased@invalid'",
    )
    .bind(cited.message.to_string())
    .bind(mailbox.to_string())
    .bind(&cited.domain)
    .fetch_optional(conn)
    .await?;
    let Some((conversation, status, recipient)) = row else { return Ok(None) };
    let conversation = ConversationId::parse(&conversation).map_err(|_| RepoError::Corrupt)?;
    let thread = |outcome| bounce_thread(conversation, conversation_state(&status), cited.message, outcome);
    Ok(outcome_for(dsn, &recipient).map(thread))
}

/// Comme `cited`, pour l'avis d'un accusé de réception : mêmes correspondances, avec la ligne d'envoi de l'accusé.
async fn cited_by_ack(
    conn: &mut PgConnection,
    mailbox: MailboxId,
    dsn: &DsnReport,
) -> Result<Option<ThreadDecision>, RepoError> {
    let Some(cited) = cited_ack(dsn) else { return Ok(None) };
    let row: Option<(String, String)> = sqlx::query_as(
        "SELECT c.id::text, handed.recipient
         FROM outbox o JOIN messages m ON m.id = o.message_id JOIN conversations c ON c.id = m.conversation_id
         JOIN mailboxes b ON b.id = c.mailbox_id
         JOIN LATERAL (SELECT recipient FROM outbound_emails WHERE outbox_id = o.id
                       ORDER BY handed_at DESC, id DESC LIMIT 1) handed ON true
         WHERE o.id = $1::uuid AND o.kind = 'ack_email' AND b.id = $2::uuid AND lower(b.reply_domain) = lower($3)
           AND handed.recipient <> 'erased@invalid'",
    )
    .bind(cited.ack.as_uuid().to_string())
    .bind(mailbox.to_string())
    .bind(&cited.domain)
    .fetch_optional(conn)
    .await?;
    let Some((conversation, recipient)) = row else { return Ok(None) };
    let conversation = ConversationId::parse(&conversation).map_err(|_| RepoError::Corrupt)?;
    Ok(outcome_for(dsn, &recipient).map(|outcome| ThreadDecision::AckBounce { conversation, ack: cited.ack, outcome }))
}

/// Inscrit l'avis d'un accusé : un échec définitif finit sa ligne d'envoi et, si l'adresse n'existe pas, la met « en
/// échec », une seule fois. Ni statut, ni événement : rien n'attend l'équipe, elle voit l'avis en ouvrant la demande. Rend
/// l'issue (sans `Default`, comme `record`).
pub(crate) async fn record_ack(
    tx: &mut PgConnection,
    conversation: &str,
    ack: AckId,
    outcome: BounceOutcome,
    now: Timestamp,
) -> Result<BounceOutcome, RepoError> {
    // Mêmes verrous, dans le même ordre, que `record` et que l'envoi : demande, puis outbox.
    sqlx::query("SELECT 1 FROM conversations WHERE id = $1::uuid FOR UPDATE")
        .bind(conversation)
        .execute(&mut *tx)
        .await?;
    let gone = match outcome {
        BounceOutcome::Delayed => return Ok(outcome),
        BounceOutcome::Failed => false,
        BounceOutcome::AddressGone => true,
    };
    let failed: Option<String> = sqlx::query_scalar(
        "UPDATE outbox SET send_error = 'smtp_permanent', lease_until = NULL,
                dead_at = CASE WHEN sent_at IS NULL
                               THEN coalesce(dead_at, 'epoch'::timestamptz + $2 * interval '1 microsecond') END
         WHERE id = $1::uuid AND kind = 'ack_email' AND cancelled_at IS NULL
           AND send_error IS DISTINCT FROM 'smtp_permanent'
         RETURNING message_id::text",
    )
    .bind(ack.as_uuid().to_string())
    .bind(now.as_unix_micros())
    .fetch_optional(&mut *tx)
    .await?;
    let Some(message) = failed else { return Ok(outcome) };
    if gone {
        let message = MessageId::parse(&message).map_err(|_| RepoError::Corrupt)?;
        crate::bouncing::mark(tx, conversation, message, now).await?;
    }
    Ok(outcome)
}

/// Inscrit l'avis dans la demande, sous son verrou. Un échec définitif met la réponse en échec et la demande revient
/// devant l'équipe (`PublicReplyFailed`), une seule fois ; sa ligne d'outbox finit en `smtp_permanent`, donc ni renvoi,
/// ni contrôle d'« Envoyés » ne la remet « envoyée ». Un retard n'écrit rien. Demande fermée depuis la lecture :
/// `StaleVersion`, l'email est repris et ouvre une demande liée. Rend la version (sans `Default`, comme `set_language` :
/// seuls les tests de `testkit` peuvent l'appeler).
pub(crate) async fn record(
    tx: &mut PgConnection,
    conversation: &str,
    message: MessageId,
    outcome: BounceOutcome,
    cap: CanIngest,
    now: Timestamp,
) -> Result<Version, RepoError> {
    sqlx::query("SELECT 1 FROM conversations WHERE id = $1::uuid FOR UPDATE")
        .bind(conversation)
        .execute(&mut *tx)
        .await?;
    let current = read(tx, conversation).await?.ok_or(RepoError::NotFound)?;
    if matches!(current.status(), ConversationStatus::Closed { .. }) {
        return Err(RepoError::StaleVersion);
    }
    let version = current.version();
    let gone = match outcome {
        BounceOutcome::Delayed => return Ok(version),
        BounceOutcome::Failed => false,
        BounceOutcome::AddressGone => true,
    };
    // L'avis peut arriver avant que « envoyé » soit inscrit : la ligne se termine alors ici. Mêmes verrous, dans le même
    // ordre que l'envoi (demande, outbox, message). Toutes les lignes du message, pas la dernière seule : après un renvoi,
    // une ligne plus ancienne restée `unknown_result` ferait encore dire « résultat inconnu » à la page (`inbox`).
    sqlx::query(
        "UPDATE outbox SET send_error = 'smtp_permanent', lease_until = NULL,
                dead_at = CASE WHEN sent_at IS NULL
                               THEN coalesce(dead_at, 'epoch'::timestamptz + $2 * interval '1 microsecond') END
         WHERE kind = 'send_email' AND message_id = $1::uuid AND cancelled_at IS NULL",
    )
    .bind(message.to_string())
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    let failed: Option<String> = sqlx::query_scalar(
        "UPDATE messages SET delivery = 'failed' WHERE id = $1::uuid AND delivery IN ('queued', 'sent')
         RETURNING id::text",
    )
    .bind(message.to_string())
    .fetch_optional(&mut *tx)
    .await?;
    if failed.is_none() {
        return Ok(version);
    }
    // Seulement avec l'échec : le même avis relu après une levée ne remet pas l'adresse en échec.
    if gone {
        crate::bouncing::mark(tx, conversation, message, now).await?;
    }
    let command = Command::RecordPublicReplyBounced { cap, message };
    let decided = decide(&State::Opened(Box::new(current)), command, now)?;
    let change = Change { decided: &decided, now, outbox: &[], audit: None };
    Ok(write_change(tx, change, AuditActor::System, version).await?.version)
}
