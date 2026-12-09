//! P1-T8a : portée de lecture d'une conversation sensible, route par route (admin et personne assignée seulement).
//! Données inventées, domaines example.*.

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

async fn sensitive(pool: &PgPool, assignee: Option<&str>) -> R<i64> {
    Ok(sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id)
         INSERT INTO conversations (contact_id, channel, subject, status, status_since, sensitive, assignee_id)
         SELECT c.id, 'email', 'Confidentiel', 'open', now(), true, $1::uuid FROM c RETURNING number",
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

async fn post_status(app: &Router, pool: &PgPool, n: i64, who: &Agent) -> R<StatusCode> {
    let version: i64 = sqlx::query_scalar("SELECT coalesce((SELECT version FROM conversations WHERE number = $1), 1)")
        .bind(n)
        .fetch_one(pool)
        .await?;
    let res = app
        .clone()
        .oneshot(
            Request::post(format!("/c/WS-{n}/status"))
                .header(header::COOKIE, &who.cookies)
                .header(header::ORIGIN, ORIGIN)
                .header("HX-CSRF", &who.token)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
                .body(Body::from(format!("version={version}&value=snooze")))?,
        )
        .await?;
    Ok(res.status())
}

async fn status_of(pool: &PgPool, n: i64) -> R<String> {
    Ok(sqlx::query_scalar("SELECT status::text FROM conversations WHERE number = $1").bind(n).fetch_one(pool).await?)
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8a_unassigned_agent_gets_404_like_unknown(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let owner = signed_in(&app, &pool, "owner@example.org", "agent").await?;
    let other = signed_in(&app, &pool, "other@example.org", "agent").await?;
    let n = sensitive(&pool, Some(&owner.id)).await?;
    let unknown = get(&app, "/c/WS-99999", &other).await?;
    let page = get(&app, &format!("/c/WS-{n}"), &other).await?;
    assert_eq!(page.0, StatusCode::NOT_FOUND);
    assert_eq!((page.0, &page.1), (unknown.0, &unknown.1), "même réponse qu'un numéro inconnu");
    let frame = get(&app, &format!("/c/WS-{n}/m/0190a8f0-0000-7000-8000-000000000001/html"), &other).await?;
    assert_eq!(frame.0, StatusCode::NOT_FOUND);
    let (_, list) = get(&app, "/inbox?view=sensitive", &other).await?;
    assert!(!list.contains("Nadia") && !list.contains(&format!("WS-{n}")), "{list}");
    // Écriture : même 404 qu'une conversation inconnue, et rien n'a changé.
    assert_eq!(post_status(&app, &pool, n, &other).await?, post_status(&app, &pool, 99999, &other).await?);
    assert_eq!(status_of(&pool, n).await?, "open");
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8a_assigned_agent_and_admin_see_sensitive(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let owner = signed_in(&app, &pool, "owner@example.org", "agent").await?;
    let admin = signed_in(&app, &pool, "admin@example.org", "admin").await?;
    let n = sensitive(&pool, Some(&owner.id)).await?;
    for who in [&owner, &admin] {
        assert_eq!(get(&app, &format!("/c/WS-{n}"), who).await?.0, StatusCode::OK);
        let (_, list) = get(&app, "/inbox?view=sensitive", who).await?;
        assert!(list.contains(&format!("WS-{n}")), "{list}");
    }
    assert_eq!(post_status(&app, &pool, n, &owner).await?, StatusCode::OK);
    assert_eq!(status_of(&pool, n).await?, "snoozed");
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8a_viewer_gets_404_even_when_assigned(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let viewer = signed_in(&app, &pool, "viewer@example.org", "viewer").await?;
    let n = sensitive(&pool, Some(&viewer.id)).await?;
    assert_eq!(get(&app, &format!("/c/WS-{n}"), &viewer).await?.0, StatusCode::NOT_FOUND);
    let (_, list) = get(&app, "/inbox", &viewer).await?;
    assert!(!list.contains(&format!("WS-{n}")), "{list}");
    Ok(())
}
