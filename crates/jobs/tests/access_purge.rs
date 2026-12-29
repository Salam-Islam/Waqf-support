//! Audit du 22 déc. 2026 (C1) : les sessions finies et les invitations expirées depuis plus de `ACCESS_TRACE_KEEP` sont
//! effacées par une tâche de fond, par lots. Données inventées.

mod support;

use std::time::Duration;

use domain::service_settings::{Kept, ServiceSettings};
use domain::{Timestamp, limits};
use sqlx::PgPool;
use store::service_settings::Live;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_796_205_600_000_000;
const DAY: i64 = 86_400;

/// Pause simulée : note le délai demandé et arrête la boucle.
struct StopAtFirst(Vec<Duration>);

impl jobs::reception::Pause for StopAtFirst {
    fn pause(&mut self, delay: Duration) -> impl std::future::Future<Output = bool> + Send {
        self.0.push(delay);
        std::future::ready(false)
    }
}

async fn agent(pool: &PgPool, email: &str) -> TestResult<String> {
    Ok(sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, 'X', 'agent') RETURNING id::text",
    )
    .bind(email)
    .fetch_one(pool)
    .await?)
}

/// Une session vue pour la dernière fois `seen` secondes avant `NOW`, qui expire ou est révoquée à ces instants.
async fn session(pool: &PgPool, agent: &str, name: &str, seen: i64, expired: i64, revoked: Option<i64>) -> TestResult {
    sqlx::query(
        "INSERT INTO sessions (id_hash, agent_id, user_agent, created_at, last_seen_at, expires_at, revoked_at)
         SELECT sha256($2::bytea), $1::uuid, $2, n - $3 * interval '1 second', n - $3 * interval '1 second',
                n - $4 * interval '1 second', n - $5 * interval '1 second'
         FROM (SELECT 'epoch'::timestamptz + $6 * interval '1 microsecond' AS n)",
    )
    .bind(agent)
    .bind(name)
    .bind(seen)
    .bind(expired)
    .bind(revoked)
    .bind(NOW)
    .execute(pool)
    .await?;
    Ok(())
}

async fn invitation(pool: &PgPool, by: &str, email: &str, expired: i64, used: bool) -> TestResult {
    sqlx::query(
        "INSERT INTO agent_invitations (token_hash, email, role, created_by, expires_at, used_at)
         SELECT sha256($2::text::bytea), $2, 'agent', $1::uuid, e, CASE WHEN $4 THEN e END
         FROM (SELECT 'epoch'::timestamptz + $5 * interval '1 microsecond' - $3 * interval '1 second' AS e)",
    )
    .bind(by)
    .bind(email)
    .bind(expired)
    .bind(used)
    .bind(NOW)
    .execute(pool)
    .await?;
    Ok(())
}

async fn names(pool: &PgPool, sql: &'static str) -> TestResult<Vec<String>> {
    Ok(sqlx::query_scalar(sql).fetch_all(pool).await?)
}

/// Seules les traces finies depuis plus de 30 jours partent ; la dernière session de chacun reste, car la page « Qui
/// peut quoi » en lit la dernière activité (revue des accès, G12).
#[tokio::test]
async fn ac_p2_t8b_old_sessions_and_invitations_purged() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let keep = i64::try_from(limits::ACCESS_TRACE_KEEP.as_secs())?;
    let (active, gone) = (agent(&pool, "a@example.org").await?, agent(&pool, "b@example.org").await?);
    session(&pool, &active, "ouverte", 60, -DAY, None).await?;
    session(&pool, &active, "expirée à la limite", keep + DAY, keep, None).await?;
    session(&pool, &active, "expirée trop vieille", keep + DAY, keep + 1, None).await?;
    session(&pool, &active, "révoquée à la limite", keep + 5, keep - DAY, Some(keep)).await?;
    session(&pool, &active, "révoquée trop vieille", keep + 5, keep - DAY, Some(keep + 1)).await?;
    session(&pool, &gone, "avant-dernière", 200 * DAY, 199 * DAY, None).await?;
    session(&pool, &gone, "dernière activité", 100 * DAY, 99 * DAY, None).await?;
    invitation(&pool, &active, "vivante@example.org", -DAY, false).await?;
    invitation(&pool, &active, "limite@example.org", keep, false).await?;
    invitation(&pool, &active, "jamais-venue@example.org", keep + 1, false).await?;
    invitation(&pool, &active, "venue@example.org", keep + 1, true).await?;

    let clock = testkit::FakeClock::new(Timestamp::from_unix_micros(NOW)?);
    let (capture, _guard) = support::Capture::install();
    let mut pause = StopAtFirst(Vec::new());
    jobs::access_purge::run(&pool, &Live::new(ServiceSettings::default()), &clock, &mut pause).await;
    assert_eq!(capture.passes(), [support::pass_line("INFO", "ok", 5, "purge_acces")]);
    assert_eq!(pause.0, [limits::ACCESS_PURGE_INTERVAL]);
    assert_eq!(
        names(&pool, "SELECT user_agent FROM sessions ORDER BY user_agent COLLATE \"C\"").await?,
        ["dernière activité", "expirée à la limite", "ouverte", "révoquée à la limite"]
    );
    assert_eq!(
        names(&pool, "SELECT email::text FROM agent_invitations ORDER BY email").await?,
        ["limite@example.org", "vivante@example.org"]
    );
    Ok(())
}

