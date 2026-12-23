//! P0-T8b1 : jeton et cookie de session, déconnexion (SECURITY §3, SPEC F-AUTH-4), sur une vraie base.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use data_encoding::BASE64URL_NOPAD;
use domain::audit::IpHash;
use domain::{AgentId, EmailAddress, Timestamp};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use store::recovery::{self, RecoveryCodeHash, RecoveryLogin};
use store::sessions;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::{new_session_token, session_cookie};
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;
const CLEARED: &str = "__Host-sid=; Path=/; Max-Age=0; Secure; HttpOnly; SameSite=Strict";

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

async fn send(app: &Router, req: Request<Body>) -> R<(StatusCode, HeaderMap, String)> {
    let res = app.clone().oneshot(req).await?;
    let (parts, body) = res.into_parts();
    let body = to_bytes(body, 1 << 20).await?;
    Ok((parts.status, parts.headers, String::from_utf8_lossy(&body).into_owned()))
}

async fn agent(pool: &PgPool) -> R<AgentId> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'Aïcha', 'agent') RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    Ok(AgentId::parse(&id)?)
}

/// Ouvre une session pour `agent` et renvoie le jeton du cookie.
async fn open(pool: &PgPool, agent: AgentId) -> R<String> {
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &hash, agent, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok(token.as_str().to_owned())
}

#[tokio::test]
async fn ac_p0_t8b_session_token_random_and_stored_hashed() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool).await?;
    let (first, second) = (open(&pool, id).await?, open(&pool, id).await?);
    assert_ne!(first, second, "un jeton neuf à chaque session");
    let raw = BASE64URL_NOPAD.decode(first.as_bytes())?;
    assert_eq!((first.len(), raw.len()), (43, 32), "256 bits en base64url sans remplissage");
    let stored: Vec<Vec<u8>> = sqlx::query_scalar("SELECT id_hash FROM sessions").fetch_all(&pool).await?;
    assert!(stored.contains(&Sha256::digest(&raw).to_vec()), "empreinte SHA-256 en base");
    assert!(!stored.contains(&raw), "jamais le jeton lui-même");
    assert!(!format!("{:?}", new_session_token()?.0).contains(&first), "Debug masque le jeton");
    Ok(())
}

#[test]
fn ac_p0_t8b_session_cookie_flags() -> R<()> {
    let (token, _) = new_session_token()?;
    assert_eq!(
        session_cookie(&token),
        format!("__Host-sid={}; Path=/; Max-Age=604800; Secure; HttpOnly; SameSite=Strict", token.as_str())
    );
    Ok(())
}

#[tokio::test]
async fn ac_p0_t8b_logout_revokes_session() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let id = agent(&pool).await?;
    let token = open(&pool, id).await?;
    let (_, headers, _) = send(&app, Request::get("/").body(Body::empty())?).await?;
    let csrf_cookie =
        headers.get(header::SET_COOKIE).ok_or("cookie CSRF")?.to_str()?.split(';').next().ok_or("vide")?.to_owned();
    // Le jeton CSRF est lié à la session du navigateur (P0-T8b4b) : un jeton par jeu de cookies.
    let logout = async |cookie: String, signed_in: bool| -> R<(StatusCode, HeaderMap, String)> {
        let at = if signed_in { "/passkeys" } else { "/" };
        let page = Request::get(at).header(header::COOKIE, cookie.clone()).body(Body::empty())?;
        let (_, _, html) = send(&app, page).await?;
        let csrf_token = html
            .split(r#"<meta name="csrf-token" content=""#)
            .nth(1)
            .ok_or("jeton")?
            .split('"')
            .next()
            .ok_or("jeton")?;
        let req = Request::post("/logout")
            .header(header::COOKIE, cookie)
            .header("HX-CSRF", csrf_token)
            .header(header::ORIGIN, ORIGIN)
            .body(Body::empty())?;
        send(&app, req).await
    };

    let (status, headers, _) = logout(format!("{csrf_cookie}; __Host-sid={token}"), true).await?;
    assert_eq!((status, &headers[header::LOCATION]), (StatusCode::SEE_OTHER, &"/".parse::<header::HeaderValue>()?));
    assert_eq!(headers[header::SET_COOKIE], CLEARED, "le navigateur oublie le cookie");
    let revoked: bool = sqlx::query_scalar("SELECT revoked_at IS NOT NULL FROM sessions").fetch_one(&pool).await?;
    assert!(revoked);
    let line: (String, Option<String>, String) =
        sqlx::query_as("SELECT actor_kind, actor_id::text, action FROM audit.audit_log ORDER BY seq DESC LIMIT 1")
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        line,
        ("agent".to_owned(), Some(id.as_uuid().to_string()), "agent.logout".to_owned()),
        "acteur venu de la session"
    );

    // Session déjà révoquée, ou pas de session : même réponse, rien de plus à l'audit.
    for cookie in [format!("{csrf_cookie}; __Host-sid={token}"), csrf_cookie.to_owned()] {
        let (status, headers, _) = logout(cookie, false).await?;
        assert_eq!(
            (status, &headers[header::SET_COOKIE]),
            (StatusCode::SEE_OTHER, &CLEARED.parse::<header::HeaderValue>()?)
        );
    }
    let lines: i64 = sqlx::query_scalar("SELECT count(*) FROM audit.audit_log WHERE action = 'agent.logout'")
        .fetch_one(&pool)
        .await?;
    assert_eq!(lines, 1);
    Ok(())
}

