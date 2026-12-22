//! File des accusés de réception (P1-T16a, F-WIDGET-4, EMAIL §4.2). `enqueue` écrit la ligne `ack_email` de l'outbox dans la
//! transaction qui ouvre la demande ; elle vise l'email reçu, dont elle prend la demande, la boîte et les identifiants. Le
//! travailleur la réserve à bail (`claim`), trace la remise (`handed`), envoie, puis inscrit l'issue (`finish`). Rien ici
//! ne touche à la demande : ni statut, ni événement, ni message ; un accusé en échec ne change donc rien pour elle.

use std::time::Duration;

use domain::ack::AckTo;
use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget};
use domain::authz::CanRecordSend;
use domain::ports::RawSha256;
use domain::{MailboxId, MessageId, Timestamp, limits};
use sqlx::{PgConnection, PgPool};

use crate::conversation::RepoError;
use crate::send::{self, Claimed, MailboxSmtp};

/// Le réglage `auto_ack` de la configuration, éteint par défaut : l'allumer écrit à de vraies personnes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoAcks {
    Off,
    On,
}

/// Ce qu'est devenu l'accusé d'une nouvelle demande.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Acked {
    /// Aucun : accusés éteints, email qui n'en mérite pas (`domain::ack`), adresse à nous, ou déjà un depuis 24 h.
    Not,
    /// En file, ou retenu si la boîte est en marche parallèle.
    Written,
    /// Borne `ACK_MAX_PER_HOUR` atteinte : rien n'est écrit, à signaler.
    Capped,
}

/// Un accusé réservé et tout ce qu'il faut pour le composer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedAck {
    /// Sa ligne d'outbox, l'email reçu auquel il répond, et le numéro de cette tentative.
    pub claimed: Claimed,
    pub to: String,
    pub conversation_id: String,
    pub number: u64,
    pub language: Option<String>,
    /// `Message-ID` de l'email reçu, avec `<>`.
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub mailbox: MailboxSmtp,
}

/// Écrit l'accusé de l'email reçu `message`, dans la transaction `tx` qui ouvre sa demande dans la boîte `mailbox`, dont la
/// ligne est donc déjà tenue en partage : un changement de mode en cours est vu. Boîte en marche parallèle : la ligne est
/// retenue dès l'écriture (EMAIL §4.6). Jamais à une de nos boîtes, même coupée, ni à un compte de l'équipe. La borne
/// globale est comptée sous un verrou ; « un par adresse et par 24 h » est tenu par la base (migration 0094).
pub async fn enqueue(
    tx: &mut PgConnection,
    to: &AckTo,
    message: &str,
    mailbox: MailboxId,
    now: Timestamp,
) -> Result<Acked, RepoError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('ack_email', 0))").execute(&mut *tx).await?;
    let recent: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM outbox WHERE kind = 'ack_email'
           AND created_at > 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' - interval '1 hour'",
    )
    .bind(now.as_unix_micros())
    .fetch_one(&mut *tx)
    .await?;
    if recent >= i64::from(limits::ACK_MAX_PER_HOUR) {
        return Ok(Acked::Capped);
    }
    let written = sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, created_at, not_before,
                             next_attempt_at, cancelled_at, held_at)
         SELECT 'ack_email', 'ack:' || $1::text, '{}', $1::uuid, $2, t.at, t.at, t.at, h.at, h.at
         FROM mailboxes b CROSS JOIN (SELECT 'epoch'::timestamptz + $5::bigint * interval '1 microsecond' AS at) t
              CROSS JOIN LATERAL (SELECT CASE WHEN b.send_mode = 'live' THEN NULL ELSE t.at END AS at) h
         WHERE b.id = $4::uuid
           AND NOT EXISTS (SELECT 1 FROM mailboxes o WHERE $3::citext
                             IN (o.address, (split_part(o.address::text, '@', 1) || '@' || o.reply_domain)::citext))
           AND NOT EXISTS (SELECT 1 FROM agents a WHERE a.email = $3::citext)",
    )
    .bind(message)
    .bind(to.as_str())
    .bind(to.untagged())
    .bind(mailbox.to_string())
    .bind(now.as_unix_micros())
    .execute(tx)
    .await?
    .rows_affected();
    Ok(if written == 1 { Acked::Written } else { Acked::Not })
}

