//! P1-T9b3 (EMAIL §4.4) : file des copies à déposer dans « Envoyés » : écriture avec « envoyé », réservation, issue, abandon,
//! annulation. Données inventées, domaines `example.*`.

use std::time::Duration;

use domain::Timestamp;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::send;
use store::sent_copy::{self, ClaimedCopy};
use testkit::send_worker_capability as cap;

type R<T> = Result<T, Box<dyn std::error::Error>>;

const T0: i64 = 1_796_205_600_000_000;
const SECOND: i64 = 1_000_000;
const HOUR: i64 = 3_600 * SECOND;
const DUE: i64 = T0 + 60 * SECOND;
const FIRST: &str = "0190a8f0-0000-7000-8000-0000000000e1";
const SECOND_REPLY: &str = "0190a8f0-0000-7000-8000-0000000000e2";

fn at(micros: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(micros)?)
}

async fn app_pool(pool: &PgPool) -> R<PgPool> {
    let options = (*pool.connect_options()).clone();
    Ok(PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app_rw").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await?)
}

/// Une boîte `append`, et deux réponses envoyées à `T0` par le vrai chemin.
async fn sent(pool: &PgPool) -> R<PgPool> {
    sqlx::raw_sql(
        "INSERT INTO agents (id, email, display_name, role) VALUES ('0190a8f0-0000-7000-8000-00000000000a', 'a@example.org', 'Aïcha', 'agent');
         INSERT INTO mailboxes (id, address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
           VALUES ('0190a8f0-0000-7000-8000-0000000000b1', 'support@example.org', 'reply.example.org', 'imap.example.org', 993,
                   'smtp.example.org', 587, 'mailbox-support');
         INSERT INTO contacts (id, display_name) VALUES ('0190a8f0-0000-7000-8000-0000000000d1', 'Nadia');
         INSERT INTO conversations (id, contact_id, mailbox_id, channel, subject, status, status_since)
           VALUES ('0190a8f0-0000-7000-8000-0000000000c1', '0190a8f0-0000-7000-8000-0000000000d1',
                   '0190a8f0-0000-7000-8000-0000000000b1', 'email', 'Écran noir', 'open', now());",
    )
    .execute(pool)
    .await?;
    let app = app_pool(pool).await?;
    for message in [FIRST, SECOND_REPLY] {
        sqlx::query(
            "WITH m AS (INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery)
                        VALUES ($1::uuid, '0190a8f0-0000-7000-8000-0000000000c1', 'public_reply',
                                '0190a8f0-0000-7000-8000-00000000000a', 'Salam', 'queued') RETURNING id)
             INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, not_before, next_attempt_at)
             SELECT 'send_email', 'send_email:' || id, '{}', id, 'nadia@example.net', 'epoch', 'epoch' FROM m",
        )
        .bind(message)
        .execute(pool)
        .await?;
        let claimed = send::claim(&app, &cap(), at(T0)?).await?.ok_or("rien à envoyer")?;
        let sha = store::blobs::sha256(message.as_bytes());
        send::record_handover(&app, &cap(), &claimed, "nadia@example.net", &sha, 5, at(T0)?).await?;
        assert!(send::finish_sent(&app, cap(), &claimed, at(T0)?).await?);
    }
    Ok(app)
}

async fn claim(app: &PgPool, micros: i64) -> R<Option<ClaimedCopy>> {
    Ok(sent_copy::claim(app, &cap(), at(micros)?).await?)
}

/// (déposée, abandonnée, annulée, essais, code, prochain essai en secondes après `T0`), par message.
type Line = (bool, bool, bool, i32, Option<String>, i64);

async fn line(pool: &PgPool, message: &str) -> R<Line> {
    Ok(sqlx::query_as(
        "SELECT sent_at IS NOT NULL, dead_at IS NOT NULL, cancelled_at IS NOT NULL, attempts, send_error,
                (extract(epoch FROM next_attempt_at))::bigint - $2 FROM outbox WHERE kind = 'sent_copy' AND message_id = $1::uuid",
    )
    .bind(message)
    .bind(T0 / SECOND)
    .fetch_one(pool)
    .await?)
}

