//! Un brut purgé pendant que son email est traité (P2-T8b1-suite) : `commit_inbound` relit la purge dans sa transaction. Dans
//! `store`, pour que la mutation de `store::ingest` le lance ; le reste de `commit_inbound` est testé dans `testkit`.

use domain::auth::AuthResults;
use domain::bounce::BounceOutcome;
use domain::classify::Category;
use domain::parsed::{IdempotenceKey, KeyAuth, ParsedEmail, Sender};
use domain::threading::{SenderCheck, ThreadDecision, ThreadVia};
use domain::{AckId, EmailAddress, Timestamp};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::conversation::RepoError;
use store::ingest::{Ingested, Pending, Received, ReceptionCaps, commit_inbound, pending, recent_from_sender};
use testkit::reception_capability;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_796_205_600_000_000; // 2026-12-02 10:00 UTC
const FROM: &str = "fidele@example.net";

fn email(message_id: &str, from: &str) -> ParsedEmail {
    ParsedEmail {
        message_id: Some(message_id.into()),
        key: IdempotenceKey::MessageId { id: message_id.into(), from: from.into(), auth: KeyAuth::Unverified },
        in_reply_to: vec![],
        references: vec![],
        from: Sender {
            raw: Some(from.into()),
            display_name: Some("Fidèle".into()),
            address: EmailAddress::parse(from).ok(),
        },
        recipients: vec!["support@example.org".into()],
        subject: "Horaires de vendredi".into(),
        date: None,
        classification_headers: vec![],
        report: None,
        text: Some("Salam, une question.".into()),
        html: None,
        attachments: vec![],
        auth: AuthResults::Unknown,
        suspicion: vec![],
        dsn: None,
        language: None,
    }
}

fn caps() -> ReceptionCaps {
    ReceptionCaps {
        open: reception_capability(),
        status: reception_capability(),
        language: reception_capability(),
        routing: reception_capability(),
        priority: reception_capability(),
    }
}

/// Le pool de l'application : chaque connexion agit en `app_rw`.
async fn app_pool(pool: &PgPool) -> TestResult<PgPool> {
    let options = (*pool.connect_options()).clone();
    let app = PgPoolOptions::new().after_connect(|conn, _| {
        Box::pin(async move {
            sqlx::query("SET ROLE app_rw").execute(conn).await?;
            Ok(())
        })
    });
    Ok(app.connect_with(options).await?)
}

