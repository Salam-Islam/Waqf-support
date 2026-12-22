//! P1-T8a : spam et « pas un spam » depuis la page d'une demande. Tout agent qui traite les demandes classe en spam,
//! sans audit ; « pas un spam » est réservé à l'admin et inscrit au journal. Données inventées, domaines example.*.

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

/// Session d'un agent de rôle `role` : cookie de session et de CSRF, jeton CSRF.
struct Agent {
    id: String,
    cookies: String,
    token: String,
}

async fn signed_in(app: &Router, pool: &PgPool, email: &str, role: &str) -> R<Agent> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, 'Aïcha', $2::agent_role) RETURNING id::text",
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
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let token = after.split('"').next().ok_or("jeton mal formé")?.to_owned();
    Ok(Agent { id, cookies: format!("{csrf}; {session}"), token })
}

async fn in_spam(pool: &PgPool) -> R<i64> {
    Ok(sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id)
         INSERT INTO conversations (contact_id, channel, subject, status, status_since, status_by_kind)
         SELECT c.id, 'email', 'Douteux', 'spam', now(), 'system' FROM c RETURNING number",
    )
    .fetch_one(pool)
    .await?)
}

async fn open(pool: &PgPool, assignee: Option<&str>) -> R<i64> {
    Ok(sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id)
         INSERT INTO conversations (contact_id, channel, subject, status, status_since, assignee_id)
         SELECT c.id, 'email', 'Normal', 'open', now(), $1::uuid FROM c RETURNING number",
    )
    .bind(assignee)
    .fetch_one(pool)
    .await?)
}

async fn get(app: &Router, uri: &str, who: &Agent) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(Request::get(uri).header(header::COOKIE, &who.cookies).body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

async fn status_of(pool: &PgPool, n: i64) -> R<String> {
    Ok(sqlx::query_scalar("SELECT status::text FROM conversations WHERE number = $1").bind(n).fetch_one(pool).await?)
}

async fn post(app: &Router, who: &Agent, uri: &str, body: String) -> R<(StatusCode, String)> {
    let res = app
        .clone()
        .oneshot(
            Request::post(uri)
                .header(header::COOKIE, &who.cookies)
                .header(header::ORIGIN, ORIGIN)
                .header("HX-CSRF", &who.token)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
                .body(Body::from(body))?,
        )
        .await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

async fn version_of(pool: &PgPool, n: i64) -> R<i64> {
    Ok(sqlx::query_scalar("SELECT coalesce((SELECT version FROM conversations WHERE number = $1), 1)")
        .bind(n)
        .fetch_one(pool)
        .await?)
}

async fn audits(pool: &PgPool, action: &str) -> R<Vec<(Option<String>, String)>> {
    Ok(sqlx::query_as("SELECT actor_id::text, target FROM audit.audit_log WHERE action = $1 ORDER BY seq")
        .bind(action)
        .fetch_all(pool)
        .await?)
}

async fn conversation_uuid(pool: &PgPool, n: i64) -> R<String> {
    Ok(sqlx::query_scalar("SELECT id::text FROM conversations WHERE number = $1").bind(n).fetch_one(pool).await?)
}

async fn status_form(app: &Router, pool: &PgPool, who: &Agent, n: i64, value: &str) -> R<(StatusCode, String)> {
    let version = version_of(pool, n).await?;
    post(app, who, &format!("/c/WS-{n}/status"), format!("version={version}&value={value}")).await
}

/// Tout agent qui traite les demandes classe en spam, sans audit ; « classer en spam » n'est plus réservé à l'admin
/// pour aucune demande (décision du propriétaire du 9 déc. 2026).
#[tokio::test]
async fn ac_p1_t8a_spam_on_normal_request_stays_open_to_agents_and_unaudited() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "agent@example.org", "agent").await?;
    let n = open(&pool, None).await?;
    assert_eq!(status_form(&app, &pool, &agent, n, "spam").await?.0, StatusCode::OK);
    assert_eq!(status_of(&pool, n).await?, "spam");
    let audited: i64 = sqlx::query_scalar("SELECT count(*) FROM audit.audit_log").fetch_one(&pool).await?;
    assert_eq!(audited, 0);
    Ok(())
}

/// Un agent réassigne la demande d'un collègue, sans audit ; l'ancien assigné la voit toujours.
#[tokio::test]
async fn ac_p1_t8a_agent_reassigns_any_request() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = signed_in(&app, &pool, "owner@example.org", "agent").await?;
    let colleague = signed_in(&app, &pool, "colleague@example.org", "agent").await?;
    let n = open(&pool, Some(&owner.id)).await?;
    let version = version_of(&pool, n).await?;
    let to = format!("version={version}&value={}", colleague.id);
    assert_eq!(post(&app, &owner, &format!("/c/WS-{n}/assign"), to).await?.0, StatusCode::OK);
    let assignee: Option<String> = sqlx::query_scalar("SELECT assignee_id::text FROM conversations WHERE number = $1")
        .bind(n)
        .fetch_one(&pool)
        .await?;
    assert_eq!(assignee, Some(colleague.id.clone()));
    let audited: i64 = sqlx::query_scalar("SELECT count(*) FROM audit.audit_log").fetch_one(&pool).await?;
    assert_eq!(audited, 0);
    assert_eq!(get(&app, &format!("/c/WS-{n}"), &owner).await?.0, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t8a_not_spam_admin_only_and_audited() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "owner@example.org", "agent").await?;
    let admin = signed_in(&app, &pool, "admin@example.org", "admin").await?;
    let n = in_spam(&pool).await?;
    assert_eq!(status_form(&app, &pool, &agent, n, "not-spam").await?.0, StatusCode::FORBIDDEN);
    assert_eq!(status_of(&pool, n).await?, "spam");
    assert!(audits(&pool, "conversation.not_spam").await?.is_empty());
    assert_eq!(status_form(&app, &pool, &admin, n, "not-spam").await?.0, StatusCode::OK);
    assert_eq!(status_of(&pool, n).await?, "open");
    let target = format!("conversation:{}", conversation_uuid(&pool, n).await?);
    assert_eq!(audits(&pool, "conversation.not_spam").await?, [(Some(admin.id.clone()), target)]);
    // Hors spam : refus de la table, sans audit de plus.
    assert_eq!(status_form(&app, &pool, &admin, n, "not-spam").await?.0, StatusCode::CONFLICT);
    assert_eq!(audits(&pool, "conversation.not_spam").await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t8a_page_offers_spam_actions_by_role() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "agent@example.org", "agent").await?;
    let admin = signed_in(&app, &pool, "admin@example.org", "admin").await?;
    let (opened, spammed) = (open(&pool, Some(&agent.id)).await?, in_spam(&pool).await?);
    let (spam, not_spam) = (r#"id="status-spam""#, r#"id="status-not-spam""#);
    let assign = r#"<select id="triage-assignee" name="value">"#;
    for who in [&agent, &admin] {
        let html = get(&app, &format!("/c/WS-{opened}"), who).await?.1;
        assert!(html.contains(spam) && !html.contains(not_spam) && html.contains(assign), "{html}");
    }
    assert!(!get(&app, &format!("/c/WS-{spammed}"), &agent).await?.1.contains(not_spam), "agent, en spam");
    assert!(get(&app, &format!("/c/WS-{spammed}"), &admin).await?.1.contains(not_spam), "admin, en spam");
    Ok(())
}
