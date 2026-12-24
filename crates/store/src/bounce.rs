//! Avis de non-remise relié à la réponse qu'il cite (P2-T4c2, EMAIL §4.4). `cited` cherche cette réponse, `record`
//! inscrit l'échec dans la transaction de la réception. Règles et comparaisons : `domain::bounce`.

use domain::authz::CanIngest;
use domain::bounce::{BounceOutcome, bounce_thread, cited_reply, outcome_for};
use domain::conversation::ConversationStatus;
use domain::decide::{Command, State, decide};
use domain::parsed::DsnReport;
use domain::threading::ThreadDecision;
use domain::{ConversationId, MailboxId, MessageId, Timestamp, Version};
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
    let Some(cited) = cited_reply(dsn) else { return Ok(None) };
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
