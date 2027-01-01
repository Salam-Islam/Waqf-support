//! P1-T16a : file des accusés de réception (EMAIL §4.2) : un par adresse et par 24 h, borne globale, marche parallèle,
//! réservation, issue, abandon, effacement. Données inventées, domaines `example.*`.

use std::time::Duration;

use domain::ack::{AckTo, ack_to};
use domain::auth::{AuthResults, AuthVerdict, Verified};
use domain::classify::Category;
use domain::mailbox::SendMode;
use domain::parsed::{IdempotenceKey, ParsedEmail, Sender};
use domain::ports::RawSha256;
use domain::threading::ThreadDecision;
use domain::{EmailAddress, MailboxId, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::ack::{self, Acked, AutoAcks};
use store::send_mode::{self, Waiting};
use testkit::send_worker_capability as cap;

type R<T> = Result<T, Box<dyn std::error::Error>>;

const T0: i64 = 1_796_205_600_000_000;
const HOUR: i64 = 3_600_000_000;
const DAY: i64 = 24 * HOUR;
const BOX: &str = "0190a8f0-0000-7000-8000-0000000000b1";
const NADIA: &str = "0190a8f0-0000-7000-8000-0000000000d1";

fn at(micros: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(micros)?)
}

/// Les connexions de l'application agissent en `app_rw`.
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

/// Une boîte en service, une boîte coupée, un compte d'agent et un contact.
async fn seed(pool: &PgPool) -> R<PgPool> {
    sqlx::raw_sql(
        "INSERT INTO agents (id, email, display_name, role)
           VALUES ('0190a8f0-0000-7000-8000-00000000000a', 'aicha@example.com', 'Aïcha', 'agent');
         INSERT INTO mailboxes (id, address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, plus_addressing, enabled) VALUES
           ('0190a8f0-0000-7000-8000-0000000000b1', 'support@example.org', 'reply.example.org', 'imap.example.org', 993, 'smtp.example.org', 587, 'mailbox-a', true, true),
           ('0190a8f0-0000-7000-8000-0000000000b2', 'ancien@example.org', 'example.org', 'imap.example.org', 993, 'smtp.example.org', 587, 'mailbox-b', false, false);
         INSERT INTO contacts (id, display_name) VALUES ('0190a8f0-0000-7000-8000-0000000000d1', 'Nadia');
         INSERT INTO contact_emails (email, contact_id) VALUES ('nadia@example.net', '0190a8f0-0000-7000-8000-0000000000d1');",
    )
    .execute(pool)
    .await?;
    app_pool(pool).await
}

/// Une demande ouverte par un email de Nadia ; rend l'identifiant de ce message.
async fn request(pool: &PgPool, n: u8) -> R<String> {
    let message: String = sqlx::query_scalar(
        "WITH c AS (INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since, language)
                    VALUES ($1::uuid, $2::uuid, 'email', 'Écran noir', 'open', now(), 'ar') RETURNING id)
         INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
         SELECT id, 'inbound', $1::uuid, 'Salam' FROM c RETURNING id::text",
    )
    .bind(NADIA)
    .bind(BOX)
    .fetch_one(pool)
    .await?;
    sqlx::query(
        "INSERT INTO email_meta (message_id_pk, rfc_message_id, message_id_hash, raw_sha256, references_ids, from_address,
                                 to_addresses, auth_results, suspicion, sender_mismatch, category, from_junk, received_at)
         VALUES ($1::uuid, 'm' || $2::text || '@example.net', $3, $3, ARRAY['r@example.net'], 'nadia@example.net', '{}', '{}', '{}',
                 false, 'human', false, now())",
    )
    .bind(&message)
    .bind(i32::from(n))
    .bind(vec![n; 32])
    .execute(pool)
    .await?;
    Ok(message)
}

/// La preuve que `address` peut recevoir un accusé, par les règles de `domain::ack`.
fn to(address: &str) -> R<AckTo> {
    let domain = address.rsplit_once('@').map(|(_, d)| d.to_ascii_lowercase());
    let email = ParsedEmail {
        message_id: None,
        key: IdempotenceKey::Raw,
        in_reply_to: vec![],
        references: vec![],
        from: Sender { raw: Some(address.into()), display_name: None, address: EmailAddress::parse(address).ok() },
        recipients: vec![],
        subject: String::new(),
        date: Some(T0 / 1_000_000),
        classification_headers: vec![],
        report: None,
        text: None,
        html: None,
        attachments: vec![],
        auth: AuthResults::Trusted(Verified {
            dmarc: Some(AuthVerdict::Pass),
            dmarc_from: domain,
            ..Verified::default()
        }),
        suspicion: vec![],
        dsn: None,
        language: None,
    };
    Ok(ack_to(&email, Category::Human, &ThreadDecision::New, at(T0)?).ok_or("adresse refusée")?)
}

