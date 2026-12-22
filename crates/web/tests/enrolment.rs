//! P0-T8a (parties 2a-i et 2a-ii) : page d'invitation et enrôlement d'une passkey, sur une vraie base.
//! L'enrôlement complet jusqu'au 201 exige une vraie attestation : il est testé de bout en bout sous Chromium,
//! avec l'authentificateur virtuel (`e2e/tests/enrolment.spec.ts`).

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use domain::ports::Clock;
use domain::{AgentId, EmailAddress, Role, Timestamp, limits};
use sqlx::PgPool;
use store::invitations;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::invitation::new_invitation_token;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;
type Reply = (StatusCode, HeaderMap, String);

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;

fn app(pool: &PgPool, clock: &Arc<FakeClock>) -> R<Router> {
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
    Ok(web::router(settings, pool.clone(), clock.clone())?)
}

async fn send(app: &Router, req: Request<Body>) -> R<Reply> {
    let res = app.clone().oneshot(req).await?;
    let (parts, body) = res.into_parts();
    let body = to_bytes(body, 1 << 20).await?;
    Ok((parts.status, parts.headers, String::from_utf8_lossy(&body).into_owned()))
}

/// Crée une invitation et renvoie le jeton du lien.
async fn invite(pool: &PgPool, at: i64) -> R<String> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, 'Admin', 'admin') RETURNING id::text",
    )
    .bind(format!("admin{at}@example.org"))
    .fetch_one(pool)
    .await?;
    let (token, hash) = new_invitation_token()?;
    let mut conn = pool.acquire().await?;
    let email = EmailAddress::parse("invitee@example.org")?;
    let now = Timestamp::from_unix_micros(at)?;
    invitations::create(&mut conn, &hash, &email, Role::Agent, AgentId::parse(&id)?, now).await?;
    Ok(token.as_str().to_owned())
}

/// Ouvre la page d'invitation et renvoie le cookie CSRF et le jeton CSRF de la page.
async fn csrf_from(app: &Router, uri: &str) -> R<(String, String)> {
    let (_, headers, html) = send(app, Request::get(uri).body(Body::empty())?).await?;
    let cookie = headers.get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    Ok((cookie, after.split('"').next().ok_or("jeton mal formé")?.to_owned()))
}

/// La page porte un jeton CSRF différent à chaque visite sans cookie : on le retire avant de comparer deux pages.
fn without_csrf_token(html: &str) -> String {
    let marker = r#"<meta name="csrf-token" content=""#;
    match html.split_once(marker) {
        Some((before, after)) => format!("{before}{marker}{}", after.split_once('"').map_or("", |(_, rest)| rest)),
        None => html.to_owned(),
    }
}

fn post_json(uri: &str, csrf: &(String, String), json: &str) -> R<Request<Body>> {
    Ok(Request::post(uri)
        .header(header::COOKIE, &csrf.0)
        .header("HX-CSRF", &csrf.1)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json.to_owned()))?)
}

#[tokio::test]
async fn ac_p0_t8a_invitation_page_hides_token_state() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    let app = app(&pool, &clock)?;
    let valid = invite(&pool, NOW).await?;
    let used = invite(&pool, NOW + 1).await?;
    let hash = web::invitation::invitation_token_hash(&used).ok_or("jeton")?;
    let mut tx = pool.begin().await?;
    invitations::accept(&mut tx, &hash, clock.now()).await?;
    tx.commit().await?;
    let expired = invite(&pool, NOW - i64::try_from(limits::INVITATION_VALIDITY.as_micros())?).await?;
    let (unknown, _) = new_invitation_token()?;
    let revoked = invite(&pool, NOW + 2).await?;
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE email = $1")
        .bind(format!("admin{}@example.org", NOW + 2))
        .execute(&pool)
        .await?;

    let (status, headers, html) = send(&app, Request::get(format!("/invitation/{valid}")).body(Body::empty())?).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert!(html.contains("invitee@example.org") && html.contains("/static/waqf-passkey.js"), "{html}");

    // Inconnu, déjà utilisé, expiré, révoqué ou mal formé : exactement la même réponse.
    let mut answers = Vec::new();
    for token in [unknown.as_str(), used.as_str(), expired.as_str(), revoked.as_str(), "pas-un-jeton"] {
        let (status, headers, html) =
            send(&app, Request::get(format!("/invitation/{token}")).body(Body::empty())?).await?;
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        answers.push((status, without_csrf_token(&html)));
    }
    assert_eq!(answers[0].0, StatusCode::NOT_FOUND);
    assert!(answers.iter().all(|a| *a == answers[0]), "les refus doivent être indiscernables");
    Ok(())
}

