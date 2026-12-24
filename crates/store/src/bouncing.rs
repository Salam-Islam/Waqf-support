//! Adresse « en échec » (P2-T27, F-MAIL-IN-5) : posée par un avis de non-remise (`bounce::record`), levée par un email
//! prouvé de cette adresse (`ingest::commit_inbound`) ou par un agent. Lever remet exactement l'état d'avant.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget};
use domain::authz::CanReply;
use domain::parsed::{ParsedEmail, SuspicionReason};
use domain::{MessageId, Timestamp};
use sqlx::{PgConnection, PgPool};

use crate::audit;
use crate::conversation::RepoError;

/// L'adresse à laquelle la réponse `message` a été remise en dernier passe « en échec », si c'est toujours une adresse du
/// contact de la demande. Déjà en échec : rien ne change. Un contact effacé n'est jamais touché.
pub async fn mark(
    conn: &mut PgConnection,
    conversation_id: &str,
    message: MessageId,
    now: Timestamp,
) -> Result<(), RepoError> {
    sqlx::query(
        "UPDATE contact_emails e SET status = 'bouncing', bounced_was_verified = (e.status = 'verified'),
                bounced_at = 'epoch'::timestamptz + $3 * interval '1 microsecond'
         FROM conversations c JOIN contacts k ON k.id = c.contact_id
         WHERE c.id = $1::uuid AND e.contact_id = k.id AND k.erased_at IS NULL AND e.status <> 'bouncing'
           AND e.email = (SELECT recipient::citext FROM outbound_emails WHERE message_id = $2::uuid
                          ORDER BY handed_at DESC, id DESC LIMIT 1)",
    )
    .bind(conversation_id)
    .bind(message.to_string())
    .bind(now.as_unix_micros())
    .execute(conn)
    .await?;
    Ok(())
}

/// Lève l'échec de l'expéditeur de `email`, s'il est prouvé comme dans `recipient::proven` : DMARC `pass` du serveur de
/// confiance pour son domaine exact, un seul expéditeur. Un expéditeur forgé ne lève rien.
pub async fn lift_proven(conn: &mut PgConnection, email: &ParsedEmail) -> Result<(), RepoError> {
    let aligned = domain::auth::dmarc_aligned(&email.auth, email.from.domain().as_deref());
    let ambiguous = email.suspicion.contains(&SuspicionReason::AmbiguousFrom);
    let Some(from) = email.from.address.as_ref().filter(|_| aligned && !ambiguous) else { return Ok(()) };
    sqlx::query(
        "UPDATE contact_emails e SET status = CASE WHEN e.bounced_was_verified THEN 'verified'::email_status
             ELSE 'unverified'::email_status END, bounced_at = NULL, bounced_was_verified = false
         WHERE e.email = $1::citext AND e.status = 'bouncing'",
    )
    .bind(from.as_str())
    .execute(conn)
    .await?;
    Ok(())
}

/// Un agent remet l'adresse en service depuis la demande, avec une ligne d'audit sans adresse (le contact seul). `false` :
/// cet échec (`since`) n'est plus là, rien n'est écrit.
pub async fn retry(
    pool: &PgPool,
    cap: CanReply,
    conversation_id: &str,
    email: &str,
    since: i64,
) -> Result<bool, RepoError> {
    let mut tx = pool.begin().await?;
    let contact: Option<String> = sqlx::query_scalar(
        "UPDATE contact_emails e SET status = CASE WHEN e.bounced_was_verified THEN 'verified'::email_status
             ELSE 'unverified'::email_status END, bounced_at = NULL, bounced_was_verified = false
         FROM conversations c JOIN contacts k ON k.id = c.contact_id
          WHERE c.id = $1::uuid AND e.contact_id = k.id AND k.erased_at IS NULL AND e.status = 'bouncing'
            AND e.email = $2::citext AND coalesce((extract(epoch FROM e.bounced_at) * 1000000)::bigint, 0) = $3
          RETURNING k.id::text",
    )
    .bind(conversation_id)
    .bind(email)
    .bind(since)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(contact) = contact else { return Ok(false) };
    let contact = domain::ContactId::parse(&contact).map_err(|_| RepoError::Corrupt)?;
    let entry = AuditEntry {
        actor: AuditActor::Agent(cap.agent()),
        action: AuditCode::from_static("contact.address_retried").map_err(|_| RepoError::Corrupt)?,
        target: Some(AuditTarget::new("contact", contact.as_uuid()).map_err(|_| RepoError::Corrupt)?),
        ip_hash: None,
        details: AuditDetails::default(),
    };
    audit::append(&mut tx, &entry).await?;
    tx.commit().await?;
    Ok(true)
}
