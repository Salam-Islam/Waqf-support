//! File des accusés de réception (P1-T16a, F-WIDGET-4, EMAIL §4.2). `enqueue` (`enqueue_form` pour le formulaire) écrit la
//! ligne `ack_email` de l'outbox dans la transaction qui ouvre la demande ; elle vise l'email reçu, dont elle prend la demande, la boîte et les identifiants. Le
//! travailleur la réserve à bail (`claim`), trace la remise (`handed`), envoie, puis inscrit l'issue (`finish`). Rien ici
//! ne touche à la demande : ni statut, ni événement, ni message ; un accusé en échec ne change donc rien pour elle.

use std::time::Duration;

use domain::ack::AckTo;
use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget};
use domain::authz::CanRecordSend;
use domain::ports::RawSha256;
use domain::tracking::TrackingToken;
use domain::{MailboxId, MessageId, Timestamp, limits};
use sha2::{Digest, Sha256};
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
    /// Borne atteinte (`ACK_MAX_PER_HOUR` ; pour le formulaire, plus aucune heure libre) : rien n'est écrit, à signaler.
    Capped,
}

/// Un accusé réservé et tout ce qu'il faut pour le composer.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ClaimedAck {
    /// Sa ligne d'outbox, l'email reçu auquel il répond, et le numéro de cette tentative.
    #[sqlx(flatten)]
    pub claimed: Claimed,
    pub to: String,
    pub conversation_id: String,
    #[sqlx(try_from = "i64")]
    pub number: u64,
    pub language: Option<String>,
    /// `Message-ID` de l'email reçu, avec `<>`.
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    /// Demande venue du formulaire de contact : l'accusé porte un lien de suivi (P3-T1c).
    pub form: bool,
    #[sqlx(flatten)]
    pub mailbox: MailboxSmtp,
}

/// Écrit l'accusé de l'email reçu `message`, dans la transaction `tx` qui ouvre sa demande dans la boîte `mailbox`, dont la
/// ligne est donc déjà tenue en partage : un changement de mode en cours est vu. Boîte en marche parallèle : la ligne est
/// retenue dès l'écriture (EMAIL §4.6). Jamais à une de nos boîtes, même coupée, ni à un compte de l'équipe,
/// que leur adresse porte une étiquette ou non. La borne
/// globale est comptée sous un verrou ; « un par adresse et par 24 h » est tenu par la base (migration 0101).
pub async fn enqueue(
    tx: &mut PgConnection,
    acks: AutoAcks,
    to: Option<&AckTo>,
    message: &str,
    mailbox: MailboxId,
    now: Timestamp,
) -> Result<Acked, RepoError> {
    let (AutoAcks::On, Some(to)) = (acks, to) else { return Ok(Acked::Not) };
    write(tx, Source::Email, to, message, mailbox, now).await
}

/// Comme `enqueue`, pour la demande du formulaire qui vient de s'ouvrir par le message `message` (P3-T1c). Ses bornes
/// (`WIDGET_ACK_*`, en tout et vers un même domaine) sont comptées à part de celle des emails. « Un par adresse et par
/// 24 h », emails compris, ignore ici l'étiquette `+…` : on peut taper mille variantes de l'adresse d'un autre.
/// Au-delà d'une borne, l'accusé attend la première heure pleine où il reste de la place (P3-T1d2).
pub(crate) async fn enqueue_form(
    tx: &mut PgConnection,
    to: &AckTo,
    message: &str,
    mailbox: MailboxId,
    now: Timestamp,
) -> Result<Acked, RepoError> {
    write(tx, Source::Form, to, message, mailbox, now).await
}

/// D'où vient la demande : canal `widget` ou non.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Email,
    Form,
}

