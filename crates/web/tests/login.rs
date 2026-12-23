//! P0-T8b2b : parcours de connexion par passkey (SPEC F-AUTH-1, SECURITY §3), sur une vraie base. La vérification
//! d'une vraie signature est couverte par l'E2E Chromium (`ac_p0_t8b_invite_to_login_e2e`) ; la suite (rotation,
//! audit, rappel) par les tests de `store::sessions::login`.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use domain::{Timestamp, limits};
use serde_json::Value;
use sqlx::PgPool;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::login::safe_next;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;
type Reply = (StatusCode, HeaderMap, String);

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;
/// Passkey anonyme (donnée de test publique de webauthn-rs-core, attestation retirée).
const PASSKEY: &str = include_str!("fixtures/passkey.json");
const CRED_ID: &str = "uZcVDBVS68E_MtAgeQpElJxldF_6cY9sSvbWqx_qRh8wiu42lyRBRmh5yFeD_r9k130dMbFHBHI9RTFgdJQIzQ";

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

/// Agent actif avec la passkey de test.
async fn agent_with_passkey(pool: &PgPool, email: &str) -> R<()> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, 'Aïcha', 'agent') RETURNING id::text",
    )
    .bind(email)
    .fetch_one(pool)
    .await?;
    sqlx::query(
        "INSERT INTO agent_passkeys (credential_id, agent_id, passkey_json, label) VALUES ($1, $2::uuid, $3::jsonb, 'P')",
    )
    .bind(data_encoding::BASE64URL_NOPAD.decode(CRED_ID.as_bytes())?)
    .bind(id)
    .bind(PASSKEY)
    .execute(pool)
    .await?;
    Ok(())
}

/// Ouvre la page de connexion et renvoie le cookie CSRF, le jeton CSRF et la page.
async fn login_page(app: &Router, uri: &str) -> R<(String, String, String)> {
    let (status, headers, html) = send(app, Request::get(uri).body(Body::empty())?).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(header::CACHE_CONTROL).map(|v| v.as_bytes()), Some(b"no-store".as_slice()));
    let cookie = headers.get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let token = after.split('"').next().ok_or("jeton mal formé")?.to_owned();
    Ok((cookie, token, html))
}

fn post(uri: &str, csrf: &(String, String, String), ip: &str, json: &str) -> R<Request<Body>> {
    Ok(Request::post(uri)
        .header(header::COOKIE, &csrf.0)
        .header("HX-CSRF", &csrf.1)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-waqf-client-ip", ip)
        .body(Body::from(json.to_owned()))?)
}

/// Forme d'une valeur JSON : les clés et le type de chaque valeur, sans les valeurs.
fn shape(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), shape(v))).collect()),
        Value::Array(items) => Value::Array(items.iter().take(1).map(shape).collect()),
        Value::String(_) => Value::from("chaîne"),
        Value::Number(_) => Value::from(0),
        other => other.clone(),
    }
}

/// Réponse de `/login/finish` pour une assertion inventée (signature fausse) et cette connexion en cours.
fn junk_assertion(login_id: &str, cred_id: &str) -> String {
    let b64 = "AAAA";
    format!(
        r#"{{"login_id":"{login_id}","next":"/","credential":{{"id":"{cred_id}","rawId":"{cred_id}","type":"public-key",
        "extensions":{{}},"response":{{"authenticatorData":"{b64}","clientDataJSON":"{b64}","signature":"{b64}","userHandle":null}}}}}}"#
    )
}