/// Une boîte et `count` emails stockés, dans l'ordre d'arrivée.
async fn stored(pool: &PgPool, count: i64) -> TestResult<Vec<Pending>> {
    let mailbox: String = sqlx::query_scalar(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('support@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-support') RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    sqlx::query(
        "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes, received_at)
         SELECT $1::uuid, 'inbox', 1, n, 'stored', sha256(n::text::bytea), 100, now() + n * interval '1 second'
           FROM generate_series(1, $2) n",
    )
    .bind(&mailbox)
    .bind(count)
    .execute(pool)
    .await?;
    Ok(pending(&mut *pool.acquire().await?, &[domain::ids::MailboxId::parse(&mailbox)?], 100).await?)
}

async fn ingest(
    app: &PgPool,
    p: &Pending,
    email: &ParsedEmail,
    category: Category,
    thread: ThreadDecision,
) -> Result<Ingested, RepoError> {
    let now = Timestamp::from_unix_micros(NOW).map_err(|_| RepoError::Corrupt)?;
    commit_inbound(
        app,
        Received {
            pending: p,
            email,
            category,
            thread,
            now,
            html_clean: None,
            files: &[],
            acks: store::ack::AutoAcks::Off,
        },
        caps(),
    )
    .await
}

async fn count(pool: &PgPool, sql: &'static str) -> TestResult<i64> {
    Ok(sqlx::query_scalar(sql).fetch_one(pool).await?)
}

/// Le brut est purgé (effacement d'un contact) pendant que le traitement a déjà l'email en main : ni message, ni contact,
/// ni issue, que la purge soit validée avant l'écriture ou pendant (l'écriture l'attend). Un doublon non plus.
#[tokio::test]
async fn ac_p2_t8b_raw_purged_in_hand_creates_nothing() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let emails = stored(&pool, 4).await?;
    let [before, during, first, twin] = emails.as_slice() else { return Err("quatre emails attendus".into()) };
    let app = app_pool(&pool).await?;
    let purge = "INSERT INTO inbound_purges (inbound_id, reason) VALUES ($1::uuid, 'erasure')";
    let kept = ingest(&app, first, &email("un@example.net", FROM), Category::Human, ThreadDecision::New).await?;
    assert!(matches!(kept, Ingested::Message { .. }), "un brut en place est enregistré : {kept:?}");

    for (purged, id) in [(before, "deux@example.net"), (twin, "un@example.net")] {
        sqlx::query(purge).bind(purged.id()).execute(&pool).await?;
        let got = ingest(&app, purged, &email(id, FROM), Category::Human, ThreadDecision::New).await?;
        assert_eq!(got, Ingested::AlreadyDone, "{id}");
    }

    let mut open = pool.begin().await?;
    sqlx::query(purge).bind(during.id()).execute(&mut *open).await?;
    let (writer, in_hand) = (app.clone(), during.clone());
    let late = tokio::spawn(async move {
        let email = email("trois@example.net", "autre@example.net");
        ingest(&writer, &in_hand, &email, Category::Human, ThreadDecision::New).await
    });
    let waiting =
        "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'";
    for _ in 0..500 {
        if late.is_finished() || count(&pool, waiting).await? > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(!late.is_finished(), "l'écriture attend la purge en cours");
    open.commit().await?;
    assert_eq!(late.await??, Ingested::AlreadyDone);

    for (table, expected) in [
        ("SELECT count(*) FROM messages", 1),
        ("SELECT count(*) FROM contacts", 1),
        ("SELECT count(*) FROM inbound_outcomes", 1),
        ("SELECT count(*) FROM inbound_queue", 0),
    ] {
        assert_eq!(count(&pool, table).await?, expected, "{table}");
    }
    Ok(())
}

/// L'avis d'un accusé entre dans la demande sans la faire remonter ; un email de la personne, si (P1-T16c).
#[tokio::test]
async fn ac_p1_t16_ack_bounce_leaves_the_request_in_place() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let emails = stored(&pool, 3).await?;
    let [first, notice, follow_up] = emails.as_slice() else { return Err("trois emails attendus".into()) };
    let app = app_pool(&pool).await?;
    let opened = ingest(&app, first, &email("un@example.net", FROM), Category::Human, ThreadDecision::New).await?;
    let Ingested::Message { conversation, .. } = opened else { return Err(format!("{opened:?}").into()) };
    sqlx::query("UPDATE conversations SET updated_at = 'epoch'").execute(&pool).await?;
    let moved = "SELECT count(*) FROM conversations WHERE updated_at > 'epoch'";

    let ack = AckId::parse("0190a8f0-0000-7000-8000-0000000000a7")?;
    let bounce = ThreadDecision::AckBounce { conversation, ack, outcome: BounceOutcome::Delayed };
    let from = "mailer-daemon@example.org";
    ingest(&app, notice, &email("deux@example.net", from), Category::Bounce, bounce).await?;
    assert_eq!(count(&pool, "SELECT count(*) FROM messages").await?, 2, "l'avis est dans la demande");
    assert_eq!(count(&pool, moved).await?, 0);
    let named = "SELECT count(*) FROM email_meta WHERE category = 'ack_bounce'";
    assert_eq!(count(&pool, named).await?, 1, "seul l'avis porte cette catégorie");

    let attach = ThreadDecision::Attach { conversation, via: ThreadVia::Token, sender: SenderCheck::Contact };
    ingest(&app, follow_up, &email("trois@example.net", FROM), Category::Human, attach).await?;
    assert_eq!(count(&pool, moved).await?, 1);
    Ok(())
}

/// Le débit d'un expéditeur se compte sur l'heure écoulée : ni ses emails plus anciens (un habitué passerait pour une
/// boucle), ni ceux d'après.
#[tokio::test]
async fn ac_p1_t5_loop_rate_counts_only_the_last_hour() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let emails = stored(&pool, 1).await?;
    let first = emails.first().ok_or("un email attendu")?;
    let app = app_pool(&pool).await?;
    ingest(&app, first, &email("un@example.net", FROM), Category::Human, ThreadDecision::New).await?;
    let received = count(&pool, "SELECT (extract(epoch FROM received_at) * 1000000)::bigint FROM email_meta").await?;
    let hour = 3_600_000_000;
    for (after, expected) in [(-1, 0), (0, 1), (hour - 1, 1), (hour, 0)] {
        let now = Timestamp::from_unix_micros(received + after)?;
        let recent = recent_from_sender(&mut *app.acquire().await?, FROM, false, now).await?;
        assert_eq!(recent, expected, "{after} µs après");
    }
    Ok(())
}