/// Demande de l'architecte (relecture de #45) : la déconnexion révoque aussi une session « recovery » (poste partagé),
/// avec l'agent de la session pour acteur.
#[tokio::test]
async fn ac_p0_t8b_logout_revokes_recovery_session() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let id = agent(&pool).await?;
    sqlx::query("INSERT INTO agent_recovery_codes (agent_id, code_hash) VALUES ($1::uuid, sha256($2))")
        .bind(id.as_uuid().to_string())
        .bind([0u8; 16].as_slice())
        .execute(&pool)
        .await?;
    let (token, hash) = new_session_token()?;
    let email = EmailAddress::parse("a@example.org")?;
    let login = RecoveryLogin {
        email: &email,
        code: &RecoveryCodeHash::of_code(&[0; 16]),
        new_session: &hash,
        old_session: None,
        ip_hash: IpHash::from_bytes([7; 32]),
    };
    let mut tx = pool.begin().await?;
    assert_eq!(recovery::consume(&mut tx, login, Timestamp::from_unix_micros(NOW)?).await?, Some(id));
    tx.commit().await?;

    let (_, headers, _) = send(&app, Request::get("/").body(Body::empty())?).await?;
    let csrf_cookie =
        headers.get(header::SET_COOKIE).ok_or("cookie CSRF")?.to_str()?.split(';').next().ok_or("vide")?;
    let page = Request::get("/").header(header::COOKIE, format!("{csrf_cookie}; __Host-sid={}", token.as_str()));
    let (_, _, html) = send(&app, page.body(Body::empty())?).await?;
    let csrf_token =
        html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("jeton")?.split('"').next().ok_or("jeton")?;
    let logout = Request::post("/logout")
        .header(header::COOKIE, format!("{csrf_cookie}; __Host-sid={}", token.as_str()))
        .header("HX-CSRF", csrf_token)
        .header(header::ORIGIN, ORIGIN)
        .body(Body::empty())?;
    assert_eq!(send(&app, logout).await?.0, StatusCode::SEE_OTHER);
    let revoked: bool = sqlx::query_scalar("SELECT revoked_at IS NOT NULL FROM sessions").fetch_one(&pool).await?;
    assert!(revoked, "session recovery révoquée côté serveur");
    let line: (Option<String>, String) =
        sqlx::query_as("SELECT actor_id::text, action FROM audit.audit_log ORDER BY seq DESC LIMIT 1")
            .fetch_one(&pool)
            .await?;
    assert_eq!(line, (Some(id.as_uuid().to_string()), "agent.logout".to_owned()), "acteur venu de la session");
    Ok(())
}