/// Arrête ce qui ne partira pas, et en rend le nombre : bail échu (« résultat inconnu », jamais renvoyé : l'accusé est
/// peut-être parti), ou accusé en file depuis `max_age` (annulé). `Duration::ZERO`, accusés éteints : tout ce qui attend.
pub async fn sweep(pool: &PgPool, _cap: &CanRecordSend, max_age: Duration, now: Timestamp) -> Result<u64, RepoError> {
    Ok(sqlx::query(
        "WITH t AS (SELECT 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' AS now)
         UPDATE outbox o SET lease_until = NULL,
                dead_at = CASE WHEN o.lease_until IS NOT NULL THEN t.now END,
                send_error = CASE WHEN o.lease_until IS NOT NULL THEN 'unknown_result' ELSE o.send_error END,
                cancelled_at = CASE WHEN o.lease_until IS NULL THEN t.now END
         FROM t WHERE o.kind = 'ack_email' AND o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL
           AND (o.lease_until <= t.now OR (o.lease_until IS NULL AND o.created_at <= t.now - $2::bigint * interval '1 second'))",
    )
    .bind(now.as_unix_micros())
    .bind(i64::try_from(max_age.as_secs()).map_err(|_| RepoError::Corrupt)?)
    .execute(pool)
    .await?
    .rows_affected())
}

type ClaimRow = (
    String,
    String,
    i32,
    String,
    String,
    i64,
    Option<String>,
    Option<String>,
    Vec<String>,
    String,
    String,
    String,
    i32,
    String,
    bool,
);

/// Réserve le prochain accusé, avec un bail, comme une réponse (`send::claim`) : boîte activée et en service, demande
/// encore ouverte (ni répondue, ni résolue, ni passée en spam entre-temps), en file depuis moins de `ACK_MAX_AGE`.
pub async fn claim(pool: &PgPool, _cap: &CanRecordSend, now: Timestamp) -> Result<Option<ClaimedAck>, RepoError> {
    let mut tx = pool.begin().await?;
    send::lock_mailboxes(&mut tx).await?;
    let row: Option<ClaimRow> = sqlx::query_as(
        "WITH t AS (SELECT 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' AS now),
              next AS (SELECT o.id AS outbox_id, c.id, c.number, c.language, e.rfc_message_id, e.references_ids,
                              b.address, b.reply_domain, b.smtp_host, b.smtp_port, b.secret_ref, b.plus_addressing
                       FROM t, outbox o JOIN messages m ON m.id = o.message_id JOIN email_meta e ON e.message_id_pk = m.id
                       JOIN conversations c ON c.id = m.conversation_id JOIN mailboxes b ON b.id = c.mailbox_id
                       WHERE o.kind = 'ack_email' AND b.enabled AND b.send_mode = 'live' AND c.status = 'open'
                         AND o.recipient IS NOT NULL AND o.sent_at IS NULL AND o.cancelled_at IS NULL
                         AND o.dead_at IS NULL AND o.lease_until IS NULL AND o.attempts < $2
                         AND o.next_attempt_at <= t.now AND o.created_at > t.now - $3::bigint * interval '1 second'
                       ORDER BY o.next_attempt_at, o.id LIMIT 1 FOR UPDATE OF o SKIP LOCKED)
         UPDATE outbox o SET attempts = o.attempts + 1, lease_until = t.now + $4::bigint * interval '1 second'
         FROM next n, t WHERE o.id = n.outbox_id
         RETURNING o.id::text, o.message_id::text, o.attempts, o.recipient, n.id::text, n.number, n.language,
                   n.rfc_message_id, n.references_ids, n.address::text, n.reply_domain, n.smtp_host, n.smtp_port,
                   n.secret_ref, n.plus_addressing",
    )
    .bind(now.as_unix_micros())
    .bind(i32::try_from(limits::OUTBOX_MAX_ATTEMPTS).map_err(|_| RepoError::Corrupt)?)
    .bind(i64::try_from(limits::ACK_MAX_AGE.as_secs()).map_err(|_| RepoError::Corrupt)?)
    .bind(i64::try_from(limits::OUTBOX_LEASE_SECS).map_err(|_| RepoError::Corrupt)?)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    let Some((
        outbox_id,
        message_id,
        attempts,
        to,
        conversation_id,
        number,
        language,
        id,
        references,
        address,
        reply_domain,
        host,
        port,
        secret_ref,
        plus_addressing,
    )) = row
    else {
        return Ok(None);
    };
    let angle = |id: &str| format!("<{id}>");
    Ok(Some(ClaimedAck {
        claimed: Claimed { outbox_id, message_id, attempts: u32::try_from(attempts).map_err(|_| RepoError::Corrupt)? },
        to,
        conversation_id,
        number: u64::try_from(number).map_err(|_| RepoError::Corrupt)?,
        language,
        in_reply_to: id.as_deref().map(angle),
        references: references.iter().map(|r| angle(r)).collect(),
        mailbox: MailboxSmtp {
            address,
            reply_domain,
            host,
            port: u16::try_from(port).map_err(|_| RepoError::Corrupt)?,
            secret_ref,
            plus_addressing,
        },
    }))
}

