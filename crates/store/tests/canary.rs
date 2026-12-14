//! P2-T17 : sondes de l'email canari (`store::canary`), sous le rôle de l'application. Données synthétiques.

use domain::MailboxId;
use domain::canary::ProbeToken;
use domain::limits::CANARY_TOKEN_BYTES;
use domain::timestamp::Timestamp;
use sqlx::PgPool;
use store::canary;
use store::ingest::{self, Pending};

type R<T> = Result<T, Box<dyn std::error::Error>>;

fn at(seconds: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros((1_800_000_000 + seconds) * 1_000_000)?)
}

fn token(byte: u8) -> ProbeToken {
    ProbeToken::from_bytes([byte; CANARY_TOKEN_BYTES])
}

async fn mailbox(pool: &PgPool, name: &str) -> R<MailboxId> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ($1 || '@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-' || $1) RETURNING id::text",
    )
    .bind(name)
    .fetch_one(pool)
    .await?;
    Ok(MailboxId::parse(&id)?)
}

/// Un pool au rôle `app_rw`, et `count` emails stockés de la boîte, lus comme le fait le traitement.
async fn stored(pool: &PgPool, mailbox: MailboxId, count: u8) -> R<(PgPool, Vec<Pending>)> {
    for uid in 1..=count {
        sqlx::query(
            "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes)
             VALUES ($1::uuid, 'inbox', 1, $2, 'stored', $3, 2048)",
        )
        .bind(mailbox.to_string())
        .bind(i64::from(uid))
        .bind(vec![uid; 32])
        .execute(pool)
        .await?;
    }
    let options = pool.connect_options().as_ref().clone().options([("role", "app_rw")]);
    let app = sqlx::postgres::PgPoolOptions::new().max_connections(2).connect_with(options).await?;
    let pending = ingest::pending(&mut *app.acquire().await?, &[mailbox], 10).await?;
    assert_eq!(pending.len(), usize::from(count));
    Ok((app, pending))
}

async fn outcomes(pool: &PgPool) -> R<Vec<String>> {
    Ok(sqlx::query_scalar("SELECT outcome FROM inbound_outcomes ORDER BY inbound_id").fetch_all(pool).await?)
}

/// Une sonde inscrite puis relevée est marquée vue, avec l'heure et l'email, et l'email reçoit l'issue `canary` ; il
/// n'attend plus de traitement. Le même jeton dans un second email n'est plus une sonde.
#[sqlx::test(migrations = "./migrations")]
async fn ac_p2_t17_probe_is_seen_once(pool: PgPool) -> R<()> {
    let mailbox = mailbox(&pool, "support").await?;
    let (app, pending) = stored(&pool, mailbox, 2).await?;
    let [first, second] = pending.as_slice() else { return Err("deux emails attendus".into()) };
    canary::record_sent(&app, mailbox, &token(1), at(0)?).await?;
    let before: (i64, Option<i64>) =
        sqlx::query_as("SELECT count(*), count(seen_at) FROM canary_probes").fetch_one(&pool).await?;
    assert_eq!(before, (1, Some(0)), "inscrite, pas encore vue");
    assert!(canary::seen(&app, first, &token(1), at(90)?).await?);
    let seen: (i64, bool) = sqlx::query_as(
        "SELECT (extract(epoch FROM seen_at - sent_at))::bigint, inbound_id = $1::uuid FROM canary_probes",
    )
    .bind(first.id())
    .fetch_one(&pool)
    .await?;
    assert_eq!(seen, (90, true));
    assert_eq!(outcomes(&pool).await?, ["canary"]);
    assert_eq!(ingest::pending(&mut *app.acquire().await?, &[mailbox], 10).await?, std::slice::from_ref(second));
    assert!(!canary::seen(&app, second, &token(1), at(120)?).await?, "jeton rejoué");
    assert!(!canary::seen(&app, first, &token(1), at(120)?).await?, "email déjà classé");
    assert_eq!(outcomes(&pool).await?, ["canary"], "rien d'autre n'est écrit");
    Ok(())
}

/// Un jeton que l'outil n'a jamais envoyé, ou envoyé par une autre boîte, n'est pas une sonde : rien n'est écrit.
#[sqlx::test(migrations = "./migrations")]
async fn ac_p2_t17_unknown_or_foreign_token_is_not_a_probe(pool: PgPool) -> R<()> {
    let mailbox_a = mailbox(&pool, "support").await?;
    let mailbox_b = mailbox(&pool, "contact").await?;
    let (app, pending) = stored(&pool, mailbox_a, 1).await?;
    let [email] = pending.as_slice() else { return Err("un email attendu".into()) };
    canary::record_sent(&app, mailbox_b, &token(2), at(0)?).await?;
    canary::record_sent(&app, mailbox_a, &token(5), at(0)?).await?;
    assert!(!canary::seen(&app, email, &token(9), at(60)?).await?, "jeton inconnu");
    assert!(!canary::seen(&app, email, &token(2), at(60)?).await?, "sonde d'une autre boîte");
    assert!(outcomes(&pool).await?.is_empty());
    let unseen: i64 =
        sqlx::query_scalar("SELECT count(*) FROM canary_probes WHERE seen_at IS NULL").fetch_one(&pool).await?;
    assert_eq!(unseen, 2);
    Ok(())
}

