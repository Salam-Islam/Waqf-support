//! P2-T6a (relecture de la PR 305) : une réouverture est un message du client, écrit par la vraie réception
//! (`commit_inbound`, puis `decide` et `write_change`), lu par `store::report` au rôle `app_ro`. Ici parce que la
//! capacité de réception n'est permise qu'aux tests de `jobs` (`clippy.toml`). Données inventées, domaines `example.*`.

#[path = "support/inbound.rs"]
mod inbound;

use std::time::Duration;

use domain::Timestamp;
use domain::classify::Category;
use domain::report::{Period, Targets, WeekFigures};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const HOUR: i64 = 3_600_000_000;
const DAY: i64 = 24 * HOUR;
/// Lundi 7 décembre 2026, 0 h UTC.
const M: i64 = 1_796_601_600_000_000;

/// Une demande ouverte à `M` par le contact `nadia@example.net`, résolue par un agent à `M + 1 h`.
async fn resolved(pool: &PgPool) -> TestResult<String> {
    let id: String = sqlx::query_scalar(
        "WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'A', 'agent') RETURNING id),
              b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
                    VALUES ('support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support')
                    RETURNING id),
              c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'nadia@example.net', id FROM c)
         INSERT INTO conversations (contact_id, mailbox_id, channel, status, status_since, status_by_kind,
                                    status_by_agent, created_at)
         SELECT c.id, b.id, 'email', 'resolved', 'epoch'::timestamptz + $2 * interval '1 microsecond', 'agent', a.id,
                'epoch'::timestamptz + $1 * interval '1 microsecond'
         FROM a, b, c RETURNING id::text",
    )
    .bind(M)
    .bind(M + HOUR)
    .fetch_one(pool)
    .await?;
    journal(pool, &id, M + HOUR, "resolved", "agent").await?;
    Ok(id)
}

/// Un changement de statut dans le journal, par `actor`.
async fn journal(pool: &PgPool, id: &str, at: i64, status: &str, actor: &str) -> TestResult {
    sqlx::query(
        "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
         VALUES ($1::uuid, 'StatusChanged', jsonb_build_object('status', $2::text, 'since_us', $4, 'by_kind', $3::text),
                 $3, 'epoch'::timestamptz + $4 * interval '1 microsecond')",
    )
    .bind(id)
    .bind(status)
    .bind(actor)
    .bind(at)
    .execute(pool)
    .await?;
    Ok(())
}

async fn app_pool(pool: &PgPool, role: &str) -> TestResult<PgPool> {
    let options = pool.connect_options().as_ref().clone().options([("role", role)]);
    Ok(PgPoolOptions::new().max_connections(2).connect_with(options).await?)
}

async fn week(pool: &PgPool) -> TestResult<WeekFigures> {
    let ro = app_pool(pool, "app_ro").await?;
    let period = Period::ending_before(Timestamp::from_unix_micros(M + 7 * DAY + HOUR)?, 1)?;
    let targets = Targets { first_response: Duration::from_hours(24), resolution: Duration::from_hours(72) };
    let [week]: [WeekFigures; 1] =
        store::report::weekly(&ro, &period, &targets).await?.try_into().map_err(|_| "une semaine")?;
    Ok(week)
}

/// La demande est rouverte par l'agent, puis le client écrit (vraie réception) : comptée, même si elle était déjà
/// « ouverte ».
#[tokio::test]
async fn ac_p2_t6a_client_email_after_agent_reopen_counted() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = resolved(&pool).await?;
    journal(&pool, &id, M + DAY, "open", "agent").await?;
    sqlx::query(
        "UPDATE conversations SET status = 'open', status_by_kind = NULL, status_by_agent = NULL WHERE id = $1::uuid",
    )
    .bind(&id)
    .execute(&pool)
    .await?;
    let app = app_pool(&pool, "app_rw").await?;
    inbound::client_writes(&pool, &app, &id, M + 2 * DAY).await?;
    let week = week(&pool).await?;
    assert_eq!((week.resolution.count, week.reopened), (1, 1));
    Ok(())
}

/// Un rebond qui entre dans la demande résolue (vraie réception) n'écrit pas `MessageReceived` : non compté.
#[tokio::test]
async fn ac_p2_t6a_bounce_after_resolution_not_counted() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = resolved(&pool).await?;
    let app = app_pool(&pool, "app_rw").await?;
    inbound::email_enters(&pool, &app, &id, M + DAY, Category::Bounce).await?;
    let week = week(&pool).await?;
    assert_eq!((week.resolution.count, week.reopened), (1, 0));
    Ok(())
}
