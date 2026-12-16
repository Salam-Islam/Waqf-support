//! P1-T12f : la tâche de fond oublie les brouillons trop vieux et écrit sa ligne « passage ». Données inventées.

mod support;

use std::time::Duration;

use domain::limits;
use domain::timestamp::Timestamp;
use sqlx::PgPool;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_796_205_600_000_000;

/// Pause simulée : note le délai demandé et arrête la boucle.
struct StopAtFirst(Vec<Duration>);

impl jobs::reception::Pause for StopAtFirst {
    fn pause(&mut self, delay: Duration) -> impl std::future::Future<Output = bool> + Send {
        self.0.push(delay);
        std::future::ready(false)
    }
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t12_draft_purge_pass(pool: PgPool) -> TestResult {
    let keep = i64::try_from(limits::DRAFT_KEEP.as_secs())?;
    // Deux brouillons : l'un enregistré il y a plus de `DRAFT_KEEP`, l'autre juste à la limite.
    sqlx::query(
        "WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'A', 'agent') RETURNING id),
              b AS (INSERT INTO agents (email, display_name, role) VALUES ('b@example.org', 'B', 'agent') RETURNING id),
              c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id),
              v AS (INSERT INTO conversations (contact_id, channel, status, status_since)
                    SELECT id, 'email', 'open', now() FROM c RETURNING id)
         INSERT INTO drafts (conversation_id, agent_id, body, base_version, updated_at)
         SELECT v.id, a.id, 'Ancien', 0, 'epoch'::timestamptz + ($1 - ($2 + 1) * 1000000) * interval '1 microsecond' FROM v, a
         UNION ALL
         SELECT v.id, b.id, 'Récent', 0, 'epoch'::timestamptz + ($1 - $2 * 1000000) * interval '1 microsecond' FROM v, b",
    )
    .bind(NOW)
    .bind(keep)
    .execute(&pool)
    .await?;
    let clock = testkit::FakeClock::new(Timestamp::from_unix_micros(NOW)?);
    let (capture, _guard) = support::Capture::install();
    let mut pause = StopAtFirst(Vec::new());
    jobs::drafts::run(&pool, &clock, &mut pause).await;
    assert_eq!(capture.passes(), [support::pass_line("INFO", "ok", 1, "purge_brouillons")]);
    assert_eq!(pause.0, [limits::DRAFT_PURGE_INTERVAL]);
    let left: Vec<String> = sqlx::query_scalar("SELECT body FROM drafts").fetch_all(&pool).await?;
    assert_eq!(left, ["Récent"]);
    Ok(())
}
