//! P1-T11b2 (partie A) : étiquettes sur la page d'une demande (affichage, pose, retrait). Données inventées, domaines example.*.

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
    get_lang(app, uri, who, "fr").await
}

async fn get_lang(app: &Router, uri: &str, who: &Agent, lang: &str) -> R<(StatusCode, String)> {
    let req = Request::get(uri).header(header::COOKIE, &who.cookies).header(header::ACCEPT_LANGUAGE, lang);
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Version lue dans le formulaire de la page.
async fn form_version(app: &Router, n: i64, who: &Agent) -> R<String> {
    let (_, html) = get(app, &format!("/c/WS-{n}"), who).await?;
    let after = html.split(r#"name="version" value=""#).nth(1).ok_or("pas de formulaire")?;
    Ok(after.split('"').next().ok_or("version mal formée")?.to_owned())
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

fn form(version: &str, value: &str) -> String {
    format!("version={version}&value={value}")
}

/// Ajoute un tag au catalogue ; renvoie son identifiant.
async fn tag(pool: &PgPool, slug: &str, fr: &str, ar: &str, en: &str, archived: bool) -> R<String> {
    Ok(sqlx::query_scalar(
        "INSERT INTO tags (slug, label, color, archived_at)
         VALUES ($1, jsonb_build_object('fr', $2::text, 'ar', $3::text, 'en', $4::text), '#2e7d32', CASE WHEN $5 THEN now() END)
         RETURNING id::text",
    )
    .bind(slug)
    .bind(fr)
    .bind(ar)
    .bind(en)
    .bind(archived)
    .fetch_one(pool)
    .await?)
}

/// Pose directement un tag sur la conversation (hors page).
async fn put(pool: &PgPool, n: i64, tag: &str) -> R<()> {
    sqlx::query(
        "INSERT INTO conversation_tags (conversation_id, tag_id)
         SELECT id, $2::uuid FROM conversations WHERE number = $1",
    )
    .bind(n)
    .bind(tag)
    .execute(pool)
    .await?;
    Ok(())
}

async fn tags_of(pool: &PgPool, n: i64) -> R<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT t.slug FROM conversation_tags ct JOIN conversations c ON c.id = ct.conversation_id
         JOIN tags t ON t.id = ct.tag_id WHERE c.number = $1 ORDER BY t.slug",
    )
    .bind(n)
    .fetch_all(pool)
    .await?)
}

async fn version(pool: &PgPool, n: i64) -> R<i64> {
    Ok(sqlx::query_scalar("SELECT version FROM conversations WHERE number = $1").bind(n).fetch_one(pool).await?)
}

