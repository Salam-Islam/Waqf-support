//! File d'envoi des réponses publiques (P1-T9b2b, EMAIL §4.4) : réservation à bail, issue d'un envoi, contexte du message.
//! Une ligne `send_email` de l'outbox est réservée en une courte transaction (`FOR UPDATE SKIP LOCKED`, tentative
//! comptée, bail `lease_until` posé), puis l'envoi se fait sans transaction ouverte. Une issue inscrite (envoyé, échec,
//! relance planifiée) retire le bail. Un travailleur disparu laisse un bail échu : sa ligne se termine en
//! `unknown_result` dès la première tentative, sans renvoi automatique (le courriel est peut-être parti).

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget};
use domain::authz::CanRecordSend;
use domain::decide::{Command, State, decide};
use domain::limits;
use domain::outgoing::Sending;
use domain::ports::RawSha256;
use domain::signature::Signatures;
use domain::timestamp::Timestamp;
use domain::tool_name::ToolName;
use domain::{ConversationId, MessageId};
use sqlx::{PgConnection, PgExecutor, PgPool};

use crate::conversation::{Change, RepoError, read, since_queued, write_change};
use crate::recipient;

/// Une ligne réservée : son identifiant, le message à envoyer, et le numéro de cette tentative (1 à 5).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Claimed {
    pub outbox_id: String,
    pub message_id: String,
    #[sqlx(try_from = "i32")]
    pub attempts: u32,
    /// Départ prévu (`outbox.not_before`), en microsecondes UTC : depuis quand la réponse attend.
    pub due_us: i64,
}

type ClaimedRow = (String, String, i32, i64);

fn claimed((outbox_id, message_id, attempts, due_us): ClaimedRow) -> Result<Claimed, RepoError> {
    let attempts = u32::try_from(attempts).map_err(|_| RepoError::Corrupt)?;
    Ok(Claimed { outbox_id, message_id, attempts, due_us })
}

/// Réserve la réponse due la plus ancienne, de n'importe quelle boîte ; `None` s'il n'y en a pas.
pub async fn claim(pool: &PgPool, cap: &CanRecordSend, now: Timestamp) -> Result<Option<Claimed>, RepoError> {
    claim_except(pool, cap, now, &[]).await
}

/// Comme `claim`, sans prendre de réponse des boîtes `aside` (leurs adresses) : celles que ce passage a trouvées
/// injoignables. Leurs réponses restent en file, sans tentative comptée. Une réponse au mot de passe refusé essaie pour
/// toute sa boîte : les autres attendent son prochain essai, puis son issue, et elle passe devant elles (trente réponses en file ne
/// font pas trente identifications refusées par heure).
pub async fn claim_except(
    pool: &PgPool,
    _cap: &CanRecordSend,
    now: Timestamp,
    aside: &[String],
) -> Result<Option<Claimed>, RepoError> {
    let micros = now.as_unix_micros();
    let max = i32::try_from(limits::OUTBOX_MAX_ATTEMPTS).map_err(|_| RepoError::Corrupt)?;
    let lease = i64::try_from(limits::OUTBOX_LEASE_SECS).map_err(|_| RepoError::Corrupt)?;
    // Ne prend que les boîtes en service (`send_mode = 'live'`) : une réponse d'une boîte en marche parallèle n'est
    // jamais réservée, même si `hold` n'a pas pu la retenir. Un bail échu n'est jamais repris (`lost`).
    let mut tx = pool.begin().await?;
    lock_mailboxes(&mut tx).await?;
    let refused = refusals(&mut tx, now, None).await?;
    let waiting = refused.into_iter().filter(|refusal| refusal.waiting).map(|refusal| refusal.address);
    let aside: Vec<String> = aside.iter().cloned().chain(waiting).collect();
    let row: Option<ClaimedRow> = sqlx::query_as(
        "WITH next AS (SELECT o.id FROM outbox o JOIN messages m ON m.id = o.message_id
                       JOIN conversations c ON c.id = m.conversation_id JOIN mailboxes b ON b.id = c.mailbox_id
                       WHERE b.send_mode = 'live' AND o.kind = 'send_email' AND o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL
                         AND o.lease_until IS NULL AND o.attempts < $2 AND o.not_before <= ('epoch'::timestamptz + $1::bigint * interval '1 microsecond') AND o.next_attempt_at <= ('epoch'::timestamptz + $1::bigint * interval '1 microsecond') AND m.delivery = 'queued'
                         AND b.address::text <> ALL($4::text[])
                       ORDER BY coalesce(o.send_error ~ $5, false) DESC, o.next_attempt_at, o.id LIMIT 1 FOR UPDATE OF o SKIP LOCKED)
         UPDATE outbox o SET attempts = o.attempts + 1, lease_until = ('epoch'::timestamptz + $1::bigint * interval '1 microsecond') + $3::bigint * interval '1 second'
         FROM next WHERE o.id = next.id RETURNING o.id::text, o.message_id::text, o.attempts,
                   (extract(epoch FROM o.not_before) * 1000000)::bigint"
    )
    .bind(micros)
    .bind(max)
    .bind(lease)
    .bind(aside)
    .bind(AUTH_REFUSED)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    row.map(claimed).transpose()
}

/// Mot de passe d'envoi refusé, dans `outbox.send_error` (`SendFailure::Auth`).
const AUTH_REFUSED: &str = "^smtp_transient(:5[0-9]{2})?$";

/// Dernier délai du barème, en secondes : un essai par heure.
const LAST_BACKOFF: u64 = {
    let [.., last] = limits::OUTBOX_BACKOFF_SECS;
    last
};

/// Boîte dont une réponse, un accusé ou une annonce en file a eu son mot de passe refusé.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub address: String,
    /// Essais refusés de la ligne qui en compte le plus.
    pub tries: u32,
    /// Le prochain essai n'est pas encore dû, ou il est en cours : personne d'autre ne se connecte à cette boîte.
    pub waiting: bool,
}