async fn enqueue(app: &PgPool, address: &str, message: &str, micros: i64) -> R<Acked> {
    let mut tx = app.begin().await?;
    let to = to(address)?;
    let done = ack::enqueue(&mut tx, AutoAcks::On, Some(&to), message, MailboxId::parse(BOX)?, at(micros)?).await?;
    tx.commit().await?;
    Ok(done)
}

/// Une demande et son accusé en file à T0.
async fn queued(pool: &PgPool, app: &PgPool) -> R<String> {
    let message = request(pool, 1).await?;
    assert_eq!(enqueue(app, "nadia@example.net", &message, T0).await?, Acked::Written);
    Ok(message)
}

/// État de l'unique accusé : (envoyé, annulé, retenu, mort, bail, code).
async fn state(pool: &PgPool) -> R<(bool, bool, bool, bool, bool, Option<String>)> {
    Ok(sqlx::query_as(
        "SELECT sent_at IS NOT NULL, cancelled_at IS NOT NULL, held_at IS NOT NULL, dead_at IS NOT NULL,
                lease_until IS NOT NULL, send_error FROM outbox WHERE kind = 'ack_email'",
    )
    .fetch_one(pool)
    .await?)
}

const WAITING: (bool, bool, bool, bool, bool, Option<String>) = (false, false, false, false, false, None);

#[tokio::test]
async fn ac_p1_t16_ack_claimed_with_all_it_needs() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = seed(&pool).await?;
    let message = queued(&pool, &app).await?;
    let (row, conversation, number): (String, String, i64) = sqlx::query_as(
        "SELECT o.id::text, c.id::text, c.number FROM outbox o JOIN messages m ON m.id = o.message_id
         JOIN conversations c ON c.id = m.conversation_id",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(ack::claim(&app, &cap(), at(T0 - 1)?).await?, None, "pas avant sa mise en file");
    let claimed = ack::claim(&app, &cap(), at(T0)?).await?.ok_or("aucun accusé réservé")?;
    let expected = ack::ClaimedAck {
        claimed: store::send::Claimed { outbox_id: row, message_id: message, attempts: 1, due_us: T0 },
        to: "nadia@example.net".into(),
        conversation_id: conversation,
        number: u64::try_from(number)?,
        language: Some("ar".into()),
        in_reply_to: Some("<m1@example.net>".into()),
        references: vec!["<r@example.net>".into()],
        form: false,
        mailbox: store::send::MailboxSmtp {
            address: "support@example.org".into(),
            reply_domain: "reply.example.org".into(),
            host: "smtp.example.org".into(),
            port: 587,
            user: "support@example.org".into(),
            secret_ref: "mailbox-a".into(),
            plus_addressing: true,
        },
    };
    assert_eq!(claimed, expected);
    assert_eq!(ack::claim(&app, &cap(), at(T0)?).await?, None, "bail en cours");
    // Le travailleur des réponses ne prend jamais un accusé.
    assert_eq!(store::send::claim(&app, &cap(), at(T0)?).await?, None);
    // La charge utile ne porte rien.
    let payload: String =
        sqlx::query_scalar("SELECT payload::text || idempotency_key FROM outbox").fetch_one(&pool).await?;
    assert_eq!(payload, format!("{{}}ack:{}", claimed.claimed.message_id));
    Ok(())
}

/// Un par adresse et par 24 h, casse ignorée ; à 24 h pile, un nouveau.
#[tokio::test]
async fn ac_p1_t16_one_ack_per_24h() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = seed(&pool).await?;
    queued(&pool, &app).await?;
    let second = request(&pool, 2).await?;
    assert_eq!(enqueue(&app, "Nadia@Example.net", &second, T0 + DAY - 1).await?, Acked::Not);
    assert_eq!(enqueue(&app, "omar@example.net", &second, T0 + 1).await?, Acked::Written, "une autre adresse");
    let third = request(&pool, 3).await?;
    assert_eq!(enqueue(&app, "nadia@example.net", &third, T0 + DAY).await?, Acked::Written);
    Ok(())
}