/// P2-T40b : la durée réglée à l'écran vaut au passage suivant, sans redémarrer ; réglages illisibles : rien n'est effacé.
#[tokio::test]
async fn ac_p2_t40_purge_follows_the_setting() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "a@example.org").await?;
    sqlx::query(
        "INSERT INTO bot_reports (block, reason, author_id, created_at, outcome, settled_by, settled_at)
         SELECT 1, 'outdated', $1::uuid, t, 'fixed', $1::uuid, t FROM (SELECT to_timestamp($2 / 1000000) - interval '40 days' AS t)",
    )
    .bind(&id)
    .bind(NOW)
    .execute(&pool)
    .await?;
    let clock = testkit::FakeClock::new(Timestamp::from_unix_micros(NOW)?);
    let live = Live::new(ServiceSettings::default());
    let (capture, _guard) = support::Capture::install();
    let left = async || -> TestResult<i64> {
        jobs::access_purge::run(&pool, &live, &clock, &mut StopAtFirst(Vec::new())).await;
        Ok(sqlx::query_scalar("SELECT count(*) FROM bot_reports").fetch_one(&pool).await?)
    };
    assert_eq!(left().await?, 1, "un an sans réglage");
    sqlx::query(
        "UPDATE service_settings SET auto_close_hours = 0, raw_days = 0, sent_file_days = 0, bot_report_days = 30",
    )
    .execute(&pool)
    .await?;
    sqlx::query("ALTER TABLE service_settings RENAME TO absente").execute(&pool).await?;
    assert_eq!(left().await?, 1);
    sqlx::query("ALTER TABLE absente RENAME TO service_settings").execute(&pool).await?;
    assert_eq!(left().await?, 0);
    let line = |level, outcome, count| support::pass_line(level, outcome, count, "purge_acces");
    assert_eq!(capture.passes(), [line("INFO", "ok", 0), line("WARN", "error", 0), line("INFO", "ok", 1)]);
    Ok(())
}

/// Un passage efface au plus un lot de chaque sorte ; le suivant continue. En `app_rw`, comme l'application.
#[tokio::test]
async fn ac_p2_t8b_access_purge_is_bounded() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "a@example.org").await?;
    let old = limits::ACCESS_PURGE_BATCH_MAX + 1;
    sqlx::query(
        "INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at)
         SELECT sha256(n::text::bytea), $1::uuid, t, t, t + interval '1 day'
         FROM (SELECT n, '2026-01-01 00:00+00'::timestamptz + n * interval '1 second' AS t
               FROM generate_series(0, $2) AS n)",
    )
    .bind(&id)
    .bind(old)
    .execute(&pool)
    .await?;
    let options = (*pool.connect_options()).clone().options([("role", "app_rw")]);
    let app = sqlx::postgres::PgPoolOptions::new().connect_with(options).await?;
    let now = Timestamp::from_unix_micros(NOW)?;
    let batch = u64::try_from(limits::ACCESS_PURGE_BATCH_MAX)?;
    let mut done = Vec::new();
    for _ in 0..3 {
        done.push(store::access_purge::purge(&app, Kept::default(), now).await?);
    }
    assert_eq!(done, [batch, 1, 0], "la dernière session reste");
    Ok(())
}