/// Les boîtes au mot de passe refusé. Tout ce qui envoie par une boîte la consulte (réponses, accusés, annonces, empreinte
/// d'audit, sonde du canari) : un seul essai pour tous, sinon le fournisseur pourrait verrouiller le compte. Une annonce part de la
/// première boîte activée (`notices::sender`). Une ligne close après un refus retient la boîte jusqu'à l'heure de l'essai
/// suivant (sinon, un jour après, chaque ligne trop ancienne laisserait la suivante essayer aussitôt), et ses refus comptent
/// une heure de plus : celle qui prend le relais garde le rythme. `except` : la ligne (`outbox.id`) qui vient d'essayer.
pub(crate) async fn refusals(
    conn: &mut PgConnection,
    now: Timestamp,
    except: Option<&str>,
) -> Result<Vec<Refusal>, RepoError> {
    let rows: Vec<(String, i32, bool)> = sqlx::query_as(
        "SELECT b.address::text, max(r.attempts),
                bool_or(r.lease_until IS NOT NULL OR r.next_attempt_at > 'epoch'::timestamptz + $1::bigint * interval '1 microsecond')
         FROM outbox r LEFT JOIN messages m ON m.id = r.message_id LEFT JOIN conversations c ON c.id = m.conversation_id
         JOIN mailboxes b ON b.id = CASE WHEN r.kind <> 'notify_agent' THEN c.mailbox_id
                                         ELSE (SELECT id FROM mailboxes WHERE enabled ORDER BY id LIMIT 1) END
         WHERE r.kind IN ('send_email', 'ack_email', 'notify_agent') AND r.sent_at IS NULL AND r.send_error ~ $2
           AND ((r.cancelled_at IS NULL AND r.dead_at IS NULL)
                OR r.next_attempt_at > 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' - $3::bigint * interval '1 second')
           AND ($4::uuid IS NULL OR r.id <> $4::uuid)
         GROUP BY b.address",
    )
    .bind(now.as_unix_micros())
    .bind(AUTH_REFUSED)
    .bind(i64::try_from(LAST_BACKOFF).map_err(|_| RepoError::Corrupt)?)
    .bind(except)
    .fetch_all(conn)
    .await?;
    rows.into_iter()
        .map(|(address, tries, waiting)| {
            Ok(Refusal { address, tries: u32::try_from(tries).map_err(|_| RepoError::Corrupt)?, waiting })
        })
        .collect()
}

/// Le refus en cours de la boîte `address`, s'il y en a un, sans compter la ligne `except`.
pub async fn refusal(
    pool: &PgPool,
    address: &str,
    except: Option<&str>,
    now: Timestamp,
) -> Result<Option<Refusal>, RepoError> {
    let mut conn = pool.acquire().await?;
    Ok(refusals(&mut conn, now, except).await?.into_iter().find(|refusal| refusal.address == address))
}

/// Réserve les réponses de la boîte `address` qui attendent depuis `OUTBOX_HOLD_MAX`, au plus `OUTBOX_BATCH_MAX` : le mot
/// de passe vient d'être refusé pour l'une d'elles, l'appelant met fin aux autres sans se connecter.
pub async fn claim_overdue(
    pool: &PgPool,
    _cap: &CanRecordSend,
    address: &str,
    now: Timestamp,
) -> Result<Vec<Claimed>, RepoError> {
    let rows: Vec<ClaimedRow> = sqlx::query_as(
        "WITH due AS (SELECT o.id FROM outbox o JOIN messages m ON m.id = o.message_id
                      JOIN conversations c ON c.id = m.conversation_id JOIN mailboxes b ON b.id = c.mailbox_id
                      WHERE b.address::text = $2 AND b.send_mode = 'live' AND o.kind = 'send_email' AND o.sent_at IS NULL
                        AND o.cancelled_at IS NULL AND o.dead_at IS NULL AND o.lease_until IS NULL AND m.delivery = 'queued'
                        AND o.not_before <= 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' - $3::bigint * interval '1 second'
                      ORDER BY o.not_before, o.id LIMIT $4 FOR UPDATE OF o SKIP LOCKED)
         UPDATE outbox o SET lease_until = 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' + $5::bigint * interval '1 second'
         FROM due WHERE o.id = due.id RETURNING o.id::text, o.message_id::text, o.attempts,
                  (extract(epoch FROM o.not_before) * 1000000)::bigint",
    )
    .bind(now.as_unix_micros())
    .bind(address)
    .bind(i64::try_from(limits::OUTBOX_HOLD_MAX.as_secs()).map_err(|_| RepoError::Corrupt)?)
    .bind(i64::from(limits::OUTBOX_BATCH_MAX))
    .bind(i64::try_from(limits::OUTBOX_LEASE_SECS).map_err(|_| RepoError::Corrupt)?)
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(claimed).collect()
}

/// Les lignes sans issue inscrite dont le bail est échu (travailleur disparu : le courriel est peut-être parti) ou aux
/// tentatives épuisées, au plus `OUTBOX_BATCH_MAX`. Une présélection : `finish_lost` revérifie chacune sous verrou.
pub async fn lost(pool: &PgPool, _cap: &CanRecordSend, now: Timestamp) -> Result<Vec<Claimed>, RepoError> {
    let rows: Vec<ClaimedRow> = sqlx::query_as(
        "SELECT id::text, message_id::text, attempts, (extract(epoch FROM not_before) * 1000000)::bigint FROM outbox
         WHERE kind = 'send_email' AND sent_at IS NULL AND cancelled_at IS NULL AND dead_at IS NULL
           AND (lease_until <= ('epoch'::timestamptz + $1::bigint * interval '1 microsecond')
                OR (lease_until IS NULL AND attempts >= $2
                    AND next_attempt_at <= ('epoch'::timestamptz + $1::bigint * interval '1 microsecond')))
         ORDER BY next_attempt_at, id LIMIT $3",
    )
    .bind(now.as_unix_micros())
    .bind(i32::try_from(limits::OUTBOX_MAX_ATTEMPTS).map_err(|_| RepoError::Corrupt)?)
    .bind(i64::from(limits::OUTBOX_BATCH_MAX))
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(claimed).collect()
}