/// La base elle-même tient la règle : deux insertions directes et simultanées pour la même adresse en laissent une.
#[tokio::test]
async fn ac_p1_t16_one_ack_per_24h_held_by_the_database() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = seed(&pool).await?;
    const INSERT: &str =
        "INSERT INTO outbox (kind, idempotency_key, payload, recipient) VALUES ('ack_email', $1, '{}', $2)";
    let mut first = app.begin().await?;
    let done = sqlx::query(INSERT).bind("ack:01").bind("nadia@example.net").execute(&mut *first).await?;
    assert_eq!(done.rows_affected(), 1);
    let other = {
        let app = app.clone();
        tokio::spawn(async move { sqlx::query(INSERT).bind("ack:02").bind("NADIA@example.net").execute(&app).await })
    };
    // La seconde attend le verrou de l'adresse, que la première tient jusqu'à sa validation.
    for _ in 0..200 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks l JOIN pg_database d ON d.oid = l.database
             WHERE d.datname = current_database() AND l.locktype = 'advisory' AND NOT l.granted",
        )
        .fetch_one(&pool)
        .await?;
        if waiting == 1 || other.is_finished() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!other.is_finished(), "la seconde insertion n'a pas attendu la première");
    first.commit().await?;
    assert_eq!(other.await??.rows_affected(), 0);
    // Une transaction qui ne verrait pas les lignes validées entre-temps est refusée.
    let mut frozen = app.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ").await?;
    let refused = sqlx::query(INSERT).bind("ack:03").bind("omar@example.net").execute(&mut *frozen).await;
    let code = refused.err().and_then(|e| e.as_database_error().and_then(|e| e.code()).map(|c| c.into_owned()));
    assert_eq!(code.as_deref(), Some("25000"));
    Ok(())
}

/// Au-delà de `ACK_MAX_PER_HOUR` accusés dans l'heure, toutes adresses confondues, rien ne s'écrit.
#[tokio::test]
async fn ac_p1_t16_global_limit_stops_a_flood() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = seed(&pool).await?;
    let flood = sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload, recipient, created_at)
         SELECT 'ack_email', 'ack:' || n, '{}', 'x' || n || '@example.com',
                'epoch'::timestamptz + ($1::bigint + n) * interval '1 microsecond' FROM generate_series(1, $2) AS n",
    )
    .bind(T0)
    .bind(i32::try_from(limits::ACK_MAX_PER_HOUR)?)
    .execute(&pool)
    .await?;
    assert_eq!(flood.rows_affected(), u64::from(limits::ACK_MAX_PER_HOUR));
    let message = request(&pool, 1).await?;
    assert_eq!(enqueue(&app, "nadia@example.net", &message, T0 + HOUR).await?, Acked::Capped);
    // La plus ancienne sort de l'heure : une place se libère.
    assert_eq!(enqueue(&app, "nadia@example.net", &message, T0 + HOUR + 1).await?, Acked::Written);
    Ok(())
}

/// Aucun accusé à nous-mêmes : boîte en service ou coupée, avec ou sans étiquette, sur l'un ou l'autre domaine, ni à un
/// compte de l'équipe.
#[tokio::test]
async fn ac_p1_t16_no_ack_to_our_own_addresses() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = seed(&pool).await?;
    let message = request(&pool, 1).await?;
    for own in [
        "Support@example.org",
        "support+r.abc@example.org",
        "support+r.abc@reply.example.org",
        "ancien@example.org",
        "aicha@example.com",
        "aicha+test@example.com",
    ] {
        assert_eq!(enqueue(&app, own, &message, T0).await?, Acked::Not, "{own}");
    }
    // Une boîte et un compte dont l'adresse porte elle-même une étiquette.
    sqlx::raw_sql(
        "UPDATE mailboxes SET address = 'aide+fr@example.org' WHERE address = 'ancien@example.org';
         UPDATE agents SET email = 'aicha+waqf@example.com';",
    )
    .execute(&pool)
    .await?;
    for own in ["aide+fr@example.org", "aicha+waqf@example.com"] {
        assert_eq!(enqueue(&app, own, &message, T0).await?, Acked::Not, "{own}");
    }
    assert_eq!(enqueue(&app, "support@example.net", &message, T0).await?, Acked::Written, "un autre domaine");
    Ok(())
}

