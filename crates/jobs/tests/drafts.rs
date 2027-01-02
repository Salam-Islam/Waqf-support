//! P1-T12f : la tâche de fond oublie les brouillons trop vieux et écrit sa ligne « passage ». Données inventées.

mod support;

use std::time::Duration;

use domain::limits;
use domain::timestamp::Timestamp;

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

#[tokio::test]
async fn ac_p1_t12_draft_purge_pass() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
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
    // Et celui de l'IA, même âge (P6-T5b2).
    sqlx::query(
        "WITH m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                    SELECT id, 'inbound', contact_id, 'Salam' FROM conversations RETURNING id, conversation_id),
              r AS (INSERT INTO ai_runs (conversation_id, message_id, requested_by, lang, model, rules_version, proposal,
                                         requested_at, started_at, finished_at)
                    SELECT m.conversation_id, m.id, a.id, 'fr', 'essai', 1, 'answer', t.at, t.at, t.at FROM m, agents a,
                           (SELECT 'epoch'::timestamptz + ($1 - ($2 + 1) * 1000000) * interval '1 microsecond' AS at) t
                    WHERE a.email = 'a@example.org' RETURNING id)
         INSERT INTO ai_drafts (run_id, body) SELECT id, 'Ancien' FROM r",
    )
    .bind(NOW)
    .bind(keep)
    .execute(&pool)
    .await?;
    // Et un essai de l'IA, même âge (P6-T7).
    sqlx::query(
        "INSERT INTO ai_sandbox (requested_by, requested_at, lang, question)
         SELECT id, 'epoch'::timestamptz + ($1 - ($2 + 1) * 1000000) * interval '1 microsecond', 'fr', 'Ancien' FROM agents
         WHERE email = 'a@example.org'",
    )
    .bind(NOW)
    .bind(keep)
    .execute(&pool)
    .await?;
    // Et une traduction, même âge (P6-T3).
    sqlx::query(
        "INSERT INTO ai_texts (kind, conversation_id, message_id, requested_by, requested_at, lang)
         SELECT 'message', m.conversation_id, m.id, a.id,
                'epoch'::timestamptz + ($1 - ($2 + 1) * 1000000) * interval '1 microsecond', 'fr'
         FROM messages m, agents a WHERE a.email = 'a@example.org'",
    )
    .bind(NOW)
    .bind(keep)
    .execute(&pool)
    .await?;
    // Et une étiquette proposée, même âge (P6-T4).
    sqlx::query(
        "INSERT INTO ai_tags (conversation_id, message_id, started_at, calls, input_used, output_used, model, rules_version)
         SELECT conversation_id, id, 'epoch'::timestamptz + ($1 - ($2 + 1) * 1000000) * interval '1 microsecond', 1, 1, 1, 'essai', 1
         FROM messages LIMIT 1",
    )
    .bind(NOW)
    .bind(keep)
    .execute(&pool)
    .await?;
    // Et une phrase de « Demander » lue, gardée moins longtemps (P1-T25b).
    sqlx::query(
        "INSERT INTO ai_orders (started_at, model, calls, input_used, output_used)
         VALUES ('epoch'::timestamptz + ($1 - ($2 + 1) * 1000000) * interval '1 microsecond', 'essai', 1, 1, 1)",
    )
    .bind(NOW)
    .bind(i64::try_from(limits::AI_ORDERS_KEEP.as_secs())?)
    .execute(&pool)
    .await?;
    let clock = testkit::FakeClock::new(Timestamp::from_unix_micros(NOW)?);
    let (capture, _guard) = support::Capture::install();
    let mut pause = StopAtFirst(Vec::new());
    jobs::drafts::run(&pool, &clock, &mut pause).await;
    assert_eq!(capture.passes(), [support::pass_line("INFO", "ok", 6, "purge_brouillons")]);
    assert_eq!(pause.0, [limits::DRAFT_PURGE_INTERVAL]);
    let left: Vec<String> = sqlx::query_scalar("SELECT body FROM drafts").fetch_all(&pool).await?;
    assert_eq!(left, ["Récent"]);
    let proposed: i64 = sqlx::query_scalar("SELECT count(*) FROM ai_drafts").fetch_one(&pool).await?;
    assert_eq!(proposed, 0);
    Ok(())
}