/// Fin d'une ligne rendue par `lost` : résultat inconnu, jamais de renvoi automatique (EMAIL §4.4), dès la première
/// tentative. Le message passe en échec et la demande revient devant l'équipe, dans la même transaction. `false`, et
/// rien de fait, si une issue a été inscrite entre-temps.
pub async fn finish_lost(pool: &PgPool, cap: CanRecordSend, lost: &Claimed, now: Timestamp) -> Result<bool, RepoError> {
    let mut tx = pool.begin().await?;
    let conversation = lock_conversation(&mut tx, &lost.message_id).await?;
    let ended = sqlx::query(
        "UPDATE outbox SET dead_at = ('epoch'::timestamptz + $1::bigint * interval '1 microsecond'), send_error = 'unknown_result'
         WHERE id = $2::uuid AND sent_at IS NULL AND cancelled_at IS NULL AND dead_at IS NULL
           AND (lease_until <= ('epoch'::timestamptz + $1::bigint * interval '1 microsecond')
                OR (lease_until IS NULL AND attempts >= $3
                    AND next_attempt_at <= ('epoch'::timestamptz + $1::bigint * interval '1 microsecond')))",
    )
    .bind(now.as_unix_micros())
    .bind(&lost.outbox_id)
    .bind(i32::try_from(limits::OUTBOX_MAX_ATTEMPTS).map_err(|_| RepoError::Corrupt)?)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if ended == 1 {
        record_failed(&mut tx, cap, &conversation, &lost.message_id, now).await?;
    }
    tx.commit().await?;
    Ok(ended == 1)
}

/// Verrouille la demande du message, avant toute autre ligne : la mise en file et le renvoi prennent les verrous dans ce
/// même ordre (demande, outbox, message), donc sans interblocage. Rend son identifiant.
async fn lock_conversation(tx: &mut PgConnection, message_id: &str) -> Result<String, RepoError> {
    let id: Option<String> = sqlx::query_scalar(
        "SELECT id::text FROM conversations WHERE id = (SELECT conversation_id FROM messages WHERE id = $1::uuid) FOR UPDATE",
    )
    .bind(message_id)
    .fetch_optional(tx)
    .await?;
    id.ok_or(RepoError::NotFound)
}

/// Verrou partagé de chaque boîte, pris en premier : un changement de mode en cours (`store::send_mode`, qui prend la
/// boîte `FOR UPDATE`) se termine avant que la transaction lise le mode, et l'inverse. `FOR KEY SHARE` ne gêne pas la
/// relève (`FOR NO KEY UPDATE` sur ses curseurs). Toujours dans le même ordre : pas d'interblocage entre travailleurs.
/// Toutes les boîtes sont verrouillées, pas seulement celles qui ont une réponse due : borne acceptée, il y en a au plus
/// `MAX_MAILBOXES`, et un verrou partagé ne bloque qu'un changement de mode, geste rare lancé à la main.
pub(crate) async fn lock_mailboxes(tx: &mut PgConnection) -> Result<(), RepoError> {
    sqlx::query("SELECT count(*) FROM (SELECT 1 FROM mailboxes ORDER BY id FOR KEY SHARE) AS locked")
        .execute(&mut *tx)
        .await?;
    Ok(())
}

/// Marche parallèle (P2-T10a) : retient les réponses des boîtes qui n'envoient pas, arrivées au moment où elles
/// partiraient (délai d'annulation passé). Arrêtées sans envoi, elles ne seront reprises par aucun chemin. Le travailleur
/// l'appelle avant `claim`, dans une transaction à part : l'audit attend le verrou de la chaîne (2 s au plus) ; s'il
/// échoue, la retenue est remise au passage suivant sans empêcher la réservation des boîtes en service.
pub async fn hold(pool: &PgPool, _cap: &CanRecordSend, now: Timestamp) -> Result<(), RepoError> {
    let mut tx = pool.begin().await?;
    lock_mailboxes(&mut tx).await?;
    hold_due(&mut tx, now.as_unix_micros()).await?;
    Ok(tx.commit().await?)
}

/// Retient (marche parallèle) au plus `HOLD_BATCH_MAX` réponses des boîtes en `parallel` arrivées à leur heure de départ,
/// avec une ligne d'audit `reply.held` par réponse (acteur système, le message seulement).
async fn hold_due(tx: &mut PgConnection, micros: i64) -> Result<(), RepoError> {
    let held: Vec<String> = sqlx::query_scalar(
        "WITH due AS (SELECT o.id FROM outbox o JOIN messages m ON m.id = o.message_id
                      JOIN conversations c ON c.id = m.conversation_id JOIN mailboxes b ON b.id = c.mailbox_id
                      WHERE b.send_mode = 'parallel' AND m.delivery = 'queued'
                        AND o.kind = 'send_email' AND o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL AND o.lease_until IS NULL
                        AND o.not_before <= ('epoch'::timestamptz + $1::bigint * interval '1 microsecond')
                      ORDER BY o.id LIMIT $2 FOR UPDATE OF o SKIP LOCKED),
              held AS (UPDATE outbox o SET cancelled_at = ('epoch'::timestamptz + $1::bigint * interval '1 microsecond'),
                                           held_at = ('epoch'::timestamptz + $1::bigint * interval '1 microsecond')
                       FROM due WHERE o.id = due.id RETURNING o.message_id)
         UPDATE messages SET delivery = 'held' FROM held WHERE messages.id = held.message_id RETURNING messages.id::text",
    )
    .bind(micros)
    .bind(i64::from(limits::HOLD_BATCH_MAX))
    .fetch_all(&mut *tx)
    .await?;
    audit_held(tx, &held).await
}

/// Une ligne `reply.held` par réponse retenue (acteur système, le message seulement), dans la transaction de la retenue.
pub(crate) async fn audit_held(tx: &mut PgConnection, held: &[String]) -> Result<(), RepoError> {
    for message in held {
        let message = MessageId::parse(message).map_err(|_| RepoError::Corrupt)?;
        let entry = AuditEntry {
            actor: AuditActor::System,
            action: AuditCode::from_static("reply.held").map_err(|_| RepoError::Corrupt)?,
            target: Some(AuditTarget::new("message", message.as_uuid()).map_err(|_| RepoError::Corrupt)?),
            ip_hash: None,
            details: AuditDetails::default(),
        };
        crate::audit::append(&mut *tx, &entry).await?;
    }
    // Les pages ouvertes montrent « retenue » sans attendre leur relecture périodique.
    sqlx::query(
        "SELECT pg_notify('conv_changed', id::text)
         FROM (SELECT DISTINCT conversation_id AS id FROM messages WHERE id = ANY($1::text[]::uuid[])) AS changed",
    )
    .bind(held)
    .execute(tx)
    .await?;
    Ok(())
}

