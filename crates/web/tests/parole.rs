//! P1-T21d2 : barre de parole (`POST /parole`) et sa place dans la demande. Données inventées,
//! domaines example.*.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::Timestamp;
use serde_json::json;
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

/// `POST /parole` comme l'envoie la barre, avec ou sans jeton CSRF ; renvoie le statut, l'en-tête Cache-Control et le corps.
async fn say(app: &Router, who: &Agent, form: &str, csrf: bool) -> R<(StatusCode, Option<String>, String)> {
    let mut req = Request::post("/parole")
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8");
    if csrf {
        req = req.header("HX-CSRF", &who.token);
    }
    let res = app.clone().oneshot(req.body(Body::from(form.to_owned()))?).await?;
    let status = res.status();
    let cache = res.headers().get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()).map(str::to_owned);
    Ok((status, cache, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

fn texte(text: &str) -> String {
    let text: String = url::form_urlencoded::byte_serialize(text.as_bytes()).collect();
    format!("texte={text}")
}

async fn understood(app: &Router, who: &Agent, text: &str) -> R<serde_json::Value> {
    let (status, cache, body) = say(app, who, &texte(text), true).await?;
    assert_eq!((status, cache.as_deref()), (StatusCode::OK, Some("no-store")), "{text} : {body}");
    Ok(serde_json::from_str(&body)?)
}

/// La barre rend ce que l'interpréteur a compris : aller (tout de suite), agir (après Valider), préparer, refuser.
#[tokio::test]
async fn ac_p1_t21_parole_answers_what_was_understood() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let cases = [
        ("Résoudre", json!({ "kind": "act", "target": "palette-action-resolve" })),
        ("je prends", json!({ "kind": "act", "target": "palette-action-assign-me" })),
        ("répondre", json!({ "kind": "show", "target": "palette-action-reply" })),
        ("priorité", json!({ "kind": "show", "target": "palette-action-priority" })),
        ("libres", json!({ "kind": "show", "target": "palette-view-unassigned" })),
        ("الكل", json!({ "kind": "show", "target": "palette-view-open" })),
        ("réponse type Colis perdu", json!({ "kind": "prepare", "words": "colis perdu" })),
        ("envoyer", json!({ "kind": "refused" })),
        ("bonjour", json!({ "kind": "unknown" })),
        ("résoudre et reporter", json!({ "kind": "unknown" })),
    ];
    for (text, expected) in cases {
        assert_eq!(understood(&app, &agent, text).await?, expected, "{text}");
    }
    Ok(())
}

/// Le jeton CSRF et la session sont exigés ; un seul champ `texte` ; le corps est borné.
#[tokio::test]
async fn ac_p1_t21_parole_is_guarded() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    assert_eq!(say(&app, &agent, &texte("résoudre"), false).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(say(&app, &agent, "texte=a&texte=b", true).await?.0, StatusCode::BAD_REQUEST);
    assert_eq!(say(&app, &agent, "autre=a", true).await?.0, StatusCode::BAD_REQUEST);
    let big = format!("texte={}", "a".repeat(domain::limits::PAROLE_FORM_MAX_BYTES));
    assert_eq!(say(&app, &agent, &big, true).await?.0, StatusCode::PAYLOAD_TOO_LARGE);
    sqlx::query("DELETE FROM sessions").execute(&pool).await?;
    assert_eq!(say(&app, &agent, &texte("résoudre"), true).await?.0, StatusCode::UNAUTHORIZED);
    Ok(())
}

/// Dans une demande, la barre est en bas de notre moitié, cachée sans script ; chaque geste qu'elle peut nommer y
/// désigne une commande de la palette présente dans la page.
#[tokio::test]
async fn ac_p1_t21_parole_bar_points_at_palette_commands() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let (status, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert_eq!(status, StatusCode::OK);
    let nous = html.split("<section class=\"nous\">").nth(1).ok_or("pas de moitié nous")?;
    let barre = nous.split("<div class=\"barre\" id=\"barre\">").nth(1).ok_or("pas de barre")?;
    assert!(barre.contains("<form class=\"parole\" id=\"parole\" hx-morph-skip hidden"), "{barre}");
    for needed in [
        "<label class=\"visually-hidden\" for=\"parole-texte\">Dire un ordre</label>",
        "id=\"parole-etat\" class=\"parole-etat\" role=\"status\"",
        "id=\"parole-gestes\" class=\"parole-gestes\" hidden",
        "maxlength=\"200\"",
    ] {
        assert!(barre.contains(needed), "{needed} : {barre}");
    }
    for text in ["répondre", "assigner", "je prends", "reporter", "résoudre", "priorité", "langue", "spam", "à moi"]
    {
        let target = understood(&app, &agent, text).await?["target"].as_str().ok_or("pas de cible")?.to_owned();
        assert!(html.contains(&format!("id=\"{target}\"")), "{text} : {target} absent de la page");
    }
    Ok(())
}