/// Accusés éteints, ou email qui n'en mérite pas : rien n'est écrit.
#[tokio::test]
async fn ac_p1_t16_nothing_written_when_off_or_refused() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = seed(&pool).await?;
    let message = request(&pool, 1).await?;
    let to = to("nadia@example.net")?;
    for (acks, to) in [(AutoAcks::Off, Some(&to)), (AutoAcks::On, None)] {
        let mut tx = app.begin().await?;
        let done = ack::enqueue(&mut tx, acks, to, &message, MailboxId::parse(BOX)?, at(T0)?).await?;
        assert_eq!(done, Acked::Not, "{acks:?}");
        tx.commit().await?;
    }
    let lines: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox").fetch_one(&pool).await?;
    assert_eq!(lines, 0);
    Ok(())
}

/// Une réponse de l'équipe existe déjà (demande rouverte ensuite, par exemple) : l'accusé, même en relance, ne part plus.
/// Une réponse annulée ne compte pas.
#[tokio::test]
async fn ac_p1_t16_no_ack_once_a_reply_exists() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = seed(&pool).await?;
    queued(&pool, &app).await?;
    let first = ack::claim(&app, &cap(), at(T0)?).await?.ok_or("première")?;
    let retry = Some(("smtp_transient:451", Some(Duration::from_secs(60))));
    assert!(ack::finish(&app, &cap(), &first, retry, at(T0)?).await?);
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
         SELECT id, 'public_reply', '0190a8f0-0000-7000-8000-00000000000a', 'Bonjour', 'queued' FROM conversations",
    )
    .execute(&pool)
    .await?;
    for delivery in ["queued", "sent", "failed"] {
        sqlx::query("UPDATE messages SET delivery = $1::message_delivery WHERE kind = 'public_reply'")
            .bind(delivery)
            .execute(&pool)
            .await?;
        assert_eq!(ack::claim(&app, &cap(), at(T0 + 60_000_000)?).await?, None, "{delivery}");
    }
    sqlx::query("UPDATE messages SET delivery = 'cancelled' WHERE kind = 'public_reply'").execute(&pool).await?;
    assert!(ack::claim(&app, &cap(), at(T0 + 60_000_000)?).await?.is_some());
    Ok(())
}

/// Boîte en marche parallèle (EMAIL §4.6) : l'accusé est retenu dès l'écriture, et ne part jamais, même après rallumage.
#[tokio::test]
async fn ac_p1_t16_ack_of_a_parallel_mailbox_is_held_for_good() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = seed(&pool).await?;
    sqlx::query("UPDATE mailboxes SET send_mode = 'parallel'").execute(&pool).await?;
    queued(&pool, &app).await?;
    let held = (false, true, true, false, false, None);
    assert_eq!(state(&pool).await?, held);
    assert_eq!(ack::claim(&app, &cap(), at(T0)?).await?, None);
    sqlx::query("UPDATE mailboxes SET send_mode = 'live'").execute(&pool).await?;
    assert_eq!(ack::claim(&app, &cap(), at(T0)?).await?, None);
    assert_eq!(state(&pool).await?, held);
    Ok(())
}

/// Couper l'envoi retient les accusés en file, sans demander `--force` : ils n'ont coûté de travail à personne.
#[tokio::test]
async fn ac_p1_t16_switch_to_parallel_holds_queued_acks() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = seed(&pool).await?;
    queued(&pool, &app).await?;
    let address = EmailAddress::parse("support@example.org")?;
    let mut conn = app.acquire().await?;
    let change = send_mode::set(&mut conn, &address, SendMode::Parallel, Waiting::Refuse, at(T0 + 1)?).await?;
    assert_eq!(change.held, 0, "seules les réponses sont comptées");
    assert_eq!(state(&pool).await?, (false, true, true, false, false, None));
    Ok(())
}

/// Une demande qui n'est plus ouverte (réponse partie, résolue, spam) ou une boîte coupée : l'accusé ne part pas.
#[tokio::test]
async fn ac_p1_t16_ack_waits_only_for_an_open_request() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = seed(&pool).await?;
    queued(&pool, &app).await?;
    for (closed, open) in [
        (
            "UPDATE conversations SET status = 'spam', status_by_kind = 'system'",
            "UPDATE conversations SET status = 'open', status_by_kind = NULL",
        ),
        ("UPDATE conversations SET status = 'pending'", "UPDATE conversations SET status = 'open'"),
        ("UPDATE mailboxes SET enabled = false", "UPDATE mailboxes SET enabled = true"),
        ("UPDATE mailboxes SET send_mode = 'parallel'", "UPDATE mailboxes SET send_mode = 'live'"),
    ] {
        sqlx::query(closed).execute(&pool).await?;
        assert_eq!(ack::claim(&app, &cap(), at(T0)?).await?, None, "{closed}");
        sqlx::query(open).execute(&pool).await?;
    }
    assert_eq!(ack::claim(&app, &cap(), at(T0 + DAY)?).await?, None, "trop vieux");
    assert!(ack::claim(&app, &cap(), at(T0 + DAY - 1)?).await?.is_some());
    Ok(())
}