/// Envoyé : la ligne et le message sont marqués ensemble, et la conversation passe « en attente » (`PublicReplySent`,
/// P1-T9c) dans la même transaction, sauf si quelque chose a dépassé la réponse depuis sa mise en file (`since_queued`). `false` : la ligne était déjà terminée (classée en `unknown_result` par un autre
/// travailleur après l'expiration du bail, ou annulée) : rien n'est modifié.
pub async fn finish_sent(
    pool: &PgPool,
    cap: CanRecordSend,
    claimed: &Claimed,
    now: Timestamp,
) -> Result<bool, RepoError> {
    let mut tx = pool.begin().await?;
    let conversation = lock_conversation(&mut tx, &claimed.message_id).await?;
    let done = sqlx::query(
        "UPDATE outbox SET sent_at = ('epoch'::timestamptz + $1::bigint * interval '1 microsecond'), send_error = NULL, lease_until = NULL
         WHERE id = $2::uuid AND sent_at IS NULL AND dead_at IS NULL AND cancelled_at IS NULL",
    )
    .bind(now.as_unix_micros())
    .bind(&claimed.outbox_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if done == 1 {
        crate::sent_copy::enqueue(&mut tx, &claimed.message_id, now).await?;
        record_sent(&mut tx, cap, &conversation, &claimed.message_id, "queued", now).await?;
    }
    tx.commit().await?;
    Ok(done == 1)
}

/// Le message `message_id` (en `from`) est parti : `delivery = 'sent'`, puis `decide` écrit le fait `PublicReplySent` et
/// le statut « en attente » dans la même transaction. Idempotent : un message déjà `sent` (ou plus dans l'état `from`)
/// ne rejoue rien. L'appelant tient le verrou de la demande `conversation`.
async fn record_sent(
    tx: &mut sqlx::PgConnection,
    cap: CanRecordSend,
    conversation: &str,
    message_id: &str,
    from: &str,
    now: Timestamp,
) -> Result<bool, RepoError> {
    let marked =
        sqlx::query("UPDATE messages SET delivery = 'sent' WHERE id = $1::uuid AND delivery = $2::message_delivery")
            .bind(message_id)
            .bind(from)
            .execute(&mut *tx)
            .await?;
    if marked.rows_affected() == 0 {
        return Ok(false);
    }
    let message = MessageId::parse(message_id).map_err(|_| RepoError::Corrupt)?;
    let since = since_queued(tx, conversation, &message).await?;
    record(tx, conversation, Command::RecordPublicReplySent { cap, message, since }, now).await?;
    Ok(true)
}

/// Le message `message_id`, encore en file, ne partira plus seul : `delivery = 'failed'`, puis `decide` écrit le fait
/// `PublicReplyFailed` et rouvre la demande si elle n'était plus « ouverte ». `false` : il n'était plus en file, rien
/// n'est modifié. L'appelant tient le verrou de la demande `conversation`.
async fn record_failed(
    tx: &mut PgConnection,
    cap: CanRecordSend,
    conversation: &str,
    message_id: &str,
    now: Timestamp,
) -> Result<bool, RepoError> {
    let marked = sqlx::query("UPDATE messages SET delivery = 'failed' WHERE id = $1::uuid AND delivery = 'queued'")
        .bind(message_id)
        .execute(&mut *tx)
        .await?;
    if marked.rows_affected() == 0 {
        return Ok(false);
    }
    let message = MessageId::parse(message_id).map_err(|_| RepoError::Corrupt)?;
    record(tx, conversation, Command::RecordPublicReplyFailed { cap, message }, now).await?;
    Ok(true)
}

/// Décide `command` sur l'état lu sous le verrou de la demande et l'écrit, au nom du système.
async fn record(tx: &mut PgConnection, conversation: &str, command: Command, now: Timestamp) -> Result<(), RepoError> {
    let current = read(tx, conversation).await?.ok_or(RepoError::NotFound)?;
    let version = current.version();
    let decided = decide(&State::Opened(Box::new(current)), command, now)?;
    write_change(tx, Change { decided: &decided, now, outbox: &[], audit: None }, AuditActor::System, version).await?;
    Ok(())
}

/// Trace durable de la remise au serveur de courrier (G4), écrite APRÈS la composition et AVANT l'envoi : si elle échoue,
/// rien ne part. Une ligne par tentative (`outbound_emails`, ajout seul), numérotée à la suite : au-delà du barème
/// (`finish_failed`), le compteur de la ligne d'outbox n'avance plus. Le destinataire n'est jamais journalisé.
pub async fn record_handover(
    conn: impl PgExecutor<'_>,
    _cap: &CanRecordSend,
    claimed: &Claimed,
    recipient: &str,
    raw_sha256: &RawSha256,
    size_bytes: usize,
    now: Timestamp,
) -> Result<(), RepoError> {
    sqlx::query(
        "INSERT INTO outbound_emails (outbox_id, message_id, recipient, raw_sha256, size_bytes, attempt, handed_at)
         VALUES ($1::uuid, $2::uuid, $3, $4, $5,
                 greatest($6, (SELECT max(attempt) + 1 FROM outbound_emails WHERE outbox_id = $1::uuid)), 'epoch'::timestamptz + $7::bigint * interval '1 microsecond')",
    )
    .bind(&claimed.outbox_id)
    .bind(&claimed.message_id)
    .bind(recipient)
    .bind(raw_sha256.as_bytes().as_slice())
    .bind(i64::try_from(size_bytes).map_err(|_| RepoError::Corrupt)?)
    .bind(i32::try_from(claimed.attempts).map_err(|_| RepoError::Corrupt)?)
    .bind(now.as_unix_micros())
    .execute(conn)
    .await?;
    Ok(())
}

/// Échec : `code` est une valeur de `outbox.send_error` ; `retry_after` `None` met fin à la ligne et le message passe en
/// échec et la demande revient devant l'équipe (`PublicReplyFailed`), sinon la ligne est reprise après ce délai. Une ligne
/// déjà terminée (issue inscrite par un autre travailleur après l'expiration du bail) ne change rien. Une reprise décidée
/// après la dernière tentative (`SendFailure::reply_retry_after`) en rend une : la ligne reste réservable.
pub async fn finish_failed(
    pool: &PgPool,
    cap: CanRecordSend,
    claimed: &Claimed,
    code: &str,
    retry_after: Option<std::time::Duration>,
    now: Timestamp,
) -> Result<(), RepoError> {
    let delay = retry_after.map(|d| i64::try_from(d.as_secs())).transpose().map_err(|_| RepoError::Corrupt)?;
    // Mot de passe refusé : même close, la ligne retient les autres de sa boîte jusqu'à l'heure suivante, et porte le nombre
    // d'essais de la boîte (`claimed.attempts`, relevé par l'appelant), sans approcher de la fin (`refusals`).
    let mut tx = pool.begin().await?;
    let conversation = lock_conversation(&mut tx, &claimed.message_id).await?;
    let ended = sqlx::query(
        "UPDATE outbox SET send_error = $3, lease_until = NULL,
                           attempts = CASE WHEN $4::bigint IS NULL THEN attempts ELSE greatest(least(attempts, $5 - 1), least($8, $5 - 2)) END,
                           dead_at = CASE WHEN $4::bigint IS NULL THEN ('epoch'::timestamptz + $1::bigint * interval '1 microsecond') END,
                           next_attempt_at = CASE WHEN $4::bigint IS NULL AND $3 !~ $6 THEN next_attempt_at
                                                  ELSE ('epoch'::timestamptz + $1::bigint * interval '1 microsecond') + coalesce($4::bigint, $7) * interval '1 second' END
         WHERE id = $2::uuid AND sent_at IS NULL AND dead_at IS NULL"
    )
    .bind(now.as_unix_micros())
    .bind(&claimed.outbox_id)
    .bind(code)
    .bind(delay)
    .bind(i32::try_from(limits::OUTBOX_MAX_ATTEMPTS).map_err(|_| RepoError::Corrupt)?)
    .bind(AUTH_REFUSED)
    .bind(i64::try_from(LAST_BACKOFF).map_err(|_| RepoError::Corrupt)?)
    .bind(i32::try_from(claimed.attempts).map_err(|_| RepoError::Corrupt)?)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if ended == 1 && delay.is_none() {
        let failed = record_failed(&mut tx, cap, &conversation, &claimed.message_id, now).await?;
        // Échec définitif (P1-T7d2) : les fichiers joints reviennent au brouillon de l'auteur. Pas après un résultat
        // inconnu (un renvoi humain refait le même message, avec eux), ni un fichier absent ou altéré (il repartirait
        // cassé : les fichiers restent avec la réponse en échec, l'agent les joint de nouveau), ni un renvoi refusé après un
        // résultat inconnu (la première tentative est peut-être arrivée avec eux).
        let uncertain: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM outbox WHERE kind = 'send_email' AND message_id = $1::uuid AND send_error = 'unknown_result')",
        )
        .bind(&claimed.message_id)
        .fetch_one(&mut *tx)
        .await?;
        if failed && !uncertain && code != "attachment_missing" {
            crate::reply_files::release(&mut tx, &claimed.message_id, now).await?;
        }
    }
    Ok(tx.commit().await?)
}