/// « Déconnecter mes autres sessions » (SPEC F-AUTH-4) : toutes les autres sessions de l'agent sont révoquées, la
/// session courante et celles des autres agents gardées ; l'action est inscrite à l'audit avec l'agent de la session.
#[tokio::test]
async fn ac_p0_t8b_logout_other_sessions() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let id = agent(&pool).await?;
    let other: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('b@example.org', 'Bilal', 'agent') RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let (current, elsewhere, kept) =
        (open(&pool, id).await?, open(&pool, id).await?, open(&pool, AgentId::parse(&other)?).await?);

    let (_, headers, html) = send(&app, Request::get("/").body(Body::empty())?).await?;
    assert!(!html.contains("/sessions/others"), "pas de bouton sans session");
    let anonymous =
        html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("jeton")?.split('"').next().ok_or("jeton")?;
    let csrf_cookie =
        headers.get(header::SET_COOKIE).ok_or("cookie CSRF")?.to_str()?.split(';').next().ok_or("vide")?.to_owned();
    let page = Request::get("/passkeys").header(header::COOKIE, format!("{csrf_cookie}; __Host-sid={current}"));
    let (_, _, html) = send(&app, page.body(Body::empty())?).await?;
    assert!(html.contains(r#"hx-post="/sessions/others""#), "{html}");
    let token =
        html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("jeton")?.split('"').next().ok_or("jeton")?;
    let revoke = |sid: &str, token: &str| {
        Request::post("/sessions/others")
            .header(header::COOKIE, format!("{csrf_cookie}; __Host-sid={sid}"))
            .header("HX-CSRF", token)
            .header(header::ORIGIN, ORIGIN)
            .body(Body::empty())
    };
    assert_eq!(send(&app, revoke("inconnu", anonymous)?).await?.0, StatusCode::UNAUTHORIZED, "sans session");
    let (status, _, body) = send(&app, revoke(&current, token)?).await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    let open_sessions: Vec<String> =
        sqlx::query_scalar("SELECT encode(id_hash, 'hex') FROM sessions WHERE revoked_at IS NULL ORDER BY 1")
            .fetch_all(&pool)
            .await?;
    let hex = |token: &str| -> R<String> {
        Ok(data_encoding::HEXLOWER.encode(&Sha256::digest(BASE64URL_NOPAD.decode(token.as_bytes())?)))
    };
    let mut expected = vec![hex(&current)?, hex(&kept)?];
    expected.sort();
    assert_eq!(open_sessions, expected, "seule la session de {elsewhere} est révoquée");
    let line: (Option<String>, String) =
        sqlx::query_as("SELECT actor_id::text, action FROM audit.audit_log ORDER BY seq DESC LIMIT 1")
            .fetch_one(&pool)
            .await?;
    assert_eq!(line, (Some(id.as_uuid().to_string()), "agent.sessions.revoked_others".to_owned()));

    // Demande de l'architecte (relecture de #49) : l'agent est prévenu par email (outbox), une seule fois par action
    // qui révoque quelque chose ; une seconde action qui ne révoque rien n'envoie rien de plus.
    let alerts = async || -> R<Vec<(String, String)>> {
        Ok(sqlx::query_as(
            "SELECT payload->>'template', payload->>'agent_id' FROM outbox WHERE kind = 'notify_agent' ORDER BY id",
        )
        .fetch_all(&pool)
        .await?)
    };
    assert_eq!(alerts().await?, vec![("agent_sessions_revoked".to_owned(), id.as_uuid().to_string())]);
    assert_eq!(send(&app, revoke(&current, token)?).await?.0, StatusCode::OK);
    assert_eq!(alerts().await?.len(), 1, "rien de révoqué, pas d'alerte");
    Ok(())
}

/// Audit du 22 déc. 2026 (10-W10) : base en panne à la déconnexion, la page dit l'échec (la session vit encore côté
/// serveur) mais le navigateur oublie le cookie, comme la personne l'a demandé.
#[tokio::test]
async fn ac_p0_t8b_logout_clears_cookie_when_database_fails() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let token = open(&pool, agent(&pool).await?).await?;
    let (_, headers, _) = send(&app, Request::get("/").body(Body::empty())?).await?;
    let csrf = headers.get(header::SET_COOKIE).ok_or("cookie")?.to_str()?.split(';').next().ok_or("vide")?.to_owned();
    let cookie = format!("{csrf}; __Host-sid={token}");
    let page = Request::get("/passkeys").header(header::COOKIE, cookie.clone()).body(Body::empty())?;
    let html = send(&app, page).await?.2;
    let meta = r#"<meta name="csrf-token" content=""#;
    let value = html.split(meta).nth(1).and_then(|rest| rest.split('"').next()).ok_or("jeton")?;
    pool.close().await;
    let req = Request::post("/logout")
        .header(header::COOKIE, cookie)
        .header("HX-CSRF", value)
        .header(header::ORIGIN, ORIGIN)
        .body(Body::empty())?;
    let (status, headers, _) = send(&app, req).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(headers.get(header::SET_COOKIE).ok_or("cookie gardé")?, CLEARED);
    Ok(())
}