#[tokio::test]
async fn ac_p0_t8a_enrolment_options_need_valid_invitation_and_name() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    let app = app(&pool, &clock)?;
    let token = invite(&pool, NOW).await?;
    let uri = format!("/invitation/{token}");
    let csrf = csrf_from(&app, &uri).await?;

    // Trop long, vide, retour à la ligne ou marque bidi (M2) : refusés au moment de la saisie.
    let long = "é".repeat(limits::AGENT_DISPLAY_NAME_MAX_CHARS + 1);
    for bad_name in ["", "   ", &long, r"Aïcha\nAdmin", r"\u202enimdA"] {
        let json = format!(r#"{{"display_name":"{bad_name}"}}"#);
        let (status, _, _) = send(&app, post_json(&format!("{uri}/options"), &csrf, &json)?).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "nom {bad_name:?}");
    }
    let (unknown, _) = new_invitation_token()?;
    let json = r#"{"display_name":"Aïcha"}"#;
    let (status, _, _) =
        send(&app, post_json(&format!("/invitation/{}/options", unknown.as_str()), &csrf, json)?).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, headers, body) = send(&app, post_json(&format!("{uri}/options"), &csrf, json)?).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    let options: serde_json::Value = serde_json::from_str(&body)?;
    assert_eq!(options["publicKey"]["rp"]["id"], "support.example.org");
    assert_eq!(options["publicKey"]["user"]["name"], "invitee@example.org");
    assert!(options["publicKey"]["challenge"].as_str().is_some_and(|c| c.len() >= 43));
    Ok(())
}

#[tokio::test]
async fn ac_p0_t8a_enrolment_finish_needs_pending_options() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    let app = app(&pool, &clock)?;
    let token = invite(&pool, NOW).await?;
    let uri = format!("/invitation/{token}");
    let csrf = csrf_from(&app, &uri).await?;
    let fake = r#"{"id":"AA","rawId":"AA","type":"public-key","extensions":{},"response":{"attestationObject":"AA","clientDataJSON":"AA"}}"#;

    // Sans « options » préalables, puis avec des options expirées (5 min) : refus, et l'invitation reste utilisable.
    let (status, _, _) = send(&app, post_json(&format!("{uri}/passkey"), &csrf, fake)?).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = send(&app, post_json(&format!("{uri}/options"), &csrf, r#"{"display_name":"Ali"}"#)?).await?;
    assert_eq!(status, StatusCode::OK);
    clock.set(clock.now().checked_add(limits::ENROLMENT_VALIDITY)?);
    let (status, _, _) = send(&app, post_json(&format!("{uri}/passkey"), &csrf, fake)?).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = send(&app, Request::get(&uri).body(Body::empty())?).await?;
    assert_eq!(status, StatusCode::OK, "l'invitation n'a pas été consommée");

    // Réponse d'authentificateur invalide : refusée, invitation toujours utilisable.
    let (status, _, _) = send(&app, post_json(&format!("{uri}/options"), &csrf, r#"{"display_name":"Ali"}"#)?).await?;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = send(&app, post_json(&format!("{uri}/passkey"), &csrf, fake)?).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let agents: i64 =
        sqlx::query_scalar("SELECT count(*) FROM agents WHERE email = 'invitee@example.org'").fetch_one(&pool).await?;
    assert_eq!(agents, 0);
    Ok(())
}