/// Une réponse attend-elle parce que sa boîte est inutilisable (identifiants ou chiffrement refusés, deux fois au moins :
/// un refus isolé n'alerte pas) ou son serveur en panne (quatre essais au moins, soit une vingtaine de minutes : une
/// coupure brève se répare seule) ? Une annonce ou un accusé au mot de passe refusé compte aussi : il essaie pour toute la boîte. Une
/// annonce refusée définitivement (P2-T40a6) compte si elle l'est encore une heure après sa mise en file et que rien d'autre
/// n'est parti de sa boîte depuis l'heure d'avant ce refus : l'expéditeur est sans doute refusé. Avec `Sending::Off`, les annonces
/// partent encore : elles seules comptent, une réponse qui attend n'est pas en panne. Lu par la surveillance.
///
/// Une réponse ou un accusé refusé définitivement est clos, donc plus en file (P2-T40a7) : la boîte est dite bloquée quand, sur
/// `OUTBOX_HOLD_MAX`, elle a refusé `REFUSED_RECIPIENTS_ALERT` destinataires différents, dont une réponse, sans que rien ne soit
/// parti vers une personne depuis. Les accusés seuls ne suffisent pas : n'importe qui peut écrire avec une adresse inventée. Une
/// annonce partie ne prouve rien : l'équipe est souvent acceptée quand les contacts ne le sont pas. Une non-remise
/// (`smtp_permanent` sans code) ne compte pas : le serveur d'envoi avait accepté. La seconde borne sur `sent_at` ne change
/// pas le résultat : elle évite de relire toute la table pour chaque refus.
pub async fn blocked_by_mailbox(pool: &PgPool, sending: Sending, now: Timestamp) -> Result<bool, RepoError> {
    let blocked = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM outbox o WHERE sent_at IS NULL AND dead_at IS NULL AND cancelled_at IS NULL AND ($3 OR kind = 'notify_agent')
                        AND (kind IN ('send_email', 'ack_email', 'notify_agent') AND attempts >= 2 AND send_error ~ $1
                             OR kind = 'send_email' AND attempts >= 2 AND send_error = 'tls'
                             OR kind = 'send_email' AND attempts >= 4 AND send_error IN ('network', 'smtp_transient:421')
                             OR kind = 'notify_agent' AND starts_with(send_error, 'smtp_permanent')
                                AND created_at <= next_attempt_at - 2 * $2::bigint * interval '1 second'
                                AND NOT EXISTS (SELECT 1 FROM outbox s LEFT JOIN messages m ON m.id = s.message_id LEFT JOIN conversations c ON c.id = m.conversation_id
                                    WHERE s.sent_at > o.next_attempt_at - 2 * $2::bigint * interval '1 second'
                                      AND (s.kind = 'notify_agent' OR (s.kind IN ('send_email', 'ack_email')
                                           AND c.mailbox_id = (SELECT id FROM mailboxes WHERE enabled ORDER BY id LIMIT 1))))))
             OR $3 AND EXISTS (SELECT 1 FROM outbox o JOIN messages m ON m.id = o.message_id JOIN conversations c ON c.id = m.conversation_id
                                      JOIN mailboxes b ON b.id = c.mailbox_id AND b.enabled
                    WHERE o.kind IN ('send_email', 'ack_email') AND starts_with(o.send_error, 'smtp_permanent:') AND o.sent_at IS NULL
                      AND o.dead_at > 'epoch'::timestamptz + ($4::bigint - $5::bigint * 1000000) * interval '1 microsecond'
                      AND NOT EXISTS (SELECT 1 FROM outbox s JOIN messages sm ON sm.id = s.message_id JOIN conversations sc ON sc.id = sm.conversation_id
                          WHERE s.sent_at > o.dead_at AND s.sent_at > 'epoch'::timestamptz + ($4::bigint - $5::bigint * 1000000) * interval '1 microsecond'
                            AND s.kind IN ('send_email', 'ack_email') AND sc.mailbox_id = b.id)
                    GROUP BY b.id HAVING count(DISTINCT lower(o.recipient)) >= $6 AND bool_or(o.kind = 'send_email'))",
    )
    .bind(AUTH_REFUSED)
    .bind(i64::try_from(limits::NOTICE_REFUSED_RETRY.as_secs()).map_err(|_| RepoError::Corrupt)?)
    .bind(sending != Sending::Off)
    .bind(now.as_unix_micros())
    .bind(i64::try_from(limits::OUTBOX_HOLD_MAX.as_secs()).map_err(|_| RepoError::Corrupt)?)
    .bind(i64::from(limits::REFUSED_RECIPIENTS_ALERT));
    Ok(blocked.fetch_one(pool).await?)
}