/// Le texte d'une option du `<select id="triage-tag">` : tout le sélecteur, ou rien s'il est absent.
fn select_of(html: &str) -> &str {
    html.split(r#"<select id="triage-tag""#).nth(1).and_then(|s| s.split("</select>").next()).unwrap_or_default()
}

#[tokio::test]
async fn ac_p1_t11_tags_shown_in_details() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let (_, none) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert!(none.contains(r#"<dt>Étiquettes</dt>"#) && none.contains("Aucune"), "{none}");
    let id = tag(&pool, "billing", "Facturation", "الفوترة", "Billing", false).await?;
    put(&pool, n, &id).await?;
    let uri = format!("/c/WS-{n}");
    for (lang, label) in [("fr", "Facturation"), ("ar", "الفوترة"), ("en", "Billing"), ("de", "Facturation")] {
        let (_, html) = get_lang(&app, &uri, &agent, lang).await?;
        assert!(html.contains(&format!("<bdi>{label}</bdi>")), "{lang} : {html}");
        assert!(html.contains(r##"<svg class="tag-dot""##) && html.contains(r##"fill="#2e7d32""##), "{lang}");
        assert!(!html.contains("Aucune"), "{lang}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_tags_add_then_listed() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let id = tag(&pool, "billing", "Facturation", "الفوترة", "Billing", false).await?;
    let uri = format!("/c/WS-{n}");
    let (_, html) = get(&app, &uri, &agent).await?;
    assert!(select_of(&html).contains(&format!(r#"<option value="{id}">Facturation</option>"#)), "{html}");
    assert!(html.contains(r#"<label class="visually-hidden" for="triage-tag">"#), "{html}");
    let before = html.split(r#"<select id="triage-tag""#).next().unwrap_or_default();
    assert!(!before.rsplit("<form").next().unwrap_or_default().contains("data-save-when-changed"), "{html}");
    let v = form_version(&app, n, &agent).await?;
    let (code, redirect, _) = post(&app, n, "tag", &agent, form(&v, &id), true).await?;
    assert_eq!((code, redirect.as_deref()), (StatusCode::OK, Some(uri.as_str())));
    assert_eq!(tags_of(&pool, n).await?, ["billing"]);
    let (_, html) = get(&app, &uri, &agent).await?;
    assert!(html.contains("<bdi>Facturation</bdi>") && !html.contains("Aucune"), "{html}");
    assert!(!select_of(&html).contains(&id), "plus proposée à l'ajout : {html}");
    assert!(html.contains(&format!(r#"hx-post="/c/WS-{n}/untag""#)), "{html}");
    // La même étiquette posée deux fois : rien à changer (409), une seule ligne.
    let v = form_version(&app, n, &agent).await?;
    assert_eq!(post(&app, n, "tag", &agent, form(&v, &id), true).await?.0, StatusCode::CONFLICT);
    assert_eq!(tags_of(&pool, n).await?, ["billing"]);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_tags_remove() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let (a, b) = (
        tag(&pool, "billing", "Facturation", "الفوترة", "Billing", false).await?,
        tag(&pool, "bug", "Anomalie", "خلل", "Bug", false).await?,
    );
    put(&pool, n, &a).await?;
    put(&pool, n, &b).await?;
    let uri = format!("/c/WS-{n}");
    let (_, html) = get(&app, &uri, &agent).await?;
    assert!(html.contains("Retirer") && html.contains("Facturation"), "nom accessible du bouton : {html}");
    let v = form_version(&app, n, &agent).await?;
    let (code, redirect, _) = post(&app, n, "untag", &agent, form(&v, &a), true).await?;
    assert_eq!((code, redirect.as_deref()), (StatusCode::OK, Some(uri.as_str())));
    assert_eq!(tags_of(&pool, n).await?, ["bug"]);
    let (_, html) = get(&app, &uri, &agent).await?;
    assert!(select_of(&html).contains(&a) && !select_of(&html).contains(&b), "{html}");
    // Retirer ce qui n'y est plus : rien à changer.
    let v = form_version(&app, n, &agent).await?;
    assert_eq!(post(&app, n, "untag", &agent, form(&v, &a), true).await?.0, StatusCode::CONFLICT);
    assert_eq!(tags_of(&pool, n).await?, ["bug"]);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_tags_archived_not_offered_and_refused() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let old = tag(&pool, "old", "Ancienne", "قديمة", "Old", true).await?;
    let kept = tag(&pool, "kept", "Gardée", "محفوظة", "Kept", true).await?;
    let live = tag(&pool, "live", "Active", "نشطة", "Live", false).await?;
    put(&pool, n, &kept).await?;
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert!(select_of(&html).contains(&live), "{html}");
    assert!(!select_of(&html).contains(&old) && !select_of(&html).contains(&kept), "{html}");
    assert!(html.contains("<bdi>Gardée</bdi>"), "l'étiquette archivée déjà posée reste affichée : {html}");
    let v = form_version(&app, n, &agent).await?;
    let (code, redirect, body) = post(&app, n, "tag", &agent, form(&v, &old), true).await?;
    assert_eq!((code, redirect), (StatusCode::CONFLICT, None));
    assert!(body.contains("archivée"), "{body}");
    assert_eq!(tags_of(&pool, n).await?, ["kept"]);
    assert_eq!(version(&pool, n).await?.to_string(), v, "rien n'est écrit");
    // Elle reste retirable.
    assert_eq!(post(&app, n, "untag", &agent, form(&v, &kept), true).await?.0, StatusCode::OK);
    assert!(tags_of(&pool, n).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_tags_viewer_read_only() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let n = conversation(&pool).await?;
    let id = tag(&pool, "billing", "Facturation", "الفوترة", "Billing", false).await?;
    let spare = tag(&pool, "bug", "Anomalie", "خلل", "Bug", false).await?;
    put(&pool, n, &id).await?;
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &viewer).await?;
    assert!(html.contains("<bdi>Facturation</bdi>"), "{html}");
    for absent in ["/tag\"", "/untag\"", "triage-tag"] {
        assert!(!html.contains(absent), "{absent} : {html}");
    }
    for (route, value) in [("tag", &spare), ("untag", &id)] {
        assert_eq!(post(&app, n, route, &viewer, form("0", value), true).await?.0, StatusCode::FORBIDDEN, "{route}");
    }
    assert_eq!(tags_of(&pool, n).await?, ["billing"]);
    assert_eq!(version(&pool, n).await?, 0);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_tags_stale_version_conflict() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let id = tag(&pool, "billing", "Facturation", "الفوترة", "Billing", false).await?;
    let old = form_version(&app, n, &agent).await?;
    assert_eq!(post(&app, n, "priority", &agent, form(&old, "high"), true).await?.0, StatusCode::OK);
    let (code, redirect, body) = post(&app, n, "tag", &agent, form(&old, &id), true).await?;
    assert_eq!((code, redirect), (StatusCode::CONFLICT, None));
    assert!(body.contains("a changé depuis l'ouverture"), "{body}");
    assert!(tags_of(&pool, n).await?.is_empty());
    let fresh = form_version(&app, n, &agent).await?;
    assert_eq!(post(&app, n, "tag", &agent, form(&fresh, &id), true).await?.0, StatusCode::OK);
    assert_eq!(post(&app, n, "untag", &agent, form(&fresh, &id), true).await?.0, StatusCode::CONFLICT);
    assert_eq!(tags_of(&pool, n).await?, ["billing"], "retrait refusé sur une page périmée");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_tags_require_csrf() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let id = tag(&pool, "billing", "Facturation", "الفوترة", "Billing", false).await?;
    put(&pool, n, &id).await?;
    let other = tag(&pool, "bug", "Anomalie", "خلل", "Bug", false).await?;
    for (route, value) in [("tag", &other), ("untag", &id)] {
        assert_eq!(post(&app, n, route, &agent, form("0", value), false).await?.0, StatusCode::FORBIDDEN, "{route}");
    }
    assert_eq!(tags_of(&pool, n).await?, ["billing"]);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_tags_bad_value_400() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let v = form_version(&app, n, &agent).await?;
    for route in ["tag", "untag"] {
        for bad in ["", "pas-un-uuid", "0190a8f0-0000-7000-8000-0000000000ff%0A", "%27%3B--"] {
            let code = post(&app, n, route, &agent, form(&v, bad), true).await?.0;
            assert_eq!(code, StatusCode::BAD_REQUEST, "{route} {bad:?}");
        }
    }
    assert!(tags_of(&pool, n).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_tags_limit_20() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    for i in 0..20 {
        let id =
            tag(&pool, &format!("t{i}"), &format!("Tag {i}"), &format!("وسم {i}"), &format!("Tag {i}"), false).await?;
        put(&pool, n, &id).await?;
    }
    let extra = tag(&pool, "t99", "Tag 99", "وسم 99", "Tag 99", false).await?;
    let v = form_version(&app, n, &agent).await?;
    let (code, redirect, body) = post(&app, n, "tag", &agent, form(&v, &extra), true).await?;
    assert_eq!((code, redirect), (StatusCode::CONFLICT, None));
    assert!(body.contains("20 étiquettes"), "{body}");
    assert_eq!(tags_of(&pool, n).await?.len(), 20);
    assert_eq!(version(&pool, n).await?.to_string(), v);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_home_links_to_inbox() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    // P1-T22e : plus d'escale, l'accueil mène droit aux demandes.
    let home = Request::get("/").header(header::COOKIE, &agent.cookies).body(Body::empty())?;
    let res = app.clone().oneshot(home).await?;
    assert_eq!((res.status(), &res.headers()[header::LOCATION]), (StatusCode::SEE_OTHER, &"/inbox".parse()?));
    let res = app.clone().oneshot(Request::get("/").body(Body::empty())?).await?;
    let anonymous = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    assert!(!anonymous.contains(r#"href="/inbox""#), "{anonymous}");
    Ok(())
}
