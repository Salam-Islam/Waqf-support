//! P1-T2 : page `/admin/emails` (emails non traités, admin seulement, sans donnée personnelle). Données inventées.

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

const SENDER: &str = "expediteur.secret@example.net";
const SUBJECT: &str = "Sujet confidentiel";

/// Une boîte, un email en échec (avec un message dont l'expéditeur et le sujet sont connus) et un rejeté trop gros.
async fn seed(pool: &PgPool) -> R<String> {
    let mailbox: String = sqlx::query_scalar(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('support@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-support') RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    let failed: String = sqlx::query_scalar(
        "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes)
         VALUES ($1::uuid, 'inbox', 1, 1, 'stored', decode(repeat('09', 32), 'hex'), 3072) RETURNING id::text",
    )
    .bind(&mailbox)
    .fetch_one(pool)
    .await?;
    sqlx::query("INSERT INTO inbound_outcomes (inbound_id, outcome) VALUES ($1::uuid, 'failed')")
        .bind(&failed)
        .execute(pool)
        .await?;
    sqlx::query(
        "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, reject_reason, size_bytes)
         VALUES ($1::uuid, 'junk', 1, 2, 'rejected', 'too_large', 31457280)",
    )
    .bind(&mailbox)
    .execute(pool)
    .await?;
    sqlx::query("INSERT INTO contacts (display_name) VALUES ('Contact')").execute(pool).await?;
    sqlx::query(
        "INSERT INTO conversations (contact_id, channel, subject, status, status_since)
         SELECT id, 'email', $1, 'open', now() FROM contacts",
    )
    .bind(SUBJECT)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
         SELECT v.id, 'inbound', c.id, 'Salam' FROM conversations v, contacts c",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category)
         SELECT id, decode(repeat('07', 32), 'hex'), decode(repeat('09', 32), 'hex'), $1, '{}', 'human' FROM messages",
    )
    .bind(SENDER)
    .execute(pool)
    .await?;
    Ok(failed)
}

#[tokio::test]
async fn ac_p1_t2_admin_emails_admin_only() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    seed(&pool).await?;
    for (n, role) in ["agent", "viewer", "kb_editor"].into_iter().enumerate() {
        let who = signed_in(&app, &pool, &format!("u{n}@example.org"), role).await?;
        let (code, html) = get(&app, "/admin/emails", &who).await?;
        assert_eq!(code, StatusCode::NOT_FOUND, "{role}");
        assert!(!html.contains("support@example.org"), "{role} : {html}");
    }
    // Non connecté : redirection vers la connexion, comme /admin/tags.
    let res = app.clone().oneshot(Request::get("/admin/emails").body(Body::empty())?).await?;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        res.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("/login?next=%2Fadmin%2Femails")
    );
    // L'admin voit le lien depuis la boîte de réception.
    let admin = signed_in(&app, &pool, "a@example.org", "admin").await?;
    let (_, inbox) = get(&app, "/inbox", &admin).await?;
    assert!(inbox.contains(r#"href="/admin/emails""#), "{inbox}");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t2_admin_emails_no_personal_data() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let failed = seed(&pool).await?;
    let admin = signed_in(&app, &pool, "a@example.org", "admin").await?;
    let (code, html) = get(&app, "/admin/emails", &admin).await?;
    assert_eq!(code, StatusCode::OK);
    let tail = &failed[failed.len() - 8..];
    for expected in [
        "<h1>",
        r#"<th scope="col">"#,
        "support@example.org",
        &format!(r#"<code dir="ltr">{tail}</code>"#),
        "3 Kio",
        "30720 Kio",
        "Traitement en échec",
        "Trop volumineux",
        "Indésirables",
        "Réception",
    ] {
        assert!(html.contains(expected), "{expected} absent : {html}");
    }
    for forbidden in [SENDER, SUBJECT, "expediteur", "Sujet", "0909", failed.as_str()] {
        assert!(!html.contains(forbidden), "{forbidden} ne doit pas apparaître : {html}");
    }
    Ok(())
}