/// Réglages SMTP de la boîte d'une conversation (sans le secret).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct MailboxSmtp {
    pub address: String,
    pub reply_domain: String,
    pub host: String,
    #[sqlx(try_from = "i32")]
    pub port: u16,
    /// Identifiant d'envoi (P2-T38a) : celui du fournisseur d'envoi s'il est réglé, sinon l'adresse de la boîte. Le `From` et
    /// l'enveloppe restent toujours `address`.
    pub user: String,
    /// Nom du secret d'envoi : celui du fournisseur d'envoi s'il est réglé, sinon celui de la réception.
    pub secret_ref: String,
    /// La boîte accepte les adresses « + » : seule condition d'un `Reply-To` signé (EMAIL §3).
    pub plus_addressing: bool,
}

/// Tout ce qu'il faut pour composer et envoyer une réponse, lu au moment de l'envoi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendContext {
    pub conversation_id: String,
    pub number: u64,
    pub subject: String,
    /// Langue figée à la mise en file (`outbox.language`) ; pour une ligne d'avant, celle de la demande.
    pub language: Option<String>,
    pub body: String,
    pub agent_name: String,
    pub mailbox: MailboxSmtp,
    /// L'adresse figée à la mise en file (`outbox.recipient`) ; pour une ancienne ligne sans adresse figée, la même règle
    /// que l'affichage (`recipient::primary`). `None` : plus d'adresse utilisable.
    pub recipient: Option<String>,
    /// `Message-ID` du dernier message du client, avec `<>`, normalisé comme à la réception.
    pub in_reply_to: Option<String>,
    /// Chaîne `References` de ce message, avec `<>`.
    pub references: Vec<String>,
    /// Empreinte du brut de ce message : les mêmes identifiants y sont tels que le client les a écrits.
    pub in_reply_to_raw: Option<RawSha256>,
    /// Texte nouveau du dernier message du client.
    pub quoted: Option<String>,
    /// Fichiers joints à la réponse (P1-T7d2), dans l'ordre d'ajout.
    pub files: Vec<SentFile>,
    /// Signatures figées à la mise en file (`outbox.signatures`) ; aucune pour une ligne d'avant.
    pub signatures: Signatures,
    /// Nom de l'outil, figé avec elles.
    pub tool: ToolName,
}

/// Un fichier joint à une réponse en file, tel que rangé : empreinte du contenu, nom nettoyé, type lu à l'ajout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentFile {
    pub sha: RawSha256,
    pub name: String,
    pub mime: String,
}

/// Dernier message du client : `Message-ID`, `References`, texte nouveau, texte complet, citable, empreinte du brut.
type LastInbound = (Option<String>, Vec<String>, Option<String>, String, bool, Option<Vec<u8>>);

type ContextRow = (
    String,
    i64,
    String,
    Option<String>,
    String,
    String,
    String,
    String,
    String,
    i32,
    String,
    String,
    bool,
    Option<String>,
    Option<Vec<Option<String>>>,
    Option<String>,
);

/// Le dernier message du client dans la conversation, s'il y en a un. `reply` : la réponse en file ; ce qui est entré après
/// elle (ordre des écritures, comme `since_queued`) ne compte pas, son auteur ne l'a pas lu.
async fn last_inbound(
    conn: &mut PgConnection,
    conversation_id: &str,
    reply: Option<&str>,
) -> Result<Option<LastInbound>, sqlx::Error> {
    sqlx::query_as(
        // Le fil suit le dernier email du client (EMAIL §4), jamais celui d'un tiers rattaché par jeton : ce tiers est
        // un autre contact. `sender_mismatch` ne suffit pas à l'écarter, il marque aussi le premier email d'une
        // conversation liée, écrit par son propre contact. Demande du formulaire : l'email de l'adresse tapée porte une
        // autre fiche que la fiche provisoire, il compte quand même. Citable : cet
        // email est aussi le dernier reçu, écrit par un humain et pas « rattaché sans authentification » (usurpation
        // possible). On ne retombe jamais sur un message plus ancien que celui auquel l'agent répond.
        "SELECT e.rfc_message_id, e.references_ids, m.body_new_text, m.body_text,
                e.category = 'human' AND NOT e.attached_unverified AND NOT EXISTS (
                    SELECT 1 FROM messages n WHERE n.conversation_id = m.conversation_id AND n.kind = 'inbound'
                      AND (n.created_at, n.id) > (m.created_at, m.id) AND ($2::uuid IS NULL OR n.id < $2::uuid)),
                e.raw_sha256
         FROM messages m JOIN email_meta e ON e.message_id_pk = m.id JOIN conversations c ON c.id = m.conversation_id
         WHERE m.conversation_id = $1::uuid AND m.kind = 'inbound'
           AND (m.author_contact_id = c.contact_id
                OR EXISTS (SELECT 1 FROM contacts s WHERE s.id = m.author_contact_id AND s.merged_into = c.contact_id)
                OR (c.channel = 'widget' AND EXISTS (SELECT 1 FROM contacts k WHERE k.id = c.contact_id
                                                       AND k.unverified_email = e.from_address)))
           AND ($2::uuid IS NULL OR m.id < $2::uuid)
         ORDER BY m.created_at DESC, m.id DESC LIMIT 1",
    )
    .bind(conversation_id)
    .bind(reply)
    .fetch_optional(conn)
    .await
}

