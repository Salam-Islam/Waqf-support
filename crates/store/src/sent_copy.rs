//! Copie des réponses envoyées dans « Envoyés » (P1-T9b3, F-MAIL-OUT-6, EMAIL §4.4) : une ligne `sent_copy` de l'outbox par
//! réponse, écrite dans la transaction qui inscrit « envoyé ». Le travailleur la réserve à bail (`claim`), dépose la copie,
//! puis inscrit l'issue (`finish`). Rien ici ne touche au message, à la demande ni à la ligne `send_email` : un dépôt en
//! échec ne change donc rien à la réponse et ne la renvoie jamais. Un bail échu se reprend sans risque (contrairement à
//! un envoi) : le dépôt cherche d'abord la copie.

use std::time::Duration;

use domain::authz::CanRecordSend;
use domain::ports::RawSha256;
use domain::{MailboxId, Timestamp, limits};
use sqlx::{PgConnection, PgPool};

use crate::conversation::RepoError;
use crate::send::{self, Claimed};

/// Codes de `outbox.send_error` qui accusent la boîte, pas l'email : ses autres copies attendent ce même essai.
pub const NETWORK: &str = "network";
pub const IMAP_AUTH: &str = "imap_auth";
pub const FOLDER_MISSING: &str = "folder_missing";

/// Une copie réservée.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedCopy {
    outbox_id: String,
    pub attempts: u32,
    pub mailbox: MailboxId,
    /// `None` : trace absente ou illisible, la copie ne se refait pas (la ligne se clôt, les autres passent).
    pub handover: Option<Handover>,
}

/// La trace de l'envoi réussi : de quoi recomposer l'email et vérifier que c'est le même.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handover {
    /// La ligne `send_email` qui a envoyé la réponse.
    pub sent: Claimed,
    pub recipient: String,
    pub raw_sha256: RawSha256,
    /// L'heure qui a fait l'en-tête `Date`.
    pub handed_at: Timestamp,
}

/// Inscrit la copie à déposer du message `message`, dans la transaction de « envoyé ». Rien si le serveur de la boîte
/// dépose la copie lui-même (`sent_copy = 'server'`), ni si elle est déjà inscrite.
pub(crate) async fn enqueue(tx: &mut PgConnection, message: &str, now: Timestamp) -> Result<(), RepoError> {
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload, message_id, not_before, next_attempt_at)
         SELECT 'sent_copy', 'sent_copy:' || m.id, '{}', m.id, t.at, t.at + $3::bigint * interval '1 second'
         FROM messages m JOIN conversations c ON c.id = m.conversation_id JOIN mailboxes b ON b.id = c.mailbox_id
              CROSS JOIN (SELECT 'epoch'::timestamptz + $2::bigint * interval '1 microsecond' AS at) t
         WHERE m.id = $1::uuid AND b.sent_copy = 'append'
         ON CONFLICT (idempotency_key) DO NOTHING",
    )
    .bind(message)
    .bind(now.as_unix_micros())
    .bind(seconds(limits::SENT_COPY_DELAY)?)
    .execute(tx)
    .await?;
    Ok(())
}

fn seconds(duration: Duration) -> Result<i64, RepoError> {
    i64::try_from(duration.as_secs()).map_err(|_| RepoError::Corrupt)
}

/// Annule les copies en attente (hors dépôt en cours) d'une boîte passée en marche parallèle, ou dont le serveur range
/// désormais la copie lui-même : l'application n'y dépose plus rien.
pub async fn cancel_unwanted(pool: &PgPool, _cap: &CanRecordSend, now: Timestamp) -> Result<(), RepoError> {
    sqlx::query(
        "WITH t AS (SELECT 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' AS now)
         UPDATE outbox o SET cancelled_at = t.now, lease_until = NULL
         FROM t, messages m JOIN conversations c ON c.id = m.conversation_id JOIN mailboxes b ON b.id = c.mailbox_id
         WHERE m.id = o.message_id AND o.kind = 'sent_copy' AND (b.send_mode <> 'live' OR b.sent_copy <> 'append')
           AND o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL
           AND (o.lease_until IS NULL OR o.lease_until <= t.now)",
    )
    .bind(now.as_unix_micros())
    .execute(pool)
    .await?;
    Ok(())
}

/// Abandonne les copies pas déposées `SENT_COPY_MAX_AGE` après l'envoi (hors dépôt en cours) et en rend le nombre.
pub async fn sweep(pool: &PgPool, _cap: &CanRecordSend, now: Timestamp) -> Result<u64, RepoError> {
    Ok(sqlx::query(
        "WITH t AS (SELECT 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' AS now)
         UPDATE outbox o SET dead_at = t.now, lease_until = NULL, send_error = coalesce(o.send_error, 'copy_failed')
         FROM t WHERE o.kind = 'sent_copy' AND o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL
           AND (o.lease_until IS NULL OR o.lease_until <= t.now) AND o.not_before <= t.now - $2::bigint * interval '1 second'",
    )
    .bind(now.as_unix_micros())
    .bind(seconds(limits::SENT_COPY_MAX_AGE)?)
    .execute(pool)
    .await?
    .rows_affected())
}

type Row = (String, String, i32, String, Option<String>, Option<String>, Option<Vec<u8>>, Option<i64>);