/// Due une minute après l'envoi, avec la trace de ce qui est parti ; réservée une seule fois tant que le bail court, puis
/// close, reprise plus tard ou abandonnée selon l'issue.
#[tokio::test]
async fn ac_p1_t9b_copy_queue_claims_then_records_the_outcome() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = sent(&pool).await?;
    assert_eq!(claim(&app, DUE - 1).await?, None);
    let first = claim(&app, DUE).await?.ok_or("due")?;
    let handover = first.handover.clone().ok_or("trace")?;
    assert_eq!((handover.sent.message_id.as_str(), first.attempts), (FIRST, 1));
    assert_eq!((handover.recipient.as_str(), handover.handed_at), ("nadia@example.net", at(T0)?));
    assert_eq!(handover.raw_sha256, store::blobs::sha256(FIRST.as_bytes()));
    let second = claim(&app, DUE).await?.ok_or("due aussi")?;
    assert_eq!(claim(&app, DUE).await?, None, "deux baux en cours");
    let hour = Some(Duration::from_hours(1));
    sent_copy::finish(&app, &cap(), &first, Some(("copy_failed", hour)), at(DUE)?).await?;
    sent_copy::finish(&app, &cap(), &second, Some(("compose_failed", None)), at(DUE)?).await?;
    assert_eq!(line(&pool, FIRST).await?, (false, false, false, 1, Some("copy_failed".into()), 3_660));
    assert_eq!(line(&pool, SECOND_REPLY).await?, (false, true, false, 1, Some("compose_failed".into()), 60));
    assert_eq!(claim(&app, DUE + HOUR - 1).await?, None);
    let again = claim(&app, DUE + HOUR).await?.ok_or("reprise")?;
    sent_copy::finish(&app, &cap(), &again, None, at(DUE + HOUR)?).await?;
    let done = (true, false, false, 2, None, 3_660);
    assert_eq!(line(&pool, FIRST).await?, done);
    // Une issue tardive ne change plus rien.
    sent_copy::finish(&app, &cap(), &again, Some(("network", None)), at(DUE + HOUR)?).await?;
    assert_eq!(line(&pool, FIRST).await?, done);
    Ok(())
}

/// Une panne de la boîte fait attendre ses autres copies ; l'envoi au mot de passe refusé aussi, jusqu'à son prochain essai.
#[tokio::test]
async fn ac_p1_t9b_copy_queue_waits_with_its_mailbox() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = sent(&pool).await?;
    let first = claim(&app, DUE).await?.ok_or("due")?;
    let minute = Some(Duration::from_mins(1));
    sent_copy::finish(&app, &cap(), &first, Some((sent_copy::NETWORK, minute)), at(DUE)?).await?;
    assert_eq!(claim(&app, DUE + 60 * SECOND - 1).await?, None);
    // Un envoi au mot de passe refusé, dont le prochain essai est dans une heure.
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, not_before, next_attempt_at, attempts, send_error)
         SELECT 'send_email', 'send_email:' || id || ':2', '{}', id, 'nadia@example.net', 'epoch',
                'epoch'::timestamptz + $2::bigint * interval '1 microsecond', 1, 'smtp_transient:535'
         FROM messages WHERE id = $1::uuid",
    )
    .bind(FIRST)
    .bind(DUE + HOUR)
    .execute(&pool)
    .await?;
    assert_eq!(claim(&app, DUE + HOUR - 1).await?, None);
    let next = claim(&app, DUE + HOUR).await?.and_then(|copy| copy.handover).ok_or("reprise")?;
    assert_eq!(next.sent.message_id, FIRST, "celle qui a trouvé la panne essaie d'abord");
    Ok(())
}

