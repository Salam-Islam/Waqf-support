//! P2-T31 : une réponse en échec définitif avertit son auteur, sinon l'agent assigné (F-MAIL-OUT-1), dans la transaction
//! de l'échec. La non-remise passe par la même écriture (`testkit/tests/bounce.rs`). Données inventées.

use std::time::Duration;

use domain::Timestamp;
use domain::notice::Notice;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::{notices, send};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AUTHOR: &str = "0190a8f0-0000-7000-8000-00000000000a";
const OTHER: &str = "0190a8f0-0000-7000-8000-00000000000b";
const NOW: i64 = 1_796_000_000_000_000;

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

async fn run(pool: &PgPool, sql: &'static str) -> R {
    sqlx::raw_sql(sql).execute(pool).await?;
    Ok(())
}

/// Une réponse en file d'une demande en attente, assignée à `OTHER`. Rend le pool `app_rw`.
async fn fixture(pool: &PgPool) -> R<PgPool> {
    run(
        pool,
        "INSERT INTO agents (id, email, display_name, role) VALUES
           ('0190a8f0-0000-7000-8000-00000000000a', 'a@example.org', 'Aïcha', 'agent'),
           ('0190a8f0-0000-7000-8000-00000000000b', 'b@example.org', 'Bilal', 'agent');
         INSERT INTO mailboxes (id, address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
           VALUES ('0190a8f0-0000-7000-8000-0000000000b1', 'support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support');
         INSERT INTO contacts (id) VALUES ('0190a8f0-0000-7000-8000-0000000000d1');
         INSERT INTO conversations (id, contact_id, mailbox_id, channel, status, status_since, assignee_id)
           VALUES ('0190a8f0-0000-7000-8000-0000000000c1', '0190a8f0-0000-7000-8000-0000000000d1',
                   '0190a8f0-0000-7000-8000-0000000000b1', 'email', 'pending', now(), '0190a8f0-0000-7000-8000-00000000000b');
         INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery)
           VALUES ('0190a8f0-0000-7000-8000-0000000000e1', '0190a8f0-0000-7000-8000-0000000000c1', 'public_reply',
                   '0190a8f0-0000-7000-8000-00000000000a', 'Texte secret', 'queued');
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, not_before, next_attempt_at)
           VALUES ('send_email', 'send_email:e1', '{}', '0190a8f0-0000-7000-8000-0000000000e1', 'nadia@example.net',
                   'epoch', 'epoch')",
    )
    .await?;
    Ok(PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app_rw").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await?)
}

async fn fail(app: &PgPool, retry: Option<Duration>) -> R {
    let cap = testkit::send_worker_capability();
    let claimed = send::claim(app, &cap, now()?).await?.ok_or("réponse réservée")?;
    send::finish_failed(app, cap, &claimed, "smtp_permanent:550", retry, now()?).await?;
    Ok(())
}

/// Comptes prévenus, dans l'ordre.
async fn told(pool: &PgPool) -> R<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT payload->>'agent_id' FROM outbox
         WHERE kind = 'notify_agent' AND payload->>'template' = 'conversation_reply_failed' ORDER BY id",
    )
    .fetch_all(pool)
    .await?)
}

#[tokio::test]
async fn ac_p2_t31_final_failure_warns_the_author_without_any_content() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    fail(&app, None).await?;
    assert_eq!(told(&pool).await?, [AUTHOR]);
    let payload: String = sqlx::query_scalar(
        "SELECT string_agg(k, ',' ORDER BY k) FROM outbox, jsonb_object_keys(payload) k WHERE kind = 'notify_agent'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(payload, "about,agent_id,at_us,conversation,template");
    let claimed = notices::claim(&app, &testkit::send_worker_capability(), now()?).await?.ok_or("avis")?;
    assert_eq!((claimed.notice, claimed.to.as_str()), (Notice::ReplyFailed, "a@example.org"));
    assert!(claimed.conversation.is_some());
    Ok(())
}

#[tokio::test]
async fn ac_p2_t31_provisional_failure_warns_nobody() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    fail(&app, Some(Duration::from_secs(60))).await?;
    assert!(told(&pool).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn ac_p2_t31_unknown_result_warns_the_author() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    let cap = testkit::send_worker_capability();
    send::claim(&app, &cap, now()?).await?.ok_or("réponse réservée")?;
    let later = Timestamp::from_unix_micros(NOW + 86_400_000_000)?;
    let lost = send::lost(&app, &cap, later).await?;
    send::finish_lost(&app, cap, lost.first().ok_or("bail échu")?, later).await?;
    assert_eq!(told(&pool).await?, [AUTHOR]);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t31_one_warning_per_reply() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    fail(&app, None).await?;
    // Renvoyée par un humain, puis en échec de nouveau.
    run(
        &pool,
        "UPDATE messages SET delivery = 'queued';
         UPDATE conversations SET status = 'pending';
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, not_before, next_attempt_at)
           VALUES ('send_email', 'send_email:e2', '{}', '0190a8f0-0000-7000-8000-0000000000e1', 'nadia@example.net',
                   'epoch', 'epoch')",
    )
    .await?;
    fail(&app, None).await?;
    let delivery: String = sqlx::query_scalar("SELECT delivery::text FROM messages").fetch_one(&pool).await?;
    assert_eq!(delivery, "failed");
    assert_eq!(told(&pool).await?, [AUTHOR]);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t31_gone_author_hands_the_warning_to_the_assignee() -> R {
    for gone in [
        "UPDATE agents SET disabled_at = now() WHERE email = 'a@example.org'",
        "UPDATE agents SET role = 'viewer' WHERE email = 'a@example.org'",
    ] {
        let (pool, _db) = testkit::db::fresh().await?;
        let app = fixture(&pool).await?;
        run(&pool, gone).await?;
        fail(&app, None).await?;
        assert_eq!(told(&pool).await?, [OTHER], "{gone}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p2_t31_nobody_to_warn() -> R {
    for assignee in [
        "UPDATE conversations SET assignee_id = NULL",
        "UPDATE agents SET disabled_at = now() WHERE email = 'b@example.org'",
        "UPDATE agents SET role = 'viewer' WHERE email = 'b@example.org'",
    ] {
        let (pool, _db) = testkit::db::fresh().await?;
        let app = fixture(&pool).await?;
        run(&pool, "UPDATE agents SET disabled_at = now() WHERE email = 'a@example.org'").await?;
        run(&pool, assignee).await?;
        fail(&app, None).await?;
        assert!(told(&pool).await?.is_empty(), "{assignee}");
    }
    Ok(())
}

/// F-NOTIF-2 : l'auteur qui refuse cet avis laisse sa place à l'agent assigné ; si tous deux refusent, rien.
#[tokio::test]
async fn ac_p2_t12_muted_reply_failure_goes_to_who_still_wants_it() -> R {
    for (both, expected) in [(false, vec![OTHER]), (true, vec![])] {
        let (pool, _db) = testkit::db::fresh().await?;
        let app = fixture(&pool).await?;
        sqlx::query("UPDATE agents SET muted_notices = '{conversation_reply_failed}' WHERE id = $1::uuid OR $2")
            .bind(AUTHOR)
            .bind(both)
            .execute(&pool)
            .await?;
        fail(&app, None).await?;
        assert_eq!(told(&pool).await?, expected, "{both}");
    }
    Ok(())
}
