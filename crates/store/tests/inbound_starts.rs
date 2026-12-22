//! P1-T18c : débuts de traitement d'un email comptés en base (`store::ingest::count_start`, `forget_start`), sous le
//! rôle de l'application. Emails synthétiques.

use domain::MailboxId;
use domain::limits::PROCESS_MAX_STARTS;
use sqlx::PgPool;
use store::ingest::{self, Pending};

type R<T> = Result<T, Box<dyn std::error::Error>>;

/// Deux emails stockés d'une boîte, lus comme le fait le traitement, et un pool au rôle `app_rw`.
async fn two_pending(pool: &PgPool) -> R<(PgPool, Vec<Pending>)> {
    let mailbox: String = sqlx::query_scalar(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('support@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-support') RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    for uid in [1_i64, 2] {
        sqlx::query(
            "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes)
             VALUES ($1::uuid, 'inbox', 1, $2, 'stored', $3, 2048)",
        )
        .bind(&mailbox)
        .bind(uid)
        .bind(vec![u8::try_from(uid)?; 32])
        .execute(pool)
        .await?;
    }
    let options = pool.connect_options().as_ref().clone().options([("role", "app_rw")]);
    let app = sqlx::postgres::PgPoolOptions::new().max_connections(2).connect_with(options).await?;
    let pending = ingest::pending(&mut *app.acquire().await?, &[MailboxId::parse(&mailbox)?], 10).await?;
    assert_eq!(pending.len(), 2);
    Ok((app, pending))
}

async fn starts(pool: &PgPool) -> R<Vec<i16>> {
    Ok(sqlx::query_scalar(
        "SELECT s.starts FROM inbound_starts s JOIN inbound_emails e ON e.id = s.inbound_id ORDER BY e.uid",
    )
    .fetch_all(pool)
    .await?)
}

/// Chaque début est compté pour son email seul, et oublié un par un ; oublier sans début ne passe pas sous zéro.
#[tokio::test]
async fn ac_p1_t18_starts_counted_and_forgotten_per_email() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, pending) = two_pending(&pool).await?;
    let [first, second] = pending.as_slice() else { return Err("deux emails attendus".into()) };
    ingest::forget_start(&app, first).await?;
    assert_eq!(starts(&pool).await?, Vec::<i16>::new(), "oublier un début jamais compté n'écrit rien");
    assert_eq!(ingest::count_start(&app, first).await?, 1);
    assert_eq!(ingest::count_start(&app, first).await?, 2);
    assert_eq!(ingest::count_start(&app, second).await?, 1);
    ingest::forget_start(&app, first).await?;
    assert_eq!(starts(&pool).await?, [1, 1]);
    ingest::forget_start(&app, first).await?;
    ingest::forget_start(&app, first).await?;
    assert_eq!(starts(&pool).await?, [0, 1]);
    assert_eq!(ingest::count_start(&app, first).await?, 1);
    Ok(())
}

/// Le compteur s'arrête juste au-delà du plafond : un email que l'on n'arrive pas à inscrire en échec (panne de la base)
/// ne le fait pas grossir sans fin.
#[tokio::test]
async fn ac_p1_t18_starts_stop_just_past_the_limit() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, pending) = two_pending(&pool).await?;
    let first = pending.first().ok_or("email attendu")?;
    let mut last = 0;
    for _ in 0..PROCESS_MAX_STARTS + 5 {
        last = ingest::count_start(&app, first).await?;
    }
    assert_eq!(last, PROCESS_MAX_STARTS + 1);
    assert_eq!(starts(&pool).await?, [i16::try_from(PROCESS_MAX_STARTS + 1)?]);
    Ok(())
}

/// L'application compte et oublie, rien d'autre : elle ne peut ni supprimer un compteur ni le rattacher à un autre email.
#[tokio::test]
async fn ac_p1_t18_starts_cannot_be_deleted_or_moved_by_the_app() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, pending) = two_pending(&pool).await?;
    let first = pending.first().ok_or("email attendu")?;
    ingest::count_start(&app, first).await?;
    for sql in ["DELETE FROM inbound_starts", "UPDATE inbound_starts SET inbound_id = uuidv7()"] {
        let error = sqlx::query(sql).execute(&app).await.err().ok_or("écriture acceptée")?;
        let code = error.as_database_error().and_then(|e| e.code().map(|c| c.into_owned()));
        assert_eq!(code.as_deref(), Some("42501"), "{sql}");
    }
    let error =
        sqlx::query("UPDATE inbound_starts SET starts = 101").execute(&pool).await.err().ok_or("101 accepté")?;
    assert_eq!(error.as_database_error().and_then(|e| e.code().map(|c| c.into_owned())).as_deref(), Some("23514"));
    Ok(())
}
