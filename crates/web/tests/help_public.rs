//! P4-T2a : les images du centre d'aide public par HTTP. Surtout ce que le public ne doit pas voir. Données inventées.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use domain::{AgentId, Timestamp, limits};
use sqlx::PgPool;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, HelpCenter, IpHashKey, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_798_000_000_000_000;
const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000b";
const FRENCH: &str = "0190a8f0-0000-7000-8000-0000000000f1";
const IMAGE: &str = "0190a8f0-0000-7000-8000-0000000000e1";

fn app(pool: &PgPool, help: HelpCenter) -> R<Router> {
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
    Ok(web::router_with_help(settings, pool.clone(), clock, help)?)
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

async fn get(app: &Router, uri: &str, extra: &[(&str, &str)]) -> R<Reply> {
    let mut req = Request::get(uri).header("x-waqf-client-ip", "192.0.2.1");
    for (name, value) in extra {
        req = req.header(*name, *value);
    }
    let (parts, body) = app.clone().oneshot(req.body(Body::empty())?).await?.into_parts();
    Ok(Reply { status: parts.status, headers: parts.headers, body: to_bytes(body, 1 << 22).await?.to_vec() })
}

/// Un article et sa version `number`, mise en ligne. `source` : version de l'original pour une traduction.
async fn publish(
    pool: &PgPool,
    id: &str,
    place: (&str, &str),
    text: (&str, &str),
    number: i32,
    source: Option<i32>,
) -> R {
    let (title, body) = text;
    sqlx::query(
        "INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, source_version, author_id, updated_at)
         SELECT $1::uuid, (SELECT id FROM kb_collections), CASE WHEN $6::int IS NULL THEN $1::uuid ELSE $7::uuid END,
                $2, $3, $4, $5, $6, $8::uuid, now() ON CONFLICT (id) DO NOTHING",
    )
    .bind(id)
    .bind(place.0)
    .bind(place.1)
    .bind(title)
    .bind(body)
    .bind(source)
    .bind(FRENCH)
    .bind(AGENT)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO article_versions (article_id, number, title, body_md, source_version, author_id, created_at,
                                       products, platforms, app_version_range, authority)
         VALUES ($1::uuid, $2, $3, $4, $5, $6::uuid, '2026-12-23T23:30:00Z', '{tv}', '{android}', '>=6.2,<7', 'official')",
    )
    .bind(id)
    .bind(number)
    .bind(title)
    .bind(body)
    .bind(source)
    .bind(AGENT)
    .execute(pool)
    .await?;
    sqlx::query("UPDATE articles SET status = 'published', live_version = $2 WHERE id = $1::uuid")
        .bind(id)
        .bind(number)
        .execute(pool)
        .await?;
    Ok(())
}

async fn seed(pool: &PgPool) -> R {
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'z@example.org', 'Zaynab', 'agent')",
    )
    .bind(AGENT)
    .execute(pool)
    .await?;
    sqlx::query(r#"INSERT INTO kb_collections (slug, titles) VALUES ('ecran', '{"fr":"L’écran","ar":"الشاشة"}')"#)
        .execute(pool)
        .await?;
    publish(
        pool,
        FRENCH,
        ("fr", "veille"),
        ("L'écran <s'éteint>", "Un \"mot\" & <b>deux</b>.\n\n## Régler\n\nFin."),
        1,
        None,
    )
    .await
}

async fn sql(pool: &PgPool, query: &'static str) -> R {
    sqlx::query(query).execute(pool).await?;
    Ok(())
}