async fn write(
    tx: &mut PgConnection,
    source: Source,
    to: &AckTo,
    message: &str,
    mailbox: MailboxId,
    now: Timestamp,
) -> Result<Acked, RepoError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('ack_email', 0))").execute(&mut *tx).await?;
    let start = match source {
        Source::Email => (emails_last_hour(tx, now).await? < i64::from(limits::ACK_MAX_PER_HOUR)).then_some(now),
        Source::Form => form_slot(tx, to, now).await?,
    };
    let Some(start) = start else { return Ok(Acked::Capped) };
    let written = sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, created_at, not_before,
                             next_attempt_at, cancelled_at, held_at)
         SELECT 'ack_email', 'ack:' || $1::text, '{}', $1::uuid, $2, t.at, s.at, s.at, h.at, h.at
         FROM mailboxes b CROSS JOIN (SELECT 'epoch'::timestamptz + $5::bigint * interval '1 microsecond' AS at) t
              CROSS JOIN (SELECT 'epoch'::timestamptz + $7::bigint * interval '1 microsecond' AS at) s
              CROSS JOIN LATERAL (SELECT CASE WHEN b.send_mode = 'live' THEN NULL ELSE t.at END AS at) h
         WHERE b.id = $4::uuid
           AND NOT EXISTS (SELECT 1 FROM mailboxes o WHERE ARRAY[$2, $3]::citext[]
                             && ARRAY[o.address, (split_part(o.address::text, '@', 1) || '@' || o.reply_domain)::citext])
           AND NOT EXISTS (SELECT 1 FROM agents a WHERE a.email = ANY(ARRAY[$2, $3]::citext[]))
           AND NOT ($6 AND EXISTS (SELECT 1 FROM outbox p WHERE p.kind = 'ack_email'
                                     AND p.not_before > t.at - interval '24 hours'
                                     AND lower(regexp_replace(p.recipient, '[+][^@]*@', '@')) = lower($3)))",
    )
    .bind(message)
    .bind(to.as_str())
    .bind(to.untagged())
    .bind(mailbox.to_string())
    .bind(now.as_unix_micros())
    .bind(source == Source::Form)
    .bind(start.as_unix_micros())
    .execute(tx)
    .await?
    .rows_affected();
    Ok(if written == 1 { Acked::Written } else { Acked::Not })
}

/// Accusés d'emails écrits depuis une heure.
async fn emails_last_hour(tx: &mut PgConnection, now: Timestamp) -> Result<i64, RepoError> {
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM outbox o LEFT JOIN messages m ON m.id = o.message_id LEFT JOIN conversations c ON c.id = m.conversation_id
         WHERE o.kind = 'ack_email' AND (c.channel = 'widget') IS NOT TRUE
           AND o.created_at > 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' - interval '1 hour'",
    )
    .bind(now.as_unix_micros())
    .fetch_one(tx)
    .await?)
}

/// Départ d'un accusé du formulaire : tout de suite, ou au début de la première heure pleine (UTC) où il reste de la place, en
/// tout et vers son domaine ; `None` si les `WIDGET_ACK_DEFER_MAX_HOURS` suivantes sont prises. Compter par heure pleine
/// garde la place des autres domaines quand un seul est saturé.
async fn form_slot(tx: &mut PgConnection, to: &AckTo, now: Timestamp) -> Result<Option<Timestamp>, RepoError> {
    let slot: Option<i64> = sqlx::query_scalar(
        "WITH t AS (SELECT 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' AS now),
              acks AS MATERIALIZED (
                SELECT date_trunc('hour', o.not_before, 'UTC') AS hour,
                       lower(split_part(o.recipient, '@', 2)) = lower(split_part($2, '@', 2)) AS same_domain
                FROM t, outbox o JOIN messages m ON m.id = o.message_id JOIN conversations c ON c.id = m.conversation_id
                WHERE o.kind = 'ack_email' AND c.channel = 'widget' AND o.created_at > t.now - interval '25 hours')
         SELECT (extract(epoch FROM greatest(t.now, min(h.at))) * 1000000)::bigint
         FROM t, LATERAL (SELECT date_trunc('hour', t.now, 'UTC') + n * interval '1 hour' AS at
                          FROM generate_series(0, $3::bigint) AS n) h
         WHERE (SELECT count(*) FROM acks a WHERE a.hour = h.at) < $4
           AND (SELECT count(*) FROM acks a WHERE a.hour = h.at AND a.same_domain) < $5
         GROUP BY t.now",
    )
    .bind(now.as_unix_micros())
    .bind(to.as_str())
    .bind(i64::from(limits::WIDGET_ACK_DEFER_MAX_HOURS))
    .bind(i64::from(limits::WIDGET_ACK_MAX_PER_HOUR))
    .bind(i64::from(limits::WIDGET_ACK_DOMAIN_MAX_PER_HOUR))
    .fetch_optional(tx)
    .await?;
    slot.map(Timestamp::from_unix_micros).transpose().map_err(|_| RepoError::Corrupt)
}

/// Accusés du formulaire différés qui attendent encore leur heure.
pub async fn deferred(pool: &PgPool, now: Timestamp) -> Result<u64, RepoError> {
    let waiting: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM outbox WHERE kind = 'ack_email' AND not_before > created_at AND sent_at IS NULL
           AND cancelled_at IS NULL AND dead_at IS NULL
           AND not_before > 'epoch'::timestamptz + $1::bigint * interval '1 microsecond'",
    )
    .bind(now.as_unix_micros())
    .fetch_one(pool)
    .await?;
    u64::try_from(waiting).map_err(|_| RepoError::Corrupt)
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