/// P2-T38a : le mot de passe refusé par un fournisseur d'envoi séparé ne dit rien de celui de la boîte : la copie d'une
/// réponse déjà partie se dépose sans attendre.
#[tokio::test]
async fn ac_p2_t38_refused_send_login_does_not_hold_copies() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = sent(&pool).await?;
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, not_before, next_attempt_at, attempts, send_error)
         SELECT 'send_email', 'send_email:' || id || ':2', '{}', id, 'nadia@example.net', 'epoch',
                'epoch'::timestamptz + $2::bigint * interval '1 microsecond', 1, 'smtp_transient:535'
         FROM messages WHERE id = $1::uuid",
    )
    .bind(FIRST)
    .bind(DUE + HOUR)
    .execute(&pool)
    .await?;
    assert_eq!(claim(&app, DUE).await?, None, "même mot de passe : la copie attend");
    sqlx::query("UPDATE mailboxes SET smtp_user = 'apikey', smtp_secret_ref = 'mailbox-send'").execute(&pool).await?;
    assert!(claim(&app, DUE).await?.is_some(), "mot de passe de la réception, pas en cause");
    Ok(())
}

/// Abandon 72 h après l'envoi, pas avant ; jamais une copie en cours de dépôt.
#[tokio::test]
async fn ac_p1_t9b_copy_queue_gives_up_after_72_hours() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = sent(&pool).await?;
    let end = T0 + 72 * HOUR;
    assert_eq!(sent_copy::sweep(&app, &cap(), at(end - 1)?).await?, 0);
    assert!(claim(&app, end - 1).await?.is_some());
    assert_eq!(sent_copy::sweep(&app, &cap(), at(end)?).await?, 1);
    assert_eq!(line(&pool, SECOND_REPLY).await?, (false, true, false, 0, Some("copy_failed".into()), 60));
    assert_eq!(sent_copy::sweep(&app, &cap(), at(end + 300 * SECOND)?).await?, 1, "bail échu");
    Ok(())
}

/// Boîte passée en marche parallèle ou en `server` : plus rien à réserver, lignes annulées sauf le dépôt en cours.
#[tokio::test]
async fn ac_p1_t9b_copy_queue_follows_the_mailbox_settings() -> R<()> {
    for change in ["UPDATE mailboxes SET send_mode = 'parallel'", "UPDATE mailboxes SET sent_copy = 'server'"] {
        let (pool, _db) = testkit::db::fresh().await?;
        let app = sent(&pool).await?;
        sent_copy::cancel_unwanted(&app, &cap(), at(DUE)?).await?;
        assert!(claim(&app, DUE).await?.is_some(), "{change} : rien à annuler avant");
        sqlx::query(change).execute(&pool).await?;
        assert_eq!(claim(&app, DUE).await?, None, "{change}");
        sent_copy::cancel_unwanted(&app, &cap(), at(DUE)?).await?;
        assert!(!line(&pool, FIRST).await?.2, "{change} : dépôt en cours");
        assert!(line(&pool, SECOND_REPLY).await?.2, "{change}");
        sent_copy::cancel_unwanted(&app, &cap(), at(DUE + 300 * SECOND)?).await?;
        assert!(line(&pool, FIRST).await?.2, "{change} : bail échu");
    }
    Ok(())
}

/// De quoi recomposer l'email : une réponse partie, même revenue en non-remise depuis ; jamais une réponse encore en file,
/// ni annulée, ni retenue.
#[tokio::test]
async fn ac_p1_t9b_copy_context_only_for_a_sent_reply() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = sent(&pool).await?;
    let handover = claim(&app, DUE).await?.and_then(|copy| copy.handover).ok_or("trace")?;
    let mut conn = app.acquire().await?;
    for (delivery, known) in
        [("sent", true), ("failed", true), ("queued", false), ("cancelled", false), ("held", false)]
    {
        sqlx::query("UPDATE messages SET delivery = $2::text::message_delivery WHERE id = $1::uuid")
            .bind(FIRST)
            .bind(delivery)
            .execute(&pool)
            .await?;
        let context = send::sent_context(&mut conn, &handover.sent).await?;
        assert_eq!(context.is_some(), known, "{delivery}");
        if let Some(context) = context {
            assert_eq!((context.body.as_str(), context.recipient.as_deref()), ("Salam", Some("nadia@example.net")));
        }
    }
    Ok(())
}

