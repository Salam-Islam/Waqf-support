//! P2-T27 : adresse « en échec » à l'écran d'une demande. Données inventées, domaines example.*.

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

/// Destination d'une réponse acceptée : `HX-Redirect` (autre page), ou la page relue sans rechargement (`HX-Location`,
/// P1-T20c).
fn destination(headers: &header::HeaderMap) -> Option<String> {
    if let Some(to) = headers.get("hx-redirect") {
        return to.to_str().ok().map(str::to_owned);
    }
    let location: serde_json::Value = serde_json::from_slice(headers.get("hx-location")?.as_bytes()).ok()?;
    location.get("path")?.as_str().map(str::to_owned)
}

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
    Ok(Agent { cookies: format!("{csrf}; {session}"), token })
}

/// Conversation ouverte d'un contact joignable, dans une boîte ; renvoie son numéro.
async fn conversation(pool: &PgPool) -> R<i64> {
    Ok(sqlx::query_scalar(
        "WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
                    VALUES ('support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support')
                    ON CONFLICT (address) DO UPDATE SET address = EXCLUDED.address RETURNING id),
              c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'nadia@example.net', id FROM c)
         INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
         SELECT c.id, b.id, 'email', 'Écran', 'open', now() FROM c, b RETURNING number",
    )
    .fetch_one(pool)
    .await?)
}

async fn get(app: &Router, uri: &str, who: &Agent) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(Request::get(uri).header(header::COOKIE, &who.cookies).body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// POST du formulaire tel que l'envoie htmx (`application/x-www-form-urlencoded`), avec ou sans jeton CSRF.
async fn post(
    app: &Router,
    n: i64,
    route: &str,
    who: &Agent,
    form: String,
    csrf: bool,
) -> R<(StatusCode, Option<String>, String)> {
    let mut req = Request::post(format!("/c/WS-{n}/{route}"))
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8");
    if csrf {
        req = req.header("HX-CSRF", &who.token);
    }
    let res = app.clone().oneshot(req.body(Body::from(form))?).await?;
    let status = res.status();
    let redirect = destination(res.headers());
    Ok((status, redirect, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// La demande d'un contact dont l'unique adresse est en échec depuis le 2 décembre 2026.
async fn failing(pool: &PgPool) -> R<i64> {
    let n = conversation(pool).await?;
    sqlx::query(
        "UPDATE contact_emails SET status = 'bouncing', bounced_at = '2026-12-02 10:00:00+00', bounced_was_verified = true",
    )
    .execute(pool)
    .await?;
    Ok(n)
}

/// Les champs cachés du bouton « Réessayer », tels que la page les donne.
fn retry_form(html: &str) -> R<String> {
    let after = html.split(r#"/address/retry""#).nth(1).ok_or("pas de bouton")?;
    let since = after.split(r#"name="since" value=""#).nth(1).ok_or("pas de date")?.split('"').next().ok_or("date")?;
    Ok(format!("email=nadia%40example.net&since={since}"))
}

async fn statuses(pool: &PgPool) -> R<Vec<String>> {
    Ok(sqlx::query_scalar("SELECT status::text FROM contact_emails").fetch_all(pool).await?)
}

async fn get_in(app: &Router, uri: &str, who: &Agent, lang: &str) -> R<String> {
    let req = Request::get(uri).header(header::COOKIE, &who.cookies).header(header::ACCEPT_LANGUAGE, lang);
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    assert_eq!(res.status(), StatusCode::OK);
    Ok(String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?)
}

#[tokio::test]
async fn ac_p2_t27_the_page_shows_the_address_and_why_no_reply_can_leave() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let uri = format!("/c/WS-{}", failing(&pool).await?);
    let page = get_in(&app, &uri, &agent, "fr").await?;
    for wanted in [
        "Adresse en échec",
        "nadia@example.net",
        "2026-12-02",
        "Vous ne pouvez pas répondre",
        "Réessayer cette adresse",
    ] {
        assert!(page.contains(wanted), "{wanted}");
    }
    let page = get_in(&app, &uri, &agent, "ar").await?;
    for wanted in ["dir=\"rtl\"", "عنوان متعطل", "nadia@example.net", "إعادة المحاولة بهذا العنوان"]
    {
        assert!(page.contains(wanted), "{wanted}");
    }
    assert!(get_in(&app, &uri, &agent, "en").await?.contains("Address failing"));
    Ok(())
}

#[tokio::test]
async fn ac_p2_t27_a_healthy_address_shows_nothing() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let page = get_in(&app, &format!("/c/WS-{n}"), &agent, "fr").await?;
    assert!(!page.contains("Adresse en échec") && !page.contains("/address/retry"));
    Ok(())
}

#[tokio::test]
async fn ac_p2_t27_a_viewer_sees_but_cannot_lift() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let n = failing(&pool).await?;
    let page = get_in(&app, &format!("/c/WS-{n}"), &viewer, "fr").await?;
    assert!(page.contains("Adresse en échec") && page.contains("nadia@example.net"));
    assert!(!page.contains("/address/retry"));
    let form = "email=nadia%40example.net&since=1796205600000000".to_owned();
    let (status, ..) = post(&app, n, "address/retry", &viewer, form, true).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(statuses(&pool).await?, ["bouncing"]);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t27_an_agent_lifts_it_and_the_page_is_read_again() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = failing(&pool).await?;
    let (_, page) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    let form = retry_form(&page)?;
    let (status, ..) = post(&app, n, "address/retry", &agent, form.clone(), false).await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "sans CSRF");
    let stale = "email=nadia%40example.net&since=1".to_owned();
    let (status, _, text) = post(&app, n, "address/retry", &agent, stale, true).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(!text.is_empty());
    for bad in ["email=nadia%40example.net", "email=a&since=x", "email=a&since=1&more=1", "since=1&since=2"] {
        let (status, ..) = post(&app, n, "address/retry", &agent, bad.to_owned(), true).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }
    assert_eq!(statuses(&pool).await?, ["bouncing"]);
    let (status, to, _) = post(&app, n, "address/retry", &agent, form.clone(), true).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(to.is_some_and(|to| to.starts_with(&format!("/c/WS-{n}"))));
    assert_eq!(statuses(&pool).await?, ["verified"]);
    let (status, ..) = post(&app, n, "address/retry", &agent, form, true).await?;
    assert_eq!(status, StatusCode::CONFLICT, "déjà levée");
    Ok(())
}