/// Une réponse en cours d'écriture tient la demande : l'accusé ne la double pas, il attend le passage suivant.
#[tokio::test]
async fn ac_p1_t16_ack_waits_while_the_request_is_being_written() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = seed(&pool).await?;
    queued(&pool, &app).await?;
    let mut writing = app.begin().await?;
    sqlx::query("SELECT 1 FROM conversations FOR UPDATE").execute(&mut *writing).await?;
    assert_eq!(ack::claim(&app, &cap(), at(T0)?).await?, None);
    writing.rollback().await?;
    assert!(ack::claim(&app, &cap(), at(T0)?).await?.is_some());
    Ok(())
}

/// Une réponse retardée par sa boîte retient aussi les accusés de cette boîte ; un échec propre au message, non.
#[tokio::test]
async fn ac_p1_t16_ack_waits_for_a_reply_delayed_by_its_mailbox() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = seed(&pool).await?;
    queued(&pool, &app).await?;
    request(&pool, 2).await?;
    sqlx::query(
        "WITH m AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
                    SELECT id, 'public_reply', '0190a8f0-0000-7000-8000-00000000000a', 'Bonjour', 'queued'
                    FROM conversations ORDER BY number DESC LIMIT 1 RETURNING id)
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, attempts, next_attempt_at)
         SELECT 'send_email', 'send_email:' || id, '{}', id, 'omar@example.net', 1,
                'epoch'::timestamptz + $1::bigint * interval '1 microsecond' FROM m",
    )
    .bind(T0 + 1)
    .execute(&pool)
    .await?;
    for down in ["network", "tls", "smtp_transient", "smtp_transient:535", "smtp_transient:421"] {
        sqlx::query("UPDATE outbox SET send_error = $1 WHERE kind = 'send_email'").bind(down).execute(&pool).await?;
        assert_eq!(ack::claim(&app, &cap(), at(T0)?).await?, None, "{down}");
    }
    sqlx::query("UPDATE outbox SET send_error = 'smtp_transient:451' WHERE kind = 'send_email'").execute(&pool).await?;
    assert!(ack::claim(&app, &cap(), at(T0)?).await?.is_some());
    Ok(())
}

/// Un mot de passe refusé à un accusé retient toute la boîte, comme à une réponse ; refusé à une annonce, il retient les
/// accusés.
#[tokio::test]
async fn ac_p1_t16_refused_password_shared_with_replies_and_notices() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = seed(&pool).await?;
    queued(&pool, &app).await?;
    let mut first = ack::claim(&app, &cap(), at(T0)?).await?.ok_or("accusé")?;
    // Le nombre d'essais de la boîte est gardé, sans jamais épuiser la ligne.
    first.claimed.attempts = 9;
    let hour = Some(Duration::from_hours(1));
    assert!(ack::finish(&app, &cap(), &first, Some(("smtp_transient:535", hour)), at(T0)?).await?);
    let refusal = store::send::refusal(&app, &first.mailbox.address, None, at(T0 + 1)?).await?.ok_or("refus")?;
    assert_eq!((refusal.tries, refusal.waiting), (limits::OUTBOX_MAX_ATTEMPTS - 1, true));
    sqlx::query("DELETE FROM outbox").execute(&pool).await?;
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload, attempts, send_error, next_attempt_at)
         VALUES ('notify_agent', 'agent_login:1', '{}', 1, 'smtp_transient:535', 'epoch'::timestamptz + $1::bigint * interval '1 microsecond')",
    )
    .bind(T0 + 1)
    .execute(&pool)
    .await?;
    let other = request(&pool, 2).await?;
    assert_eq!(enqueue(&app, "omar@example.net", &other, T0).await?, Acked::Written);
    assert_eq!(ack::claim(&app, &cap(), at(T0)?).await?, None);
    assert!(ack::claim(&app, &cap(), at(T0 + 1)?).await?.is_some());
    Ok(())
}

