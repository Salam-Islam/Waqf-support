//! Audit du 22 déc. 2026 (B9) : un email du registre absent de la file de traitement y est remis, et le journal le dit.
//! Données inventées.

mod support;

use std::time::Duration;

use domain::{Timestamp, limits};
use jobs::queue_check::run;
use sqlx::PgPool;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_796_205_600_000_000;
const LOST: &str = "emails stockés absents de la file de traitement : remis en file";

/// Pause simulée : note les délais demandés et arrête la boucle au second.
#[derive(Default)]
struct StopAtSecond(Vec<Duration>);

impl jobs::reception::Pause for StopAtSecond {
    fn pause(&mut self, delay: Duration) -> impl std::future::Future<Output = bool> + Send {
        self.0.push(delay);
        std::future::ready(self.0.len() < 2)
    }
}

/// `count` emails stockés, reçus `age` secondes avant `NOW`, numérotés à partir de `first`.
async fn stored(pool: &PgPool, first: i64, count: i64, age: i64) -> TestResult {
    sqlx::query(
        "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes, received_at)
         SELECT b.id, 'inbox', 1, n, 'stored', sha256(n::text::bytea), 100,
                'epoch'::timestamptz + $1 * interval '1 microsecond' - $2 * interval '1 second'
           FROM mailboxes b, generate_series($3, $3 + $4 - 1) n",
    )
    .bind(NOW)
    .bind(age)
    .bind(first)
    .bind(count)
    .execute(pool)
    .await?;
    Ok(())
}

async fn queued(pool: &PgPool) -> TestResult<Vec<i64>> {
    let sql = "SELECT i.uid FROM inbound_queue q JOIN inbound_emails i ON i.id = q.inbound_id ORDER BY i.uid";
    Ok(sqlx::query_scalar(sql).fetch_all(pool).await?)
}

async fn mailbox(pool: &PgPool) -> TestResult {
    let sql = "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
               VALUES ('support@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-support')";
    sqlx::query(sql).execute(pool).await?;
    Ok(())
}

#[tokio::test]
async fn ac_p1_t5_queue_check_requeues_lost_emails() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let grace = i64::try_from(limits::QUEUE_CHECK_GRACE.as_secs())?;
    // 1 à 4 : au-delà du délai ; 5 : à la limite. 1 a une issue, 2 est purgé, 3 est perdu, 4 est en file.
    stored(&pool, 1, 4, grace + 1).await?;
    stored(&pool, 5, 1, grace).await?;
    for sql in [
        "INSERT INTO inbound_outcomes (inbound_id, outcome) SELECT id, 'failed' FROM inbound_emails WHERE uid = 1",
        "INSERT INTO inbound_purges (inbound_id, reason) SELECT id, 'erasure' FROM inbound_emails WHERE uid = 2",
        "DELETE FROM inbound_queue q USING inbound_emails i WHERE i.id = q.inbound_id AND i.uid IN (3, 5)",
    ] {
        sqlx::query(sql).execute(&pool).await?;
    }
    assert_eq!(queued(&pool).await?, [4]);
    let app = sqlx::postgres::PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move { sqlx::query("SET ROLE app_rw").execute(conn).await.map(|_| ()) })
        })
        .connect_with((*pool.connect_options()).clone())
        .await?;
    let clock = testkit::FakeClock::new(Timestamp::from_unix_micros(NOW)?);
    let (capture, _guard) = support::Capture::install();
    let mut pause = StopAtSecond::default();
    run(&app, &clock, &mut pause).await;
    assert_eq!(queued(&pool).await?, [3, 4]);
    // Une seule alerte pour deux contrôles : le second ne trouve plus rien.
    let lines = capture.messages(LOST);
    let said: Vec<_> = lines.iter().map(|line| (line.get("level"), line.get("lost"))).collect();
    assert_eq!(said, [(Some(&"ERROR".to_owned()), Some(&"1".to_owned()))]);
    assert_eq!(pause.0, [limits::QUEUE_CHECK_INTERVAL; 2]);
    Ok(())
}

/// Un lot plein est suivi d'un nouveau contrôle une heure après, pas le lendemain ; une base en panne aussi.
#[tokio::test]
async fn ac_p1_t5_queue_check_is_bounded_and_retried() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let max = i64::from(limits::QUEUE_CHECK_BATCH_MAX);
    stored(&pool, 1, max + 1, 86_400).await?;
    sqlx::query("DELETE FROM inbound_queue").execute(&pool).await?;
    let clock = testkit::FakeClock::new(Timestamp::from_unix_micros(NOW)?);
    let (capture, _guard) = support::Capture::install();
    let mut pause = StopAtSecond::default();
    run(&pool, &clock, &mut pause).await;
    assert_eq!(pause.0, [limits::QUEUE_CHECK_GRACE, limits::QUEUE_CHECK_INTERVAL]);
    assert_eq!(i64::try_from(queued(&pool).await?.len())?, max + 1);
    let max = u64::from(limits::QUEUE_CHECK_BATCH_MAX);
    let passes =
        [support::pass_line("INFO", "ok", max, "controle_file"), support::pass_line("INFO", "ok", 1, "controle_file")];
    assert_eq!(capture.passes(), passes);
    sqlx::query("ALTER TABLE inbound_queue RENAME TO absente").execute(&pool).await?;
    let mut pause = StopAtSecond::default();
    run(&pool, &clock, &mut pause).await;
    assert_eq!(pause.0, [limits::QUEUE_CHECK_GRACE; 2]);
    Ok(())
}