/// Le texte cité dans la réponse : le texte nouveau du message, sinon son texte complet ; rien s'il n'est pas citable.
fn quoted(citable: bool, new_text: Option<String>, body_text: String) -> Option<String> {
    citable.then(|| new_text.unwrap_or(body_text))
}

/// Ce que l'aperçu d'une réponse (P1-T19c2) lit de la conversation : la langue que la mise en file figera et le texte qui serait cité.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewContext {
    pub language: Option<String>,
    pub quoted: Option<String>,
}

/// Lecture seule, avec les règles de `context` pour le texte cité. `None` : conversation inconnue.
pub async fn preview_context(
    conn: &mut PgConnection,
    conversation: &ConversationId,
) -> Result<Option<PreviewContext>, RepoError> {
    let id = conversation.to_string();
    let language: Option<Option<String>> = sqlx::query_scalar(
        "SELECT coalesce(c.language, t.responses_unknown_lang) FROM conversations c, team_settings t WHERE c.id = $1::uuid",
    )
    .bind(&id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(language) = language else { return Ok(None) };
    let (rfc_id, _, new_text, body_text, citable, _) = last_inbound(conn, &id, None).await?.unwrap_or_default();
    Ok(Some(PreviewContext { language, quoted: quoted(citable && rfc_id.is_some(), new_text, body_text) }))
}

/// `None` : le message n'existe plus, n'est plus en file ou n'a pas de boîte.
pub async fn context(conn: &mut PgConnection, claimed: &Claimed) -> Result<Option<SendContext>, RepoError> {
    context_of(conn, claimed, &["queued"]).await
}

/// Comme `context`, pour une réponse déjà partie (copie dans « Envoyés »), même si un avis de non-remise l'a mise en échec
/// depuis. `sent` : la ligne `send_email` qui l'a envoyée.
pub async fn sent_context(conn: &mut PgConnection, sent: &Claimed) -> Result<Option<SendContext>, RepoError> {
    context_of(conn, sent, &["sent", "failed"]).await
}

async fn context_of(
    conn: &mut PgConnection,
    claimed: &Claimed,
    delivery: &[&str],
) -> Result<Option<SendContext>, RepoError> {
    let row: Option<ContextRow> = sqlx::query_as(
        "SELECT c.id::text, c.number, c.subject,
                coalesce((SELECT o.language FROM outbox o WHERE o.id = $2::uuid), c.language), m.body_text, a.display_name,
                b.address::text, b.reply_domain, b.smtp_host, b.smtp_port,
                coalesce(b.smtp_user, b.address::text), coalesce(b.smtp_secret_ref, b.secret_ref), b.plus_addressing,
                (SELECT o.recipient FROM outbox o WHERE o.id = $2::uuid),
                (SELECT o.signatures FROM outbox o WHERE o.id = $2::uuid),
                (SELECT o.tool_name FROM outbox o WHERE o.id = $2::uuid)
         FROM messages m JOIN conversations c ON c.id = m.conversation_id
         JOIN agents a ON a.id = m.author_agent_id JOIN mailboxes b ON b.id = c.mailbox_id
         WHERE m.id = $1::uuid AND m.kind = 'public_reply' AND m.delivery::text = ANY($3)",
    )
    .bind(&claimed.message_id)
    .bind(&claimed.outbox_id)
    .bind(delivery)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((
        conversation_id,
        number,
        subject,
        language,
        body,
        agent_name,
        address,
        reply_domain,
        host,
        port,
        user,
        secret_ref,
        plus_addressing,
        frozen,
        signatures,
        tool,
    )) = row
    else {
        return Ok(None);
    };
    let last = last_inbound(conn, &conversation_id, Some(&claimed.message_id)).await?;
    let (rfc_id, references, new_text, body_text, citable, raw) = last.unwrap_or_default();
    let angle = |id: &str| format!("<{id}>");
    let recipient = match frozen {
        Some(frozen) => Some(frozen),
        None => recipient::primary(conn, &conversation_id).await?.map(|r| r.email),
    };
    Ok(Some(SendContext {
        number: u64::try_from(number).map_err(|_| RepoError::Corrupt)?,
        conversation_id,
        subject,
        language,
        body,
        agent_name,
        mailbox: MailboxSmtp {
            address,
            reply_domain,
            host,
            port: u16::try_from(port).map_err(|_| RepoError::Corrupt)?,
            user,
            secret_ref,
            plus_addressing,
        },
        recipient,
        in_reply_to: rfc_id.as_deref().map(angle),
        references: references.iter().map(|r| angle(r)).collect(),
        in_reply_to_raw: raw.map(crate::attachments::sha_of).transpose()?,
        quoted: quoted(citable && rfc_id.is_some(), new_text, body_text),
        files: files(conn, &claimed.message_id).await?,
        signatures: crate::service_settings::parsed(signatures.unwrap_or_default())?,
        tool: ToolName::parse(&tool.unwrap_or_default()).map_err(|_| RepoError::Corrupt)?,
    }))
}

/// Les fichiers joints au message, dans l'ordre d'ajout. Au-delà de `REPLY_FILES_MAX` (impossible : bornés à l'ajout),
/// `Corrupt` : la réponse ne part jamais avec une partie seulement de ses fichiers.
async fn files(conn: &mut PgConnection, message_id: &str) -> Result<Vec<SentFile>, RepoError> {
    let max = i64::try_from(limits::REPLY_FILES_MAX).map_err(|_| RepoError::Corrupt)?;
    let rows: Vec<(Vec<u8>, String, String)> = sqlx::query_as(
        "SELECT blob_sha256, filename, sniffed_mime FROM reply_files WHERE message_id = $1::uuid
          ORDER BY created_at, id LIMIT $2 + 1",
    )
    .bind(message_id)
    .bind(max)
    .fetch_all(conn)
    .await?;
    if rows.len() > limits::REPLY_FILES_MAX {
        return Err(RepoError::Corrupt);
    }
    rows.into_iter()
        .map(|(sha, name, mime)| Ok(SentFile { sha: crate::attachments::sha_of(sha)?, name, mime }))
        .collect()
}

/// Une réponse au résultat d'envoi inconnu, à chercher dans « Envoyés » : sa ligne d'outbox, son message et sa boîte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsettled {
    pub outbox_id: String,
    pub message_id: String,
    pub mailbox_id: String,
}