/// Boîte inutilisable, dans `outbox.send_error` (`SendFailure::mailbox_down`).
const MAILBOX_DOWN: &str = "^(network|tls|smtp_transient(:(421|5[0-9]{2}))?)$";

/// Réserve le prochain accusé, avec un bail, comme une réponse (`send::claim`) : boîte activée et en service, demande
/// encore ouverte (ni résolue, ni passée en spam entre-temps) et sans réponse de l'équipe, en file depuis moins de `ACK_MAX_AGE`.
/// La boîte dont un envoi attend son prochain essai parce qu'elle est inutilisable attend avec lui : un seul essai pour
/// toute la boîte, pas un par accusé. Une demande qu'on est en train d'écrire (une réponse, peut-être) est laissée au
/// passage suivant.
pub async fn claim(pool: &PgPool, _cap: &CanRecordSend, now: Timestamp) -> Result<Option<ClaimedAck>, RepoError> {
    let mut tx = pool.begin().await?;
    send::lock_mailboxes(&mut tx).await?;
    // Mot de passe refusé à une réponse, à un autre accusé ou à une annonce : personne n'essaie avant l'heure prévue.
    let refused = send::refusals(&mut tx, now, None).await?;
    let aside: Vec<String> = refused.into_iter().filter(|r| r.waiting).map(|r| r.address).collect();
    let claimed = sqlx::query_as(
        "WITH t AS (SELECT 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' AS now),
              next AS (SELECT o.id AS outbox_id, c.id, c.number,
                              coalesce(c.language, (SELECT responses_unknown_lang FROM team_settings)) AS language, '<' || e.rfc_message_id || '>' AS reply_to,
                              ARRAY(SELECT '<' || r.id || '>' FROM unnest(e.references_ids) WITH ORDINALITY r(id, n)
                                    ORDER BY r.n) AS refs, c.channel = 'widget' AS form, b.address, b.reply_domain, b.smtp_host, b.smtp_port,
                              coalesce(b.smtp_user, b.address::text) AS smtp_user, coalesce(b.smtp_secret_ref, b.secret_ref) AS secret_ref, b.plus_addressing
                       FROM t, outbox o JOIN messages m ON m.id = o.message_id LEFT JOIN email_meta e ON e.message_id_pk = m.id
                       JOIN conversations c ON c.id = m.conversation_id JOIN mailboxes b ON b.id = c.mailbox_id
                       WHERE o.kind = 'ack_email' AND b.enabled AND b.send_mode = 'live' AND c.status = 'open'
                         AND NOT EXISTS (SELECT 1 FROM messages r WHERE r.conversation_id = c.id
                                           AND r.kind = 'public_reply' AND r.delivery <> 'cancelled')
                         AND o.recipient IS NOT NULL AND o.sent_at IS NULL AND o.cancelled_at IS NULL
                         AND o.dead_at IS NULL AND o.lease_until IS NULL AND o.attempts < $2
                         AND o.next_attempt_at <= t.now AND o.created_at > t.now - $3::bigint * interval '1 second'
                         AND NOT EXISTS (SELECT 1 FROM outbox r JOIN messages rm ON rm.id = r.message_id
                                         JOIN conversations rc ON rc.id = rm.conversation_id
                                         WHERE rc.mailbox_id = b.id AND r.kind IN ('send_email', 'ack_email')
                                           AND r.sent_at IS NULL AND r.cancelled_at IS NULL AND r.dead_at IS NULL
                                           AND r.send_error ~ $5 AND r.next_attempt_at > t.now)
                         AND b.address::text <> ALL($6::text[])
                       ORDER BY o.next_attempt_at, o.id LIMIT 1 FOR UPDATE OF o, c SKIP LOCKED)
         UPDATE outbox o SET attempts = o.attempts + 1, lease_until = t.now + $4::bigint * interval '1 second'
         FROM next n, t WHERE o.id = n.outbox_id
         RETURNING o.id::text AS outbox_id, o.message_id::text AS message_id, o.attempts,
                   (extract(epoch FROM o.not_before) * 1000000)::bigint AS due_us, o.recipient AS \"to\",
                   n.id::text AS conversation_id, n.number, n.language, n.reply_to AS in_reply_to, n.refs AS \"references\", n.form,
                   n.address::text AS address, n.reply_domain, n.smtp_host AS host, n.smtp_port AS port,
                   n.smtp_user AS \"user\", n.secret_ref,
                   n.plus_addressing",
    )
    .bind(now.as_unix_micros())
    .bind(i32::try_from(limits::OUTBOX_MAX_ATTEMPTS).map_err(|_| RepoError::Corrupt)?)
    .bind(i64::try_from(limits::ACK_MAX_AGE.as_secs()).map_err(|_| RepoError::Corrupt)?)
    .bind(i64::try_from(limits::OUTBOX_LEASE_SECS).map_err(|_| RepoError::Corrupt)?)
    .bind(MAILBOX_DOWN)
    .bind(aside)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(claimed)
}