async fn seed_image(pool: &PgPool, png: &[u8]) -> R {
    sqlx::query(
        "INSERT INTO article_images (id, state, png, width, height, author_id, created_at, settled_at)
         VALUES ($1::uuid, 'ready', $2, 1, 1, $3::uuid, now(), now())",
    )
    .bind(IMAGE)
    .bind(png)
    .bind(AGENT)
    .execute(pool)
    .await?;
    Ok(())
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nimage";

/// Cookie de session de l'agent, avec ou sans le droit d'écrire le centre d'aide (D13).
async fn session(pool: &PgPool) -> R<String> {
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    store::sessions::create(&mut tx, &hash, AgentId::parse(AGENT)?, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok(format!("__Host-sid={}", token.as_str()))
}

/// L'image d'une page en ligne est servie à tous, enfermée et peu gardée ; elle disparaît avec la page.
#[tokio::test]
async fn ac_p4_t2_image_public_only_with_its_page() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    seed_image(&pool, PNG).await?;
    let uri = format!("/media/{IMAGE}");
    let public = app(&pool, HelpCenter::Public)?;
    let hidden = get(&public, &uri, &[]).await?;
    assert_eq!((hidden.status, hidden.header("cache-control")), (StatusCode::NOT_FOUND, Some("no-store")));
    sqlx::query("INSERT INTO article_version_images (article_id, number, image_id) VALUES ($1::uuid, 1, $2::uuid)")
        .bind(FRENCH)
        .bind(IMAGE)
        .execute(&pool)
        .await?;
    let shown = get(&public, &uri, &[]).await?;
    assert_eq!((shown.status, shown.body.as_slice()), (StatusCode::OK, PNG));
    for (name, value) in [
        ("content-type", "image/png"),
        ("content-disposition", "inline"),
        ("content-security-policy", "sandbox; default-src 'none'; frame-ancestors 'none'"),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        ("cache-control", "public, max-age=300"),
    ] {
        assert_eq!(shown.header(name), Some(value), "{name}");
    }
    assert_eq!((shown.header("x-robots-tag"), shown.header("set-cookie")), (None, None));
    let tag = shown.header("etag").ok_or("etag")?;
    assert_eq!(get(&public, &uri, &[("if-none-match", tag)]).await?.status, StatusCode::NOT_MODIFIED);
    let preview = get(&app(&pool, HelpCenter::Preview)?, &uri, &[]).await?;
    assert_eq!((preview.status, preview.header("x-robots-tag")), (StatusCode::OK, Some("noindex, nofollow")));
    assert_eq!(get(&app(&pool, HelpCenter::Off)?, &uri, &[]).await?.status, StatusCode::NOT_FOUND, "éteint");
    for odd in [uri.to_uppercase().replace("/MEDIA/", "/media/"), "/media/x".to_owned(), "/media/%FF".to_owned()] {
        assert_eq!(get(&public, &odd, &[]).await?.status, StatusCode::NOT_FOUND, "{odd}");
    }
    sql(&pool, "UPDATE articles SET live_version = NULL, status = 'draft'").await?;
    assert_eq!(get(&public, &uri, &[("if-none-match", tag)]).await?.status, StatusCode::NOT_FOUND, "dépubliée");
    Ok(())
}

/// L'image d'un brouillon : pour une session avec D13 seulement, jamais gardée, même centre d'aide éteint.
#[tokio::test]
async fn ac_p4_t2_draft_image_for_editors_only() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    seed_image(&pool, PNG).await?;
    let uri = format!("/media/{IMAGE}");
    let cookie = session(&pool).await?;
    for help in [HelpCenter::Off, HelpCenter::Public] {
        let app = app(&pool, help)?;
        assert_eq!(get(&app, &uri, &[]).await?.status, StatusCode::NOT_FOUND, "sans session");
        assert_eq!(get(&app, &uri, &[("cookie", &cookie)]).await?.status, StatusCode::NOT_FOUND, "sans D13");
    }
    sql(&pool, "INSERT INTO agent_grants (agent_id, grant_name, granted_at) SELECT id, 'kb_edit', now() FROM agents")
        .await?;
    for help in [HelpCenter::Off, HelpCenter::Public] {
        let reply = get(&app(&pool, help)?, &uri, &[("cookie", &cookie)]).await?;
        assert_eq!((reply.status, reply.body.as_slice()), (StatusCode::OK, PNG), "{help:?}");
        assert_eq!(reply.header("cache-control"), Some("no-store"));
        assert_eq!(reply.header("content-type"), Some("image/png"));
        assert_eq!(reply.header("etag"), None);
    }
    Ok(())
}

/// Une copie rangée qui n'est pas un PNG ne part jamais ; les images ont leur propre limite par IP.
#[tokio::test]
async fn ac_p4_t2_image_checked_and_limited() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    seed_image(&pool, b"<svg>").await?;
    sql(&pool, "INSERT INTO article_version_images SELECT v.article_id, v.number, i.id FROM article_versions v, article_images i").await?;
    let app = app(&pool, HelpCenter::Public)?;
    let uri = format!("/media/{IMAGE}");
    let odd = get(&app, &uri, &[]).await?;
    assert_eq!((odd.status, odd.body.len(), odd.header("cache-control")), (StatusCode::NOT_FOUND, 0, Some("no-store")));
    for _ in 1..limits::HELP_IMAGES_MAX_PER_IP {
        get(&app, &uri, &[]).await?;
    }
    assert_eq!(get(&app, &uri, &[]).await?.status, StatusCode::TOO_MANY_REQUESTS);
    Ok(())
}

/// Les trois valeurs du réglage, et aucune autre.
#[test]
fn ac_p4_t2_help_center_values() -> R {
    for (value, mode) in [("off", HelpCenter::Off), ("preview", HelpCenter::Preview), ("public", HelpCenter::Public)] {
        assert_eq!(HelpCenter::parse(value)?, mode);
    }
    for bad in ["", "Public", "on"] {
        assert!(HelpCenter::parse(bad).is_err(), "{bad}");
    }
    Ok(())
}

/// Une base arrêtée est une panne : jamais une image vide ni introuvable.
#[tokio::test]
async fn ac_p4_t2_image_error_when_database_down() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, HelpCenter::Public)?;
    pool.close().await;
    let reply = get(&app, &format!("/media/{IMAGE}"), &[]).await?;
    assert_eq!((reply.status, reply.header("cache-control")), (StatusCode::INTERNAL_SERVER_ERROR, Some("no-store")));
    Ok(())
}