/// Un autre travailleur est en train de réserver la copie, sa transaction encore ouverte : celui-ci ne la
/// réserve pas à son tour.
#[tokio::test]
async fn ac_p1_t9b_copy_being_claimed_is_never_claimed_again() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = sent(&pool).await?;
    assert!(claim(&app, DUE).await?.is_some());
    let mut other = app.begin().await?;
    let taken = sqlx::query(
        "UPDATE outbox SET attempts = attempts + 1, lease_until = 'epoch'::timestamptz + $1 * interval '1 microsecond'
         WHERE kind = 'sent_copy' AND lease_until IS NULL",
    )
    .bind(DUE + 300 * SECOND)
    .execute(&mut *other)
    .await?;
    assert_eq!(taken.rows_affected(), 1);
    let mut second = {
        let (app, now) = (app.clone(), at(DUE)?);
        tokio::spawn(async move { sent_copy::claim(&app, &cap(), now).await })
    };
    let released = async {
        testkit::db::wait_for_locks(&pool, 1).await?;
        other.commit().await
    };
    // Code sain : la ligne prise est sautée, sans attendre. Sinon la réservation attend l'autre, puis reprend la ligne.
    let claimed = tokio::select! {
        claimed = &mut second => claimed,
        done = released => { done?; second.await }
    };
    assert_eq!(claimed??, None, "réservée deux fois");
    Ok(())
}

/// Une boîte en panne : une seule connexion à la fois. L'essai en cours fait attendre ses autres copies, pas celles d'une
/// autre boîte ; désactivée, elle n'est plus essayée.
#[tokio::test]
async fn ac_p1_t9b_copy_queue_tries_a_broken_mailbox_once_at_a_time() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = sent(&pool).await?;
    let first = claim(&app, DUE).await?.ok_or("due")?;
    let hour = Some(Duration::from_hours(1));
    sent_copy::finish(&app, &cap(), &first, Some((sent_copy::IMAP_AUTH, hour)), at(DUE)?).await?;
    let trial = claim(&app, DUE + HOUR).await?.and_then(|copy| copy.handover).ok_or("reprise")?;
    assert_eq!(trial.sent.message_id, FIRST);
    assert_eq!(claim(&app, DUE + HOUR).await?, None, "l'essai en cours vaut pour toute la boîte");
    // La seconde réponse passe dans une autre boîte.
    sqlx::raw_sql(
        "INSERT INTO mailboxes (id, address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
           VALUES ('0190a8f0-0000-7000-8000-0000000000b2', 'autre@example.org', 'reply.example.org', 'imap.example.org', 993,
                   'smtp.example.org', 587, 'mailbox-autre', false);
         WITH c AS (INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
                      VALUES ('0190a8f0-0000-7000-8000-0000000000d1', '0190a8f0-0000-7000-8000-0000000000b2', 'email', 'Suite', 'open', now())
                      RETURNING id)
         UPDATE messages SET conversation_id = c.id FROM c WHERE messages.id = '0190a8f0-0000-7000-8000-0000000000e2';",
    )
    .execute(&pool)
    .await?;
    assert_eq!(claim(&app, DUE + HOUR).await?, None, "boîte désactivée");
    sqlx::query("UPDATE mailboxes SET enabled = true WHERE address = 'autre@example.org'").execute(&pool).await?;
    let other = claim(&app, DUE + HOUR).await?.and_then(|copy| copy.handover).ok_or("retenue par une autre boîte")?;
    assert_eq!(other.sent.message_id, SECOND_REPLY);
    Ok(())
}

/// Un dépôt qui finit après l'abandon de sa copie ne la fait pas revenir : ni déposée, ni reprise.
#[tokio::test]
async fn ac_p1_t9b_late_copy_outcome_never_reopens_an_abandoned_one() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = sent(&pool).await?;
    let copy = claim(&app, DUE).await?.ok_or("due")?;
    let end = T0 + 72 * HOUR;
    assert_eq!(sent_copy::sweep(&app, &cap(), at(end)?).await?, 2);
    let gone = line(&pool, FIRST).await?;
    assert!(gone.1, "{gone:?}");
    for outcome in [None, Some(("network", Some(Duration::from_mins(1))))] {
        sent_copy::finish(&app, &cap(), &copy, outcome, at(end)?).await?;
        assert_eq!(line(&pool, FIRST).await?, gone, "{outcome:?}");
    }
    Ok(())
}