#[tokio::test]
async fn ac_p1_t16_ack_outcomes_recorded() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = seed(&pool).await?;
    queued(&pool, &app).await?;
    let first = ack::claim(&app, &cap(), at(T0)?).await?.ok_or("première")?;
    let minute = Some(Duration::from_secs(60));
    assert!(ack::finish(&app, &cap(), &first, Some(("smtp_transient:451", minute)), at(T0)?).await?);
    assert_eq!(state(&pool).await?, (false, false, false, false, false, Some("smtp_transient:451".into())));
    assert_eq!(ack::claim(&app, &cap(), at(T0 + 59_999_999)?).await?, None, "avant la relance");
    let second = ack::claim(&app, &cap(), at(T0 + 60_000_000)?).await?.ok_or("seconde")?;
    assert_eq!(second.claimed.attempts, 2);
    assert!(ack::finish(&app, &cap(), &second, None, at(T0 + 60_000_001)?).await?);
    assert_eq!(state(&pool).await?, (true, false, false, false, false, None));
    assert!(!ack::finish(&app, &cap(), &second, Some(("network", None)), at(T0)?).await?, "déjà close");
    assert_eq!(ack::claim(&app, &cap(), at(T0 + 61_000_000)?).await?, None);
    // Un refus définitif clôt la ligne.
    let other = request(&pool, 2).await?;
    assert_eq!(enqueue(&app, "omar@example.net", &other, T0).await?, Acked::Written);
    let refused = ack::claim(&app, &cap(), at(T0)?).await?.ok_or("autre")?;
    assert!(ack::finish(&app, &cap(), &refused, Some(("smtp_permanent:550", None)), at(T0)?).await?);
    let ends: Vec<(bool, bool)> =
        sqlx::query_as("SELECT sent_at IS NOT NULL, dead_at IS NOT NULL FROM outbox ORDER BY dead_at NULLS FIRST")
            .fetch_all(&pool)
            .await?;
    assert_eq!(ends, [(true, false), (false, true)]);
    Ok(())
}

/// Au plus `OUTBOX_MAX_ATTEMPTS` tentatives.
#[tokio::test]
async fn ac_p1_t16_ack_attempts_are_bounded() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = seed(&pool).await?;
    queued(&pool, &app).await?;
    sqlx::query("UPDATE outbox SET attempts = $1")
        .bind(i32::try_from(limits::OUTBOX_MAX_ATTEMPTS)?)
        .execute(&pool)
        .await?;
    assert_eq!(ack::claim(&app, &cap(), at(T0)?).await?, None);
    Ok(())
}

/// Le balayage clôt un bail échu (« résultat inconnu », jamais renvoyé) et abandonne un accusé trop vieux ; avec un âge
/// nul (accusés éteints), tout ce qui attend est arrêté. Un envoi en cours n'est pas touché.
#[tokio::test]
async fn ac_p1_t16_sweep_ends_lost_and_stale_acks() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = seed(&pool).await?;
    queued(&pool, &app).await?;
    let max = limits::ACK_MAX_AGE;
    assert_eq!(ack::sweep(&app, &cap(), max, at(T0 + DAY - 1)?).await?, 0);
    assert_eq!(state(&pool).await?, WAITING);
    ack::claim(&app, &cap(), at(T0)?).await?.ok_or("réservé")?;
    let lease = i64::try_from(limits::OUTBOX_LEASE_SECS)? * 1_000_000;
    assert_eq!(ack::sweep(&app, &cap(), Duration::ZERO, at(T0 + lease - 1)?).await?, 0, "envoi en cours");
    assert_eq!(ack::sweep(&app, &cap(), max, at(T0 + lease)?).await?, 1);
    assert_eq!(state(&pool).await?, (false, false, false, true, false, Some("unknown_result".into())));

    sqlx::query("UPDATE outbox SET dead_at = NULL, send_error = NULL").execute(&pool).await?;
    assert_eq!(ack::sweep(&app, &cap(), max, at(T0 + DAY)?).await?, 1);
    assert_eq!(state(&pool).await?, (false, true, false, false, false, None));
    sqlx::query("UPDATE outbox SET cancelled_at = NULL").execute(&pool).await?;
    assert_eq!(ack::sweep(&app, &cap(), Duration::ZERO, at(T0)?).await?, 1);
    assert_eq!(state(&pool).await?, (false, true, false, false, false, None));
    assert_eq!(ack::claim(&app, &cap(), at(T0)?).await?, None);
    Ok(())
}

