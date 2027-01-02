//! P2-T12g : `GET /arrivals`, ce que le navigateur d'un agent peut annoncer (F-NOTIF-3). Données inventées, domaines example.*.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use domain::{AgentId, Timestamp};
use serde_json::{Value, json};
use sqlx::PgPool;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;

fn app(pool: &PgPool) -> R<(Router, Arc<FakeClock>)> {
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
    Ok((web::router(settings, pool.clone(), clock.clone())?, clock))
}

/// Cookie de session d'un compte neuf de rôle `role`.
async fn signed_in(pool: &PgPool, role: &str) -> R<String> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1 || '@example.org', 'Aïcha', $1::agent_role) RETURNING id::text",
    )
    .bind(role)
    .fetch_one(pool)
    .await?;
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    store::sessions::create(&mut tx, &hash, AgentId::parse(&id)?, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok(format!("__Host-sid={}", token.as_str()))
}

async fn read(app: &Router, cookie: Option<&str>, language: &str) -> R<(StatusCode, HeaderMap, String)> {
    let mut req = Request::get("/arrivals").header(header::ACCEPT_LANGUAGE, language);
    if let Some(cookie) = cookie {
        req = req.header(header::COOKIE, cookie);
    }
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let (status, headers) = (res.status(), res.headers().clone());
    Ok((status, headers, String::from_utf8(to_bytes(res.into_body(), 1 << 16).await?.to_vec())?))
}

/// Seulement le numéro et des phrases fixes : ni objet, ni nom, ni adresse, ni texte. Jamais gardé en cache.
#[tokio::test]
async fn ac_p2_t12_arrivals_have_no_content() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, _) = app(&pool)?;
    let agent = signed_in(&pool, "agent").await?;
    let (status, _, body) = read(&app, Some(&agent), "fr").await?;
    assert_eq!((status, &serde_json::from_str::<Value>(&body)?["requests"]), (StatusCode::OK, &json!([])));
    let number: i64 = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name, unverified_email) VALUES ('Nom secret', 'secret@example.net') RETURNING id),
           v AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since, created_at)
             SELECT id, 'widget', 'Objet secret', 'open', now(), 'epoch'::timestamptz + ($1 - 1) * interval '1 microsecond' FROM c
             RETURNING id, contact_id, number),
           m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
             SELECT id, 'inbound', contact_id, 'Texte secret' FROM v)
         SELECT number FROM v",
    )
    .bind(NOW)
    .fetch_one(&pool)
    .await?;
    let (status, headers, body) = read(&app, Some(&agent), "fr").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(header::CACHE_CONTROL).ok_or("cache")?, "no-store");
    let said = json!({ "title": "Waqf Support", "requests": [format!("WS-{number}")], "one": "Nouvelle demande", "many": "Plusieurs nouvelles demandes" });
    assert_eq!(serde_json::from_str::<Value>(&body)?, said);
    let (_, _, body) = read(&app, Some(&agent), "ar").await?;
    assert_eq!(serde_json::from_str::<Value>(&body)?["one"], "طلب جديد");
    Ok(())
}

/// Sans session, rien n'est dit ; un lecteur non plus. La page seule demande : la session d'un agent absent finit quand même.
#[tokio::test]
async fn ac_p2_t12_arrivals_stop_with_the_session() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, clock) = app(&pool)?;
    assert_eq!(read(&app, None, "fr").await?.0, StatusCode::UNAUTHORIZED);
    let viewer = signed_in(&pool, "viewer").await?;
    assert_eq!(read(&app, Some(&viewer), "fr").await?.0, StatusCode::FORBIDDEN);
    let agent = signed_in(&pool, "agent").await?;
    for _ in 0..12 {
        assert_eq!(read(&app, Some(&agent), "fr").await?.0, StatusCode::OK);
        clock.advance(Duration::from_hours(1))?;
    }
    assert_eq!(read(&app, Some(&agent), "fr").await?.0, StatusCode::UNAUTHORIZED);
    Ok(())
}