#[tokio::test]
async fn ac_p0_t8b_login_unknown_email_indistinguishable() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    agent_with_passkey(&pool, "aicha@example.org").await?;
    let app = app(&pool)?;
    let csrf = login_page(&app, "/login").await?;
    let options = |email: &str| post("/login/options", &csrf, "203.0.113.7", &format!(r#"{{"email":"{email}"}}"#));

    let (status, headers, known) = send(&app, options("Aicha@example.org")?).await?;
    assert_eq!((status, &headers[header::CACHE_CONTROL]), (StatusCode::OK, &"no-store".parse()?), "{known}");
    let known: Value = serde_json::from_str(&known)?;
    assert_eq!(known["publicKey"]["allowCredentials"][0]["id"], CRED_ID);
    assert_eq!(known["publicKey"]["rpId"], "support.example.org");

    let mut unknown = Vec::new();
    for _ in 0..2 {
        let (status, _, body) = send(&app, options("inconnu@example.org")?).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        unknown.push(serde_json::from_str::<Value>(&body)?);
    }
    let [first, second] = unknown.as_slice() else { return Err("deux réponses attendues".into()) };
    assert_eq!(shape(first), shape(&known), "même forme de réponse");
    let credentials = &first["publicKey"]["allowCredentials"];
    assert!(credentials.as_array().is_some_and(|c| !c.is_empty()), "jamais une liste vide : {credentials}");
    assert_eq!(credentials, &second["publicKey"]["allowCredentials"], "identifiants factices stables pour une adresse");
    assert_ne!(first["publicKey"]["challenge"], second["publicKey"]["challenge"]);
    assert_ne!(first["login_id"], second["login_id"]);

    // Même échec final, que l'adresse existe ou non.
    let fake_id = credentials[0]["id"].as_str().ok_or("id")?;
    let real = junk_assertion(known["login_id"].as_str().ok_or("login_id")?, CRED_ID);
    let decoy = junk_assertion(first["login_id"].as_str().ok_or("login_id")?, fake_id);
    let stale = junk_assertion(&"00".repeat(16), CRED_ID);
    let mut answers = Vec::new();
    for body in [real, decoy, stale] {
        let (status, _, text) = send(&app, post("/login/finish", &csrf, "203.0.113.7", &body)?).await?;
        answers.push((status, text));
    }
    assert_eq!(answers[0].0, StatusCode::UNAUTHORIZED);
    assert!(answers.iter().all(|a| *a == answers[0]), "échecs indiscernables : {answers:?}");
    let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions").fetch_one(&pool).await?;
    assert_eq!(sessions, 0);
    Ok(())
}

#[tokio::test]
async fn ac_p0_t8b_login_rate_limited() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    agent_with_passkey(&pool, "aicha@example.org").await?;
    let app = app(&pool)?;
    let csrf = login_page(&app, "/login").await?;
    let options = |email: &str, ip: &str| post("/login/options", &csrf, ip, &format!(r#"{{"email":"{email}"}}"#));
    for n in 0..limits::LOGIN_MAX_ATTEMPTS_PER_IP {
        let email = if n % 2 == 0 { "aicha@example.org" } else { "inconnu@example.org" };
        assert_eq!(send(&app, options(email, "203.0.113.7")?).await?.0, StatusCode::OK);
    }
    let known = send(&app, options("aicha@example.org", "203.0.113.7")?).await?;
    let unknown = send(&app, options("inconnu@example.org", "203.0.113.7")?).await?;
    let finish = send(&app, post("/login/finish", &csrf, "203.0.113.7", &junk_assertion("00", CRED_ID))?).await?;
    assert_eq!(known.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!((&known.0, &known.2), (&unknown.0, &unknown.2), "429 identique, que le compte existe ou non");
    assert_eq!((&known.0, &known.2), (&finish.0, &finish.2), "la vérification compte aussi");
    // Une IPv6 du même /64 est la même IP ; une autre IP n'est pas touchée.
    assert_eq!(send(&app, options("aicha@example.org", "2001:db8::1")?).await?.0, StatusCode::OK);
    assert_eq!(send(&app, options("aicha@example.org", "198.51.100.9")?).await?.0, StatusCode::OK);

    // Sans l'en-tête posé par Caddy, aucune tentative n'est possible (jamais d'IP supposée).
    let mut req = options("aicha@example.org", "203.0.113.8")?;
    req.headers_mut().remove("x-waqf-client-ip");
    req.headers_mut().insert("x-forwarded-for", "198.51.100.10".parse()?);
    assert_eq!(send(&app, req).await?.0, StatusCode::BAD_REQUEST);
    Ok(())
}

/// Relecture de sécurité de P0 (M1) : un /48 IPv6 (ou un /24 IPv4) ne dépasse pas `LOGIN_MAX_ATTEMPTS_PER_PREFIX`
/// tentatives par fenêtre, même réparties sur ses /64 ; un autre réseau n'est pas touché.
#[tokio::test]
async fn ac_p0_t8b_login_rate_limited_per_prefix() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let csrf = login_page(&app, "/login").await?;
    let options = |ip: &str| post("/login/options", &csrf, ip, r#"{"email":"inconnu@example.org"}"#);
    for n in 0..limits::LOGIN_MAX_ATTEMPTS_PER_PREFIX {
        assert_eq!(send(&app, options(&format!("2001:db8:1:{n:x}::1"))?).await?.0, StatusCode::OK, "/64 n° {n}");
    }
    assert_eq!(send(&app, options("2001:db8:1:ffff::1")?).await?.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(send(&app, options("2001:db8:2::1")?).await?.0, StatusCode::OK, "autre /48");
    Ok(())
}

#[test]
fn ac_p0_t8b_login_returns_to_relative_path_only() {
    for good in ["/", "/conversations/42", "/conversations?filtre=ouvert&page=2", "/a/b#c"] {
        assert_eq!(safe_next(good), good, "{good}");
    }
    let long = format!("/{}", "a".repeat(limits::LOGIN_NEXT_MAX_BYTES));
    for bad in [
        "",
        "//evil.example",
        "/\\evil.example",
        "\\\\evil.example",
        "/\t/evil.example",
        "https://evil.example/",
        "javascript:alert(1)",
        "evil.example",
        "/a\\b",
        "/a\nb",
        long.as_str(),
    ] {
        assert_eq!(safe_next(bad), "/", "{bad:?}");
    }
}

#[tokio::test]
async fn ac_p0_t8b_login_page_keeps_only_relative_next() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, _, html) = login_page(&app, "/login?next=%2Fconversations%2F42").await?;
    assert!(html.contains(r#"data-next="/conversations/42""#), "{html}");
    let (_, _, html) = login_page(&app, "/login?next=%2F%2Fevil.example").await?;
    assert!(html.contains(r#"data-next="/""#) && !html.contains("evil.example"), "{html}");
    Ok(())
}

/// Demande de l'architecte : les refus de la connexion (401, 429) sont traduits (Fluent), dans la langue du visiteur,
/// sans rien révéler de plus (même texte que l'adresse existe ou non, vérifié plus haut).
#[tokio::test]
async fn ac_p0_t8b_login_errors_translated() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let csrf = login_page(&app, "/login").await?;
    let finish = |lang: &str| -> R<Request<Body>> {
        let mut req = post("/login/finish", &csrf, "203.0.113.7", &junk_assertion("00", CRED_ID))?;
        req.headers_mut().insert(header::ACCEPT_LANGUAGE, lang.parse()?);
        Ok(req)
    };
    let mut refused = Vec::new();
    for lang in ["fr", "en", "ar"] {
        let (status, _, body) = send(&app, finish(lang)?).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        refused.push(body);
    }
    assert_eq!(refused, ["Connexion refusée.", "Sign-in refused.", "تم رفض تسجيل الدخول."]);
    for _ in 3..limits::LOGIN_MAX_ATTEMPTS_PER_IP {
        send(&app, finish("fr")?).await?;
    }
    let (status, _, body) = send(&app, finish("en")?).await?;
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::TOO_MANY_REQUESTS, "Too many attempts: try again in a few minutes.")
    );
    Ok(())
}

/// Audit du 22 déc. 2026 (10-W10) : les routes de connexion, ouvertes à tous, ne lisent pas un corps de plusieurs Mio.
#[tokio::test]
async fn ac_p0_t8b_login_bodies_are_small() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let csrf = login_page(&app, "/login").await?;
    let body = |size: usize| format!(r#"{{"email":"a@example.org","x":"{}"}}"#, "a".repeat(size));
    let max = limits::AUTH_BODY_MAX_BYTES;
    let sent = send(&app, post("/login/options", &csrf, "203.0.113.7", &body(max / 2))?).await?;
    assert_eq!(sent.0, StatusCode::OK);
    let (large, login) = (StatusCode::PAYLOAD_TOO_LARGE, StatusCode::UNAUTHORIZED);
    for (path, want) in [
        ("/login/options", large),
        ("/login/finish", large),
        ("/login/recovery", large),
        ("/invitation/x/options", large),
        ("/invitation/x/passkey", large),
        // Sans session, le corps n'est pas lu du tout.
        ("/reauth/options", login),
        ("/reauth", login),
        ("/passkeys/new/options", login),
        ("/passkeys/new/passkey", login),
    ] {
        assert_eq!(send(&app, post(path, &csrf, "203.0.113.7", &body(max))?).await?.0, want, "{path}");
    }
    Ok(())
}

/// Messages d'avertissement du journal, sans leurs champs.
#[derive(Clone, Default)]
struct Warnings(Arc<std::sync::Mutex<Vec<String>>>);

impl tracing::field::Visit for Warnings {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if let Ok(mut lines) = self.0.lock() {
            lines.push(format!("{}={value:?}", field.name()));
        }
    }
}

impl tracing::Subscriber for Warnings {
    fn enabled(&self, meta: &tracing::Metadata<'_>) -> bool {
        *meta.level() == tracing::Level::WARN
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::Id {
        tracing::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::Id, _: &tracing::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        event.record(&mut self.clone());
    }
    fn enter(&self, _: &tracing::Id) {}
    fn exit(&self, _: &tracing::Id) {}
}

/// Audit du 22 déc. 2026 (06-K2) : une passkey enregistrée que cette version ne sait plus lire laisse un avertissement,
/// qui dit combien et jamais de qui.
#[tokio::test]
async fn ac_p0_t8b_unreadable_passkey_leaves_a_warning() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    agent_with_passkey(&pool, "aicha@example.org").await?;
    let app = app(&pool)?;
    let csrf = login_page(&app, "/login").await?;
    let warnings = Warnings::default();
    let _guard = tracing::subscriber::set_default(warnings.clone());
    let ask = || post("/login/options", &csrf, "203.0.113.7", r#"{"email":"aicha@example.org"}"#);
    let seen = || warnings.0.lock().map(|lines| lines.join(" ")).unwrap_or_default();
    assert_eq!(send(&app, ask()?).await?.0, StatusCode::OK);
    assert!(!seen().contains("illisible"), "{}", seen());
    sqlx::query("UPDATE agent_passkeys SET passkey_json = '{}'").execute(&pool).await?;
    assert_eq!(send(&app, ask()?).await?.0, StatusCode::OK, "même réponse que pour une adresse inconnue");
    assert!(seen().contains("illisible") && seen().contains("nombre=1") && !seen().contains('@'), "{}", seen());
    Ok(())
}