/// La remise laisse une trace : destinataire et empreinte au registre des envois, ligne d'audit sans adresse.
#[tokio::test]
async fn ac_p1_t16_ack_handover_is_traced() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = seed(&pool).await?;
    let message = queued(&pool, &app).await?;
    let claimed = ack::claim(&app, &cap(), at(T0)?).await?.ok_or("réservé")?;
    ack::handed(&app, &cap(), &claimed, None, &RawSha256::from_bytes([7; 32]), 321, at(T0)?).await?;
    let trace: (String, String, i64, i32) =
        sqlx::query_as("SELECT message_id::text, recipient, size_bytes, attempt FROM outbound_emails")
            .fetch_one(&pool)
            .await?;
    assert_eq!(trace, (message.clone(), "nadia@example.net".into(), 321, 1));
    let audit: Vec<(String, String, Option<String>, String)> =
        sqlx::query_as("SELECT actor_kind, action, target, details::text FROM audit.audit_log")
            .fetch_all(&pool)
            .await?;
    assert_eq!(audit, [("system".into(), "ack.handed".into(), Some(format!("message:{message}")), "{}".into())]);
    Ok(())
}

/// P2-T38a : un accusé part avec l'identifiant et le secret d'envoi de la boîte ; son `From` reste l'adresse de la boîte.
#[tokio::test]
async fn ac_p2_t38_acks_use_the_send_login() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = seed(&pool).await?;
    sqlx::query("UPDATE mailboxes SET smtp_user = 'apikey', smtp_secret_ref = 'mailbox-send'").execute(&pool).await?;
    queued(&pool, &app).await?;
    let smtp = ack::claim(&app, &cap(), at(T0)?).await?.ok_or("aucun accusé réservé")?.mailbox;
    let login = (smtp.address.as_str(), smtp.user.as_str(), smtp.secret_ref.as_str());
    assert_eq!(login, ("support@example.org", "apikey", "mailbox-send"));
    Ok(())
}

/// P1-T22n : l'accusé d'une demande sans langue connue prend la langue réglée, celle du moment de l'envoi.
#[tokio::test]
async fn ac_p1_t22_ack_of_an_unknown_language_follows_the_setting() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = seed(&pool).await?;
    queued(&pool, &app).await?;
    sqlx::query("UPDATE conversations SET language = NULL").execute(&pool).await?;
    sqlx::query("UPDATE team_settings SET responses_unknown_lang = 'es'").execute(&pool).await?;
    let claimed = ack::claim(&app, &cap(), at(T0)?).await?.ok_or("aucun accusé réservé")?;
    assert_eq!(claimed.language.as_deref(), Some("es"));
    Ok(())
}

/// La borne de l'heure tient aussi entre deux demandes simultanées : la seconde attend que la première soit écrite, la
/// compte, et ne prend pas la place qu'elle vient d'occuper.
#[tokio::test]
async fn ac_p1_t16_global_limit_holds_between_simultaneous_requests() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = seed(&pool).await?;
    let flood = sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload, recipient, created_at)
         SELECT 'ack_email', 'ack:' || n, '{}', 'x' || n || '@example.com', 'epoch'::timestamptz + $1::bigint * interval '1 microsecond'
         FROM generate_series(1, $2) AS n",
    )
    .bind(T0)
    .bind(i32::try_from(limits::ACK_MAX_PER_HOUR)? - 1)
    .execute(&pool)
    .await?;
    assert_eq!(flood.rows_affected(), u64::from(limits::ACK_MAX_PER_HOUR) - 1);
    let (message, next) = (request(&pool, 1).await?, request(&pool, 2).await?);
    let mut first = app.begin().await?;
    let nadia = to("nadia@example.net")?;
    let last =
        ack::enqueue(&mut first, AutoAcks::On, Some(&nadia), &message, MailboxId::parse(BOX)?, at(T0 + 1)?).await?;
    assert_eq!(last, Acked::Written, "la dernière place");
    let second = {
        let app = app.clone();
        let (omar, mailbox, now) = (to("omar@example.net")?, MailboxId::parse(BOX)?, at(T0 + 1)?);
        tokio::spawn(async move {
            let mut tx = app.begin().await?;
            let done = ack::enqueue(&mut tx, AutoAcks::On, Some(&omar), &next, mailbox, now).await?;
            tx.commit().await?;
            Ok::<_, store::conversation::RepoError>(done)
        })
    };
    testkit::db::wait_for_locks(&pool, 1).await?;
    first.commit().await?;
    assert_eq!(second.await??, Acked::Capped);
    Ok(())
}