/// Un email qui a déjà une issue (traité ailleurs entre-temps) ne consomme pas la sonde.
#[sqlx::test(migrations = "./migrations")]
async fn ac_p2_t17_email_already_decided_does_not_consume_the_probe(pool: PgPool) -> R<()> {
    let mailbox = mailbox(&pool, "support").await?;
    let (app, pending) = stored(&pool, mailbox, 1).await?;
    let [email] = pending.as_slice() else { return Err("un email attendu".into()) };
    canary::record_sent(&app, mailbox, &token(3), at(0)?).await?;
    ingest::record(&app, email, ingest::NotIngested::Failed, None).await?;
    assert!(!canary::seen(&app, email, &token(3), at(60)?).await?);
    assert_eq!(outcomes(&pool).await?, ["failed"]);
    let unseen: i64 =
        sqlx::query_scalar("SELECT count(*) FROM canary_probes WHERE seen_at IS NULL").fetch_one(&pool).await?;
    assert_eq!(unseen, 1);
    Ok(())
}

/// L'application ne peut ni réécrire une sonde (jeton, heure d'envoi, boîte), ni défaire une sonde vue ; la base ne
/// garde que l'empreinte du jeton, jamais le jeton.
#[sqlx::test(migrations = "./migrations")]
async fn ac_p2_t17_app_cannot_rewrite_a_probe(pool: PgPool) -> R<()> {
    let mailbox = mailbox(&pool, "support").await?;
    let (app, pending) = stored(&pool, mailbox, 1).await?;
    let [email] = pending.as_slice() else { return Err("un email attendu".into()) };
    canary::record_sent(&app, mailbox, &token(4), at(0)?).await?;
    let kept: Vec<u8> = sqlx::query_scalar("SELECT token_hash FROM canary_probes").fetch_one(&pool).await?;
    assert_ne!(kept, token(4).as_bytes(), "empreinte, pas le jeton");
    for sql in [
        "UPDATE canary_probes SET token_hash = sha256('x')",
        "UPDATE canary_probes SET sent_at = now()",
        "UPDATE canary_probes SET mailbox_id = mailbox_id",
    ] {
        let error = sqlx::query(sql).execute(&app).await.err().ok_or(sql)?;
        assert_eq!(error.as_database_error().and_then(|e| e.code()).as_deref(), Some("42501"), "{sql}");
    }
    assert!(canary::seen(&app, email, &token(4), at(60)?).await?);
    let error = sqlx::query("UPDATE canary_probes SET seen_at = NULL, inbound_id = NULL")
        .execute(&app)
        .await
        .err()
        .ok_or("sonde vue défaite")?;
    assert_eq!(error.as_database_error().and_then(|e| e.code()).as_deref(), Some("23000"));
    Ok(())
}

/// Une sonde plus vieille que `CANARY_PROBE_MAX_AGE` n'est plus reconnue : l'email qui porte son jeton suit le chemin
/// ordinaire. Juste avant la limite, elle l'est encore.
#[sqlx::test(migrations = "./migrations")]
async fn ac_p2_t17_probe_older_than_the_limit_is_not_seen(pool: PgPool) -> R<()> {
    let age = i64::try_from(domain::limits::CANARY_PROBE_MAX_AGE.as_secs())?;
    let mailbox = mailbox(&pool, "support").await?;
    let (app, pending) = stored(&pool, mailbox, 2).await?;
    let [first, second] = pending.as_slice() else { return Err("deux emails attendus".into()) };
    canary::record_sent(&app, mailbox, &token(6), at(0)?).await?;
    canary::record_sent(&app, mailbox, &token(7), at(0)?).await?;
    assert!(!canary::seen(&app, first, &token(6), at(age)?).await?, "à la limite : trop vieille");
    assert!(outcomes(&pool).await?.is_empty());
    assert!(canary::seen(&app, second, &token(7), at(age - 1)?).await?, "une seconde avant la limite");
    Ok(())
}

/// L'application n'inscrit qu'une sonde jamais vue : elle ne peut pas en créer une déjà « vue ».
#[sqlx::test(migrations = "./migrations")]
async fn ac_p2_t17_app_cannot_insert_a_seen_probe(pool: PgPool) -> R<()> {
    let mailbox = mailbox(&pool, "support").await?;
    let (app, _) = stored(&pool, mailbox, 1).await?;
    let error = sqlx::query(
        "INSERT INTO canary_probes (mailbox_id, token_hash, sent_at, seen_at, inbound_id)
         SELECT mailbox_id, sha256('x'), now(), now(), id FROM inbound_emails",
    )
    .execute(&app)
    .await
    .err()
    .ok_or("sonde déjà vue inscrite")?;
    assert_eq!(error.as_database_error().and_then(|e| e.code()).as_deref(), Some("42501"));
    Ok(())
}