/// Trace de la remise, écrite AVANT l'envoi : la ligne du registre des envois (`send::record_handover`) et `ack.handed` au
/// journal d'audit (acteur système, l'email reçu seulement), ensemble. Si elle échoue, rien ne part.
pub async fn handed(
    pool: &PgPool,
    cap: &CanRecordSend,
    ack: &ClaimedAck,
    raw_sha256: &RawSha256,
    size_bytes: usize,
    now: Timestamp,
) -> Result<(), RepoError> {
    let message = MessageId::parse(&ack.claimed.message_id).map_err(|_| RepoError::Corrupt)?;
    let mut tx = pool.begin().await?;
    send::record_handover(&mut *tx, cap, &ack.claimed, &ack.to, raw_sha256, size_bytes, now).await?;
    let entry = AuditEntry {
        actor: AuditActor::System,
        action: AuditCode::from_static("ack.handed").map_err(|_| RepoError::Corrupt)?,
        target: Some(AuditTarget::new("message", message.as_uuid()).map_err(|_| RepoError::Corrupt)?),
        ip_hash: None,
        details: AuditDetails::default(),
    };
    crate::audit::append(&mut tx, &entry).await?;
    Ok(tx.commit().await?)
}

/// Inscrit l'issue de la tentative et retire le bail. `failure` : `None`, parti ; sinon le code (`outbox.send_error`) et
/// le délai de la relance, `None` s'il n'y en a pas (la ligne est close). `false` : la ligne était déjà close.
pub async fn finish(
    pool: &PgPool,
    _cap: &CanRecordSend,
    ack: &ClaimedAck,
    failure: Option<(&str, Option<Duration>)>,
    now: Timestamp,
) -> Result<bool, RepoError> {
    let retry = failure.and_then(|(_, delay)| delay).map(|d| i64::try_from(d.as_secs())).transpose();
    let done = sqlx::query(
        "WITH t AS (SELECT 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' AS now)
         UPDATE outbox o SET lease_until = NULL, send_error = $3::text,
                sent_at = CASE WHEN $3::text IS NULL THEN t.now END,
                dead_at = CASE WHEN $3::text IS NOT NULL AND $4::bigint IS NULL THEN t.now END,
                next_attempt_at = coalesce(t.now + $4::bigint * interval '1 second', o.next_attempt_at)
         FROM t WHERE o.id = $2::uuid AND o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL",
    )
    .bind(now.as_unix_micros())
    .bind(&ack.claimed.outbox_id)
    .bind(failure.map(|(code, _)| code))
    .bind(retry.map_err(|_| RepoError::Corrupt)?)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(done == 1)
}