/// Trace de la remise, écrite AVANT l'envoi : la ligne du registre des envois (`send::record_handover`) et `ack.handed` au
/// journal d'audit (acteur système, l'email reçu seulement), ensemble. Si elle échoue, rien ne part. Accusé du formulaire :
/// `tracking`, exigé, est le jeton que porte l'email ; son empreinte s'inscrit ici et celui d'un essai précédent, jamais
/// arrivé, est révoqué. Refusé pour un contact effacé entre-temps.
pub async fn handed(
    pool: &PgPool,
    cap: &CanRecordSend,
    ack: &ClaimedAck,
    tracking: Option<&TrackingToken>,
    raw_sha256: &RawSha256,
    size_bytes: usize,
    now: Timestamp,
) -> Result<(), RepoError> {
    if tracking.is_some() != ack.form {
        return Err(RepoError::Unsupported);
    }
    let message = MessageId::parse(&ack.claimed.message_id).map_err(|_| RepoError::Corrupt)?;
    let mut tx = pool.begin().await?;
    if let Some(token) = tracking {
        track(&mut tx, &ack.conversation_id, token, now).await?;
    }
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

/// Inscrit l'empreinte du jeton de suivi, seul valable pour la demande `conversation`.
async fn track(
    tx: &mut PgConnection,
    conversation: &str,
    token: &TrackingToken,
    now: Timestamp,
) -> Result<(), RepoError> {
    sqlx::query(
        "UPDATE tracking_tokens SET revoked_at = 'epoch'::timestamptz + $2::bigint * interval '1 microsecond'
         WHERE conversation_id = $1::uuid AND revoked_at IS NULL",
    )
    .bind(conversation)
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    let expires = now.checked_add(limits::TRACKING_TOKEN_VALIDITY).map_err(|_| RepoError::Corrupt)?;
    let written = sqlx::query(
        "INSERT INTO tracking_tokens (token_hash, conversation_id, created_at, expires_at)
         SELECT $1, c.id, 'epoch'::timestamptz + $3::bigint * interval '1 microsecond',
                'epoch'::timestamptz + $4::bigint * interval '1 microsecond'
         FROM conversations c JOIN contacts k ON k.id = c.contact_id WHERE c.id = $2::uuid AND k.erased_at IS NULL",
    )
    .bind(&Sha256::digest(token.as_bytes())[..])
    .bind(conversation)
    .bind(now.as_unix_micros())
    .bind(expires.as_unix_micros())
    .execute(tx)
    .await?
    .rows_affected();
    if written == 1 { Ok(()) } else { Err(RepoError::NotFound) }
}

/// Inscrit l'issue de la tentative et retire le bail. `failure` : `None`, parti ; sinon le code (`outbox.send_error`) et
/// le délai de la relance, `None` s'il n'y en a pas (la ligne est close). Relancée, la ligne porte `ack.claimed.attempts`,
/// relevé par l'appelant au nombre d'essais de la boîte, en restant réservable. `false` : la ligne était déjà close.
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
                attempts = CASE WHEN $4::bigint IS NULL THEN o.attempts ELSE least(greatest(o.attempts, $5), $6 - 1) END,
                sent_at = CASE WHEN $3::text IS NULL THEN t.now END,
                dead_at = CASE WHEN $3::text IS NOT NULL AND $4::bigint IS NULL THEN t.now END,
                next_attempt_at = coalesce(t.now + $4::bigint * interval '1 second', o.next_attempt_at)
         FROM t WHERE o.id = $2::uuid AND o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL",
    )
    .bind(now.as_unix_micros())
    .bind(&ack.claimed.outbox_id)
    .bind(failure.map(|(code, _)| code))
    .bind(retry.map_err(|_| RepoError::Corrupt)?)
    .bind(i32::try_from(ack.claimed.attempts).map_err(|_| RepoError::Corrupt)?)
    .bind(i32::try_from(limits::OUTBOX_MAX_ATTEMPTS).map_err(|_| RepoError::Corrupt)?)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(done == 1)
}