/// Réserve la prochaine copie due d'une boîte activée, avec un bail. Boîte dont une copie attend son prochain essai après
/// une panne de la boîte : les autres attendent avec elle, puis elle passe devant (un seul essai pour toutes, sinon trente
/// copies feraient trente identifications refusées). De même tant que l'envoi attend après un mot de passe refusé
/// (`send::refusals`) : le dépôt se connecte avec le même, sauf si l'envoi a son propre identifiant (P2-T38a). Réglages de la boîte relus ici (`cancel_unwanted` clôt la ligne).
pub async fn claim(pool: &PgPool, _cap: &CanRecordSend, now: Timestamp) -> Result<Option<ClaimedCopy>, RepoError> {
    let mut tx = pool.begin().await?;
    let refused = send::refusals(&mut tx, now, None).await?;
    let aside: Vec<String> = refused.into_iter().filter(|r| r.waiting).map(|r| r.address).collect();
    let row: Option<Row> = sqlx::query_as(
        "WITH t AS (SELECT 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' AS now),
              next AS (SELECT o.id, b.id AS mailbox_id
                       FROM t, outbox o JOIN messages m ON m.id = o.message_id
                       JOIN conversations c ON c.id = m.conversation_id JOIN mailboxes b ON b.id = c.mailbox_id
                       WHERE o.kind = 'sent_copy' AND b.enabled AND b.send_mode = 'live' AND b.sent_copy = 'append'
                         AND (b.smtp_user IS NOT NULL OR b.address::text <> ALL($5::text[]))
                         AND o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL
                         AND (o.lease_until IS NULL OR o.lease_until <= t.now) AND o.next_attempt_at <= t.now
                         AND NOT EXISTS (SELECT 1 FROM outbox r JOIN messages rm ON rm.id = r.message_id
                                         JOIN conversations rc ON rc.id = rm.conversation_id
                                         WHERE r.kind = 'sent_copy' AND rc.mailbox_id = b.id AND r.send_error = ANY($4::text[])
                                           AND r.sent_at IS NULL AND r.cancelled_at IS NULL AND r.dead_at IS NULL
                                           AND (r.next_attempt_at > t.now OR r.lease_until > t.now))
                       ORDER BY o.send_error IS NOT NULL DESC, o.next_attempt_at, o.id LIMIT 1 FOR UPDATE OF o SKIP LOCKED),
              taken AS (UPDATE outbox o SET attempts = least(o.attempts + 1, $2), lease_until = t.now + $3::bigint * interval '1 second'
                        FROM next, t WHERE o.id = next.id RETURNING o.id, o.message_id, o.attempts, next.mailbox_id)
         SELECT taken.id::text, taken.message_id::text, taken.attempts, taken.mailbox_id::text, h.outbox_id::text,
                h.recipient, h.raw_sha256, (extract(epoch FROM h.handed_at) * 1000000)::bigint
         FROM taken LEFT JOIN LATERAL (SELECT e.* FROM outbound_emails e JOIN outbox s ON s.id = e.outbox_id
                                  WHERE e.message_id = taken.message_id AND s.kind = 'send_email' AND s.sent_at IS NOT NULL
                                  ORDER BY e.handed_at DESC, e.attempt DESC LIMIT 1) h ON true",
    )
    .bind(now.as_unix_micros())
    .bind(i32::try_from(limits::OUTBOX_MAX_ATTEMPTS).map_err(|_| RepoError::Corrupt)?)
    .bind(i64::try_from(limits::OUTBOX_LEASE_SECS).map_err(|_| RepoError::Corrupt)?)
    .bind([NETWORK, IMAP_AUTH, FOLDER_MISSING])
    .bind(aside)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    let Some((outbox_id, message_id, attempts, mailbox, sent, recipient, sha, handed)) = row else { return Ok(None) };
    let attempts = u32::try_from(attempts).map_err(|_| RepoError::Corrupt)?;
    Ok(Some(ClaimedCopy {
        outbox_id,
        attempts,
        mailbox: MailboxId::parse(&mailbox).map_err(|_| RepoError::Corrupt)?,
        handover: sent.zip(recipient).zip(sha).zip(handed).and_then(|(((outbox_id, recipient), sha), handed)| {
            Some(Handover {
                sent: Claimed { outbox_id, message_id, attempts, due_us: handed },
                recipient,
                raw_sha256: crate::attachments::sha_of(sha).ok()?,
                handed_at: Timestamp::from_unix_micros(handed).ok()?,
            })
        }),
    }))
}

/// Issue d'un dépôt. `None` : la copie est dans « Envoyés ». Sinon le code et le délai avant le prochain essai ; sans délai,
/// la copie est abandonnée. Une ligne terminée entre-temps ne change pas.
pub async fn finish(
    pool: &PgPool,
    _cap: &CanRecordSend,
    copy: &ClaimedCopy,
    failure: Option<(&str, Option<Duration>)>,
    now: Timestamp,
) -> Result<(), RepoError> {
    let (code, retry) = failure.map_or((None, None), |(code, retry)| (Some(code), retry));
    sqlx::query(
        "WITH t AS (SELECT 'epoch'::timestamptz + $2::bigint * interval '1 microsecond' AS now)
         UPDATE outbox o SET lease_until = NULL, send_error = $3::text,
                sent_at = CASE WHEN $3::text IS NULL THEN t.now END,
                dead_at = CASE WHEN $3::text IS NOT NULL AND $4::bigint IS NULL THEN t.now END,
                next_attempt_at = coalesce(t.now + $4::bigint * interval '1 second', o.next_attempt_at)
         FROM t WHERE o.id = $1::uuid AND o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL",
    )
    .bind(&copy.outbox_id)
    .bind(now.as_unix_micros())
    .bind(code)
    .bind(retry.map(seconds).transpose()?)
    .execute(pool)
    .await?;
    Ok(())
}