/// Les contrôles dus (P1-T9c4b, EMAIL §4.4) : la DERNIÈRE ligne `unknown_result` du message, même suivie d'un
/// renvoi refusé (elle est peut-être arrivée), le message toujours en échec (un renvoi humain l'a sinon remis en file), la boîte dépose elle-même la copie
/// (`sent_copy = server`, dossier réglé), et le prochain contrôle est échu : 1, 5 puis 15 min après la fin de la ligne
/// (`SETTLE_CHECK_DELAYS_SECS`), pas plus d'un jour après (`SETTLE_GIVE_UP_SECS`). Les boîtes sont servies tour à tour : une
/// boîte injoignable ne prend pas toutes les places.
pub async fn unsettled(pool: &PgPool, now: Timestamp, max: u32) -> Result<Vec<Unsettled>, RepoError> {
    let delays: Vec<i64> = limits::SETTLE_CHECK_DELAYS_SECS
        .iter()
        .map(|d| i64::try_from(*d))
        .collect::<Result<_, _>>()
        .map_err(|_| RepoError::Corrupt)?;
    let give_up = i64::try_from(limits::SETTLE_GIVE_UP_SECS).map_err(|_| RepoError::Corrupt)?;
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT o.id::text, m.id::text, c.mailbox_id::text
         FROM outbox o JOIN messages m ON m.id = o.message_id
         JOIN conversations c ON c.id = m.conversation_id JOIN mailboxes b ON b.id = c.mailbox_id
         WHERE o.kind = 'send_email' AND o.send_error = 'unknown_result' AND o.dead_at IS NOT NULL AND o.sent_at IS NULL
           AND o.settle_checks < $3
           AND NOT EXISTS (SELECT 1 FROM outbox n WHERE n.kind = 'send_email' AND n.message_id = o.message_id
                           AND n.send_error = 'unknown_result'
                           AND (n.created_at, n.id) > (o.created_at, o.id))
           AND m.kind = 'public_reply' AND m.delivery = 'failed'
           AND b.enabled AND b.sent_copy = 'server' AND b.sent_folder IS NOT NULL
           AND o.dead_at + ($4::bigint[])[o.settle_checks + 1] * interval '1 second' <= ('epoch'::timestamptz + $1::bigint * interval '1 microsecond')
           AND o.dead_at + $5::bigint * interval '1 second' > ('epoch'::timestamptz + $1::bigint * interval '1 microsecond')
         ORDER BY row_number() OVER (PARTITION BY b.id ORDER BY o.dead_at, o.id), o.dead_at, o.id LIMIT $2",
    )
    .bind(now.as_unix_micros())
    .bind(i64::from(max))
    .bind(i16::try_from(delays.len()).map_err(|_| RepoError::Corrupt)?)
    .bind(delays)
    .bind(give_up)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(outbox_id, message_id, mailbox_id)| Unsettled { outbox_id, message_id, mailbox_id })
        .collect())
}

/// « Envoyés » contient le `Message-ID` : le message passe en « envoyé » (même chemin que `finish_sent`, donc la
/// conversation passe aussi « en attente », avec la même exception) et l'audit `reply.settled_sent` est écrit dans la
/// même transaction, sans contenu. La ligne d'outbox reste `unknown_result` (historique). `false` : le message n'était plus
/// en échec (un humain l'a remis en file entre-temps), ou sa dernière ligne au résultat inconnu n'est plus `item` : rien
/// n'est modifié.
pub async fn settle_sent(
    pool: &PgPool,
    cap: CanRecordSend,
    item: &Unsettled,
    now: Timestamp,
) -> Result<bool, RepoError> {
    let message = MessageId::parse(&item.message_id).map_err(|_| RepoError::Corrupt)?;
    let target = AuditTarget::new("message", message.as_uuid()).map_err(|_| RepoError::Corrupt)?;
    let mut tx = pool.begin().await?;
    let conversation = lock_conversation(&mut tx, &item.message_id).await?;
    // Relu sous le verrou : depuis `unsettled`, un avis de non-remise (`bounce::record`) a pu donner l'issue de la ligne,
    // ou un renvoi en ajouter une au résultat inconnu, contrôlée à son tour.
    let last: Option<String> = sqlx::query_scalar(
        "SELECT id::text FROM outbox WHERE kind = 'send_email' AND message_id = $1::uuid AND send_error = 'unknown_result'
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(&item.message_id)
    .fetch_optional(&mut *tx)
    .await?;
    if last.as_ref() != Some(&item.outbox_id) {
        return Ok(false);
    }
    let done = record_sent(&mut tx, cap, &conversation, &item.message_id, "failed", now).await?;
    if done {
        let entry = AuditEntry {
            actor: AuditActor::System,
            action: AuditCode::from_static("reply.settled_sent").map_err(|_| RepoError::Corrupt)?,
            target: Some(target),
            ip_hash: None,
            details: AuditDetails::default(),
        };
        crate::audit::append(&mut tx, &entry).await?;
    }
    tx.commit().await?;
    Ok(done)
}

/// Un contrôle a eu lieu et le `Message-ID` n'est pas dans « Envoyés » : il est compté (3 au plus). Rien d'autre ne change :
/// le message reste en échec, aucun renvoi automatique.
pub async fn record_absent(pool: &PgPool, item: &Unsettled) -> Result<(), RepoError> {
    sqlx::query("UPDATE outbox SET settle_checks = settle_checks + 1 WHERE id = $1::uuid AND settle_checks < $2")
        .bind(&item.outbox_id)
        .bind(i16::try_from(limits::SETTLE_CHECK_DELAYS_SECS.len()).map_err(|_| RepoError::Corrupt)?)
        .execute(pool)
        .await?;
    Ok(())
}
