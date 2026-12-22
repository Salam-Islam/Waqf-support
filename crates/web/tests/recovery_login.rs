//! P0-T8b3b2 : connexion par code de récupération (SPEC F-AUTH-3, AC-AUTH-4), sur une vraie base. Limites : celle de la
//! connexion par IP, et `limits::RECOVERY_MAX_ATTEMPTS_PER_IP_AND_ACCOUNT` par heure et par couple (IP, compte), comptées
//! sur une empreinte HMAC (jamais l'adresse en clair), que le compte existe ou non.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use domain::{Timestamp, limits};
use sqlx::PgPool;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::recovery_code::format_code;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;
type Reply = (StatusCode, HeaderMap, String);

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

async fn send(app: &Router, req: Request<Body>) -> R<Reply> {
    let res = app.clone().oneshot(req).await?;
    let (parts, body) = res.into_parts();
    let body = to_bytes(body, 1 << 20).await?;
    Ok((parts.status, parts.headers, String::from_utf8_lossy(&body).into_owned()))
}

/// Agent actif dont le code de récupération est `[n; 16]`.
async fn agent_with_code(pool: &PgPool, email: &str, n: u8) -> R<String> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, 'Aïcha', 'agent') RETURNING id::text",
    )
    .bind(email)
    .fetch_one(pool)
    .await?;
    sqlx::query("INSERT INTO agent_recovery_codes (agent_id, code_hash) VALUES ($1::uuid, sha256($2))")
        .bind(&id)
        .bind([n; 16].as_slice())
        .execute(pool)
        .await?;
    Ok(id)
}

/// Cookie et jeton CSRF de la page de connexion.
async fn csrf(app: &Router) -> R<(String, String)> {
    let (_, headers, html) = send(app, Request::get("/login").body(Body::empty())?).await?;
    let cookie = headers.get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    Ok((cookie, after.split('"').next().ok_or("jeton mal formé")?.to_owned()))
}

async fn recover(app: &Router, csrf: &(String, String), ip: &str, email: &str, code: &str) -> R<Reply> {
    let body = serde_json::json!({ "email": email, "code": code }).to_string();
    let req = Request::post("/login/recovery")
        .header(header::COOKIE, &csrf.0)
        .header("HX-CSRF", &csrf.1)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-waqf-client-ip", ip)
        .body(Body::from(body))?;
    send(app, req).await
}

#[tokio::test]
async fn ac_p0_t8b_recovery_login_opens_recovery_session() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent_with_code(&pool, "aicha@example.org", 1).await?;
    let app = app(&pool)?;
    let csrf = csrf(&app).await?;
    // Saisie libre : minuscules, espaces au lieu des tirets.
    let typed = format_code(&[1; 16]).to_lowercase().replace('-', " ");
    let (status, headers, body) = recover(&app, &csrf, "203.0.113.7", "Aicha@example.org", &typed).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(headers.get(header::CACHE_CONTROL).map(|v| v.as_bytes()), Some(b"no-store".as_slice()));
    assert!(headers.get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?.starts_with("__Host-sid="));
    let (agent, kind): (String, String) =
        sqlx::query_as("SELECT agent_id::text, kind FROM sessions WHERE revoked_at IS NULL").fetch_one(&pool).await?;
    assert_eq!((agent, kind.as_str()), (id, "recovery"));

    // Le même code ne sert plus ; un code inconnu, une adresse inconnue : même refus.
    let refused = recover(&app, &csrf, "203.0.113.7", "aicha@example.org", &typed).await?;
    assert_eq!(refused.0, StatusCode::UNAUTHORIZED);
    for (email, code) in [("aicha@example.org", format_code(&[2; 16])), ("inconnu@example.org", typed.clone())] {
        let other = recover(&app, &csrf, "203.0.113.7", email, &code).await?;
        assert_eq!((&other.0, &other.2), (&refused.0, &refused.2), "{email}");
    }
    let malformed = recover(&app, &csrf, "203.0.113.7", "aicha@example.org", "pas un code").await?;
    assert_eq!((&malformed.0, &malformed.2), (&refused.0, &refused.2));
    agent_with_code(&pool, "parti@example.org", 5).await?;
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE email = 'parti@example.org'").execute(&pool).await?;
    let disabled = recover(&app, &csrf, "203.0.113.7", "parti@example.org", &format_code(&[5; 16])).await?;
    assert_eq!((&disabled.0, &disabled.2), (&refused.0, &refused.2), "compte désactivé");
    Ok(())
}

/// Audit du 9 déc. 2026 (M5, décision du propriétaire) : la limite se compte par couple (IP, compte). Celui qui
/// connaît l'adresse d'un admin épuise ses essais depuis son IP, jamais ceux de l'admin depuis une autre.
#[tokio::test]
async fn ac_p0_t8b_recovery_limit_per_ip_and_account() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    agent_with_code(&pool, "aicha@example.org", 1).await?;
    agent_with_code(&pool, "autre@example.org", 3).await?;
    let app = app(&pool)?;
    let csrf = csrf(&app).await?;
    let wrong = format_code(&[9; 16]);
    // L'attaquant, d'une seule IP, sur un compte qui existe et sur un compte inconnu.
    for _ in 0..limits::RECOVERY_MAX_ATTEMPTS_PER_IP_AND_ACCOUNT {
        for email in ["aicha@example.org", "inconnu@example.org"] {
            assert_eq!(recover(&app, &csrf, "198.51.100.7", email, &wrong).await?.0, StatusCode::UNAUTHORIZED);
        }
    }
    let known = recover(&app, &csrf, "198.51.100.7", "AICHA@example.org", &format_code(&[1; 16])).await?;
    let unknown = recover(&app, &csrf, "198.51.100.7", "inconnu@example.org", &wrong).await?;
    assert_eq!(known.0, StatusCode::TOO_MANY_REQUESTS, "même le bon code, casse de l'adresse comprise");
    assert_eq!((&known.0, &known.2), (&unknown.0, &unknown.2), "429 identique, que le compte existe ou non");
    let unused: i64 =
        sqlx::query_scalar("SELECT count(*) FROM agent_recovery_codes WHERE used_at IS NULL").fetch_one(&pool).await?;
    assert_eq!(unused, 2, "aucun code consommé au-delà de la limite");
    // Un autre compte depuis la même IP n'est pas touché.
    let other = recover(&app, &csrf, "198.51.100.7", "autre@example.org", &format_code(&[3; 16])).await?;
    assert_eq!(other.0, StatusCode::OK, "{}", other.2);
    // L'admin, depuis son IP, récupère son compte malgré l'attaque.
    let owner = recover(&app, &csrf, "192.0.2.1", "aicha@example.org", &format_code(&[1; 16])).await?;
    assert_eq!(owner.0, StatusCode::OK, "{}", owner.2);
    // La limite par IP de la connexion s'applique aussi, toutes adresses confondues.
    for _ in 0..limits::LOGIN_MAX_ATTEMPTS_PER_IP {
        recover(&app, &csrf, "192.0.2.9", "x@example.org", &wrong).await?;
    }
    assert_eq!(recover(&app, &csrf, "192.0.2.9", "y@example.org", &wrong).await?.0, StatusCode::TOO_MANY_REQUESTS);
    Ok(())
}
