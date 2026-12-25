//! P4-T4c : lier des demandes à un bulletin et leur répondre en groupe (SPEC F-BULLETIN-3). Données inventées, domaines
//! example.*.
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

/// Session d'un agent : cookies de session et de CSRF, jeton de la page.
struct Agent {
    cookies: String,
    token: String,
    id: String,
}

async fn signed_in(app: &Router, pool: &PgPool, email: &str, role: &str) -> R<Agent> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, $3, $2::agent_role) RETURNING id::text",
    )
    .bind(email)
    .bind(role)
    .bind(email.split('@').next().unwrap_or_default())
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
    Ok(Agent { cookies: format!("{csrf}; {session}"), token, id })
}

async fn ask(app: &Router, who: &Agent, uri: &str, form: Option<&str>) -> R<(StatusCode, String)> {
    let req = Request::builder().uri(uri).header(header::ORIGIN, ORIGIN).header(header::ACCEPT_LANGUAGE, "fr");
    let req = req.header(header::COOKIE, &who.cookies).header("HX-CSRF", &who.token);
    let req = match form {
        Some(form) => req
            .method("POST")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
            .body(Body::from(form.to_owned()))?,
        None => req.body(Body::empty())?,
    };
    let res = app.clone().oneshot(req).await?;
    let status = res.status();
    let to = res.headers().get("HX-Redirect").and_then(|v| v.to_str().ok()).map(str::to_owned);
    let body = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    Ok((status, to.unwrap_or(body)))
}

/// Un bulletin dans l'état `status` (`draft` : jamais publié).
async fn bulletin(pool: &PgPool, by: &Agent, status: &str) -> R<String> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO bulletins (severity, created_by, created_at, status, published_at, resolved_at)
         VALUES (2, $1::uuid, now(), CASE WHEN $2 = 'draft' THEN 'investigating' ELSE $2 END::bulletin_status,
                 CASE WHEN $2 <> 'draft' THEN now() END, CASE WHEN $2 = 'resolved' THEN now() END) RETURNING id::text",
    )
    .bind(&by.id)
    .bind(status)
    .fetch_one(pool)
    .await?;
    sqlx::query("INSERT INTO bulletin_texts VALUES ($1::uuid, 'fr', 'Panne ' || $2, 'Message', NULL)")
        .bind(&id)
        .bind(status)
        .execute(pool)
        .await?;
    Ok(id)
}

/// Une demande ouverte, d'un contact nouveau, reçue par une boîte ; renvoie son numéro.
async fn conv(pool: &PgPool, name: &str, language: Option<&str>) -> R<i64> {
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, send_mode)
         VALUES ('support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support', 'live')
         ON CONFLICT (address) DO NOTHING",
    )
    .execute(pool)
    .await?;
    Ok(sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ($1) RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT lower($1) || '@example.net', id FROM c)
         INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since, language, updated_at)
         SELECT c.id, (SELECT id FROM mailboxes), 'email', 'Écran noir', 'open', now(), $2, to_timestamp($3::bigint)
         FROM c RETURNING number",
    )
    .bind(name)
    .bind(language)
    .bind(NOW / 1_000_000 - 600)
    .fetch_one(pool)
    .await?)
}

fn pick(n: i64, version: i64) -> String {
    format!("pick=WS-{n}%3A{version}")
}

/// F-BULLETIN-3 : un agent lie des demandes à un bulletin publié depuis la page « Demandes », et les en retire ; chaque
/// geste est dans l'historique de la demande. Un brouillon ne se propose pas et se refuse.
#[tokio::test]
async fn ac_p4_t4_requests_linked_from_the_list() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "salma@example.org", "agent").await?;
    let n = conv(&pool, "Omar", Some("fr")).await?;
    assert!(!ask(&app, &agent, "/search", None).await?.1.contains("lot-bulletin"), "sans bulletin, rien à proposer");
    let live = bulletin(&pool, &agent, "identified").await?;
    let draft = bulletin(&pool, &agent, "draft").await?;
    let html = ask(&app, &agent, "/search", None).await?.1;
    assert!(html.contains(&format!(r#"<option value="{live}">Panne identified (Cause trouvée)</option>"#)), "{html}");
    assert!(!html.contains(&draft), "{html}");
    let form = |id: &str, v: i64| format!("q=&by=tag&period=recent&do=bulletin&bulletin={id}&{}", pick(n, v));
    let linked = async || -> R<Option<String>> {
        let sql = "SELECT bulletin_id::text FROM conversations WHERE number = $1";
        Ok(sqlx::query_scalar(sql).bind(n).fetch_one(&pool).await?)
    };
    let (status, said) = ask(&app, &agent, "/search/bulk", Some(&form(&draft, 0))).await?;
    assert_eq!((status, linked().await?), (StatusCode::CONFLICT, None), "{said}");
    assert!(said.contains("pas publié"), "{said}");
    assert_eq!(ask(&app, &agent, "/search/bulk", Some(&form("x", 0))).await?.0, StatusCode::BAD_REQUEST);
    let both = format!("{}&tag={live}", form(&live, 0));
    assert_eq!(ask(&app, &agent, "/search/bulk", Some(&both)).await?.0, StatusCode::BAD_REQUEST);
    let (_, to) = ask(&app, &agent, "/search/bulk", Some(&form(&live, 0))).await?;
    assert!(to.ends_with("did=bulletin&changed=1&same=0"), "{to}");
    assert_eq!(linked().await?.as_deref(), Some(live.as_str()));
    assert!(ask(&app, &agent, &to, None).await?.1.contains("Demandes liées au bulletin : 1"));
    let (_, to) = ask(&app, &agent, "/search/bulk", Some(&form(&live, 1))).await?;
    assert!(to.ends_with("changed=0&same=1"), "déjà liée : {to}");
    let (_, to) = ask(&app, &agent, "/search/bulk", Some(&form("", 1))).await?;
    assert!(to.ends_with("did=bulletin-none&changed=1&same=0"), "{to}");
    assert_eq!(linked().await?, None);
    assert!(ask(&app, &agent, &to, None).await?.1.contains("Demandes retirées de leur bulletin : 1"));
    let html = ask(&app, &agent, &format!("/c/WS-{n}"), None).await?.1;
    assert!(html.contains("Liée à un bulletin") && html.contains("Retirée de son bulletin"), "{html}");
    Ok(())
}
