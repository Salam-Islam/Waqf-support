//! P2-T10c : tableau d'écarts `/admin/gaps`. Données inventées.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::Timestamp;
use sqlx::PgPool;
use store::sessions;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;

fn app(pool: &PgPool) -> R<Router> {
    let settings = Settings {
        public_origin: PublicOrigin::parse(ORIGIN)?,
        client_ip: ClientIpSource::parse("proxy", &PublicOrigin::parse(ORIGIN)?)?,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: domain::response::AllowedLinks::default(),
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    };
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router(settings, pool.clone(), clock)?)
}

/// Session d'un agent de rôle `role` : cookies de session et de CSRF.
struct Agent {
    cookies: String,
}

async fn signed_in(app: &Router, pool: &PgPool, email: &str, role: &str) -> R<Agent> {
    let id: String = sqlx::query_scalar(
        "WITH a AS (INSERT INTO agents (email, display_name, role)
                    VALUES ($1, 'Aïcha', (CASE WHEN $2::text = 'kb_editor' THEN 'agent' ELSE $2::text END)::agent_role)
                    RETURNING id),
              -- Ancien rôle `kb_editor` : un agent avec ses quatre droits en plus (migration 0050).
              g AS (INSERT INTO agent_grants (agent_id, grant_name, granted_at)
                    SELECT a.id, n::agent_grant, now()
                    FROM a, unnest(ARRAY['bot_edit', 'bot_publish', 'kb_edit', 'kb_publish']) AS n
                    WHERE $2::text = 'kb_editor')
         SELECT id::text FROM a",
    )
    .bind(email)
    .bind(role)
    .fetch_one(pool)
    .await?;
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &hash, domain::AgentId::parse(&id)?, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    let session = format!("__Host-sid={}", token.as_str());
    let res = app.clone().oneshot(Request::get("/inbox").header(header::COOKIE, &session).body(Body::empty())?).await?;
    let csrf = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let csrf = csrf.split(';').next().ok_or("cookie vide")?.to_owned();
    Ok(Agent { cookies: format!("{csrf}; {session}") })
}

async fn get(app: &Router, uri: &str, who: &Agent) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(Request::get(uri).header(header::COOKIE, &who.cookies).body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

#[tokio::test]
async fn ac_p2_t10_gap_board_admin_only() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    for (n, role) in ["agent", "viewer", "kb_editor"].into_iter().enumerate() {
        let who = signed_in(&app, &pool, &format!("u{n}@example.org"), role).await?;
        let (code, _) = get(&app, "/admin/gaps", &who).await?;
        assert_eq!(code, StatusCode::NOT_FOUND, "{role}");
    }
    let res = app.clone().oneshot(Request::get("/admin/gaps").body(Body::empty())?).await?;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let admin = signed_in(&app, &pool, "a@example.org", "admin").await?;
    let (code, _) = get(&app, "/admin/gaps", &admin).await?;
    assert_eq!(code, StatusCode::OK);
    let (_, inbox) = get(&app, "/inbox", &admin).await?;
    assert!(inbox.contains(r#"href="/admin/gaps""#), "{inbox}");
    Ok(())
}

#[tokio::test]
async fn ac_p2_t10_gap_board_lists_held_replies() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "a@example.org", "admin").await?;
    let mailbox: String = sqlx::query_scalar(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('support@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-support') RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    sqlx::query("INSERT INTO contacts (display_name) VALUES ('Contact')").execute(&pool).await?;
    let number: i64 = sqlx::query_scalar(
        "INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
         SELECT id, $1::uuid, 'email', 'Sujet', 'open', now() FROM contacts RETURNING number",
    )
    .bind(&mailbox)
    .fetch_one(&pool)
    .await?;
    let message: String = sqlx::query_scalar(
        "INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
         SELECT v.id, 'public_reply', a.id, 'Salam', 'held' FROM conversations v, agents a RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO outbox (message_id, kind, idempotency_key, next_attempt_at, cancelled_at, held_at, payload)
         SELECT $1::uuid, 'send_email', 'send_email:0a', t, t, t, '{}'
         FROM (SELECT 'epoch'::timestamptz + $2 * interval '1 microsecond' AS t) x",
    )
    .bind(&message)
    .bind(NOW)
    .execute(&pool)
    .await?;
    sqlx::query(
        "WITH r AS (INSERT INTO reconcile_reports (mailbox_id, ran_at, outcome, listed, missing)
           VALUES ($1::uuid, 'epoch'::timestamptz + $2 * interval '1 microsecond', 'done', 1, 1) RETURNING id)
         INSERT INTO reconcile_gaps (report_id, kind, folder, uid_validity, uid) SELECT id, 'missing', 'junk', 1, 4242 FROM r",
    )
    .bind(&mailbox)
    .bind(NOW)
    .execute(&pool)
    .await?;
    // Un email refusé (lien vers la liste), un refusé puis purgé (pas de lien).
    for (uid, purged) in [(1_i64, false), (2, true)] {
        let id: String = sqlx::query_scalar(
            "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, reject_reason, size_bytes)
             VALUES ($1::uuid, 'inbox', 1, $2, 'rejected', 'too_large', 31457280) RETURNING id::text",
        )
        .bind(&mailbox)
        .bind(uid)
        .fetch_one(&pool)
        .await?;
        if purged {
            sqlx::query("INSERT INTO inbound_purges (inbound_id, reason) VALUES ($1::uuid, 'retention')")
                .bind(&id)
                .execute(&pool)
                .await?;
        }
        sqlx::query(
            "INSERT INTO reconcile_gaps (report_id, kind, inbound_id) SELECT id, 'refused', $1::uuid FROM reconcile_reports",
        )
        .bind(&id)
        .execute(&pool)
        .await?;
    }
    // Un écart dans la réception, et un email stocké sans issue (en attente de traitement).
    sqlx::query(
        "INSERT INTO reconcile_gaps (report_id, kind, folder, uid_validity, uid)
         SELECT id, 'missing', 'inbox', 1, 4343 FROM reconcile_reports",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "WITH e AS (INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes)
           VALUES ($1::uuid, 'inbox', 1, 3, 'stored', decode(repeat('09', 32), 'hex'), 10) RETURNING id)
         INSERT INTO reconcile_gaps (report_id, kind, inbound_id) SELECT r.id, 'unprocessed', e.id FROM e, reconcile_reports r",
    )
    .bind(&mailbox)
    .execute(&pool)
    .await?;
    let (code, html) = get(&app, "/admin/gaps", &admin).await?;
    assert_eq!(code, StatusCode::OK);
    // Sorte et dossier de chaque écart, dans la liste des écarts.
    for (kind, count) in [("Absents de", 2), ("En attente de traitement", 1), ("Refusés", 2)] {
        assert_eq!(html.matches(&format!("<td>{kind}")).count(), count, "{kind} : {html}");
    }
    assert!(html.contains("Indésirables · <bdi>UID 4242"), "{html}");
    assert!(html.contains("Réception · <bdi>UID 4343"), "{html}");
    assert_eq!(html.matches(r#"href="/admin/emails#r-"#).count(), 1, "{html}");
    assert!(!html.contains("Sujet") && !html.contains("Contact"), "{html}");
    assert!(html.contains(&format!(r#"href="/c/{number}""#)), "{html}");
    assert!(html.contains("UID 4242"), "{html}");
    Ok(())
}