/// Un travailleur revenu après son bail n'efface pas « résultat inconnu » : l'accusé reste clos, sans nouvel essai.
#[tokio::test]
async fn ac_p1_t16_late_outcome_never_reopens_a_lost_ack() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = seed(&pool).await?;
    queued(&pool, &app).await?;
    let claimed = ack::claim(&app, &cap(), at(T0)?).await?.ok_or("réservé")?;
    let late = at(T0 + i64::try_from(limits::OUTBOX_LEASE_SECS)? * 1_000_000)?;
    assert_eq!(ack::sweep(&app, &cap(), limits::ACK_MAX_AGE, late).await?, 1);
    let lost = (false, false, false, true, false, Some("unknown_result".into()));
    for outcome in [None, Some(("network", Some(Duration::from_mins(1)))), Some(("smtp_permanent:550", None))] {
        assert!(!ack::finish(&app, &cap(), &claimed, outcome, late).await?, "{outcome:?}");
        assert_eq!(state(&pool).await?, lost, "{outcome:?}");
    }
    assert_eq!(ack::claim(&app, &cap(), at(T0 + HOUR)?).await?, None);
    Ok(())
}

/// Une boîte en panne ne retient que ses propres accusés, pas ceux d'une autre.
#[tokio::test]
async fn ac_p1_t16_ack_not_held_by_another_mailbox() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = seed(&pool).await?;
    queued(&pool, &app).await?;
    let other = request(&pool, 2).await?;
    sqlx::query(
        "WITH b AS (UPDATE mailboxes SET enabled = true WHERE address = 'ancien@example.org' RETURNING id),
              c AS (UPDATE conversations SET mailbox_id = b.id FROM b
                    WHERE conversations.id = (SELECT conversation_id FROM messages WHERE id = $1::uuid) RETURNING conversations.id)
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, attempts, send_error, created_at, next_attempt_at)
         SELECT 'ack_email', 'ack:' || $1, '{}', $1::uuid, 'omar@example.net', 1, 'network',
                'epoch'::timestamptz + $2::bigint * interval '1 microsecond',
                'epoch'::timestamptz + ($2::bigint + 60000000) * interval '1 microsecond' FROM c",
    )
    .bind(&other)
    .bind(T0)
    .execute(&pool)
    .await?;
    let claimed = ack::claim(&app, &cap(), at(T0)?).await?.ok_or("retenu par la panne d'une autre boîte")?;
    assert_eq!((claimed.to.as_str(), claimed.mailbox.address.as_str()), ("nadia@example.net", "support@example.org"));
    Ok(())
}

/// Couper l'envoi d'une boîte ne touche ni l'accusé d'une autre boîte, ni celui en cours d'envoi, ni celui déjà clos.
#[tokio::test]
async fn ac_p1_t16_switch_to_parallel_leaves_other_acks_alone() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = seed(&pool).await?;
    queued(&pool, &app).await?;
    let mut conn = app.acquire().await?;
    for (address, change, back) in [
        ("ancien@example.org", "SELECT 1", "SELECT 1"),
        ("support@example.org", "UPDATE outbox SET lease_until = now()", "UPDATE outbox SET lease_until = NULL"),
        ("support@example.org", "UPDATE outbox SET sent_at = now()", "UPDATE outbox SET sent_at = NULL"),
        ("support@example.org", "UPDATE outbox SET dead_at = now(), send_error = 'network'", "SELECT 1"),
    ] {
        sqlx::query(change).execute(&pool).await?;
        let address = EmailAddress::parse(address)?;
        send_mode::set(&mut conn, &address, SendMode::Parallel, Waiting::Refuse, at(T0 + 1)?).await?;
        let held: i64 =
            sqlx::query_scalar("SELECT count(*) FROM outbox WHERE held_at IS NOT NULL OR cancelled_at IS NOT NULL")
                .fetch_one(&pool)
                .await?;
        assert_eq!(held, 0, "{address:?} {change}");
        send_mode::set(&mut conn, &address, SendMode::Live, Waiting::Refuse, at(T0 + 2)?).await?;
        sqlx::query(back).execute(&pool).await?;
    }
    Ok(())
}
