//! P1-T12f2 : brouillon enregistré depuis le champ de réponse et rendu à l'ouverture de la demande. Données inventées,
//! domaines example.*.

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
/// Instant non rond : l'instant rendu doit revenir à la microseconde près.
const NOW: i64 = 1_796_000_000_123_457;

fn app_at(pool: &PgPool, now: i64) -> R<Router> {
    Ok(timed_app(pool, now)?.0)
}

fn app(pool: &PgPool) -> R<Router> {
    app_at(pool, NOW)
}

/// L'application et son horloge, pour des enregistrements à des instants différents.
fn timed_app(pool: &PgPool, now: i64) -> R<(Router, Arc<FakeClock>)> {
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
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(now)?));
    Ok((web::router(settings, pool.clone(), clock.clone())?, clock))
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
    path: &str,
    who: &Agent,
    form: String,
    csrf: bool,
) -> R<(StatusCode, Option<String>, String)> {
    let mut req = Request::post(format!("/c/WS-{n}/{path}"))
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8");
    if csrf {
        req = req.header("HX-CSRF", &who.token);
    }
    let res = app.clone().oneshot(req.body(Body::from(form))?).await?;
    let status = res.status();
    let redirect = res.headers().get("hx-redirect").and_then(|v| v.to_str().ok()).map(str::to_owned);
    Ok((status, redirect, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

fn form(version: &str, body: &str) -> String {
    let body: String = url::form_urlencoded::byte_serialize(body.as_bytes()).collect();
    format!("version={version}&body={body}")
}

/// Texte du brouillon rendu sur la page (attribut `data-saved` du champ), ou `None`.
fn saved(html: &str) -> Option<String> {
    let after = html.split(r#"id="reply-body""#).nth(1)?;
    let tag = after.split('>').next()?;
    let value = tag.split(r#"data-saved=""#).nth(1)?;
    Some(value.split('"').next()?.to_owned())
}

/// F-COLLAB-5 : le champ de réponse enregistre le brouillon (POST `/c/{n}/draft`, 204) ; la page le rend à son auteur
/// seul, échappé ; un texte vide l'efface ; sans jeton CSRF ou pour un observateur, refus ; une fois la réponse partie,
/// un enregistrement de l'ancienne version est ignoré et la page ne rend plus rien.
#[tokio::test]
async fn ac_p1_t12_draft_saved_from_reply_field() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let other = signed_in(&app, &pool, "b@example.org", "agent").await?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let n = conversation(&pool).await?;
    let version = form_version(&app, n, &agent).await?;
    let text = "Salam <b>\"Nadia\"</b>, je regarde.";
    let (status, _, _) = post(&app, n, "draft", &agent, form(&version, text), true).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert_eq!(saved(&html).as_deref(), Some("Salam &#60;b&#62;&#34;Nadia&#34;&#60;/b&#62;, je regarde."));
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &other).await?;
    assert_eq!(saved(&html), None, "le brouillon d'un collègue reste privé");
    assert_eq!(post(&app, n, "draft", &agent, form(&version, "x"), false).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(post(&app, n, "draft", &viewer, form(&version, "x"), true).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(post(&app, n, "draft", &agent, "version=1".to_owned(), true).await?.0, StatusCode::BAD_REQUEST);
    let confirm = format!("{}&confirm=1", form(&version, "x"));
    assert_eq!(post(&app, n, "draft", &agent, confirm, true).await?.0, StatusCode::BAD_REQUEST);
    let long = form(&version, &"a".repeat(20_001));
    assert_eq!(post(&app, n, "draft", &agent, long, true).await?.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(post(&app, n + 1, "draft", &agent, form(&version, "x"), true).await?.0, StatusCode::NOT_FOUND);
    let empty = format!("{}&seen={NOW}", form(&version, ""));
    let (status, _, _) = post(&app, n, "draft", &agent, empty, true).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert_eq!(saved(&html), None, "texte vide : brouillon effacé");
    post(&app, n, "draft", &agent, form(&version, "Avant l'envoi"), true).await?;
    let (status, _, _) = post(&app, n, "reply", &agent, form(&version, "Réponse partie"), true).await?;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = post(&app, n, "draft", &agent, form(&version, "Arrivé après l'envoi"), true).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert_eq!(saved(&html), None, "enregistrement périmé ignoré");
    Ok(())
}

/// Valeur d'un attribut du champ de réponse.
fn attribute(html: &str, name: &str) -> Option<String> {
    let tag = html.split(r#"id="reply-body""#).nth(1)?.split('>').next()?;
    Some(tag.split(&format!(r#" {name}=""#)).nth(1)?.split('"').next()?.to_owned())
}

/// Audit du 22 déc. 2026 (E2) : la page donne l'instant et la version du brouillon ; un onglet qui en connaît un plus
/// ancien est refusé (409) et reçoit le plus récent, sans rien écraser ni effacer ; `seen` illisible ou en double : 400.
#[tokio::test]
async fn ac_p1_t12_old_tab_save_refused_with_the_newer_draft() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, clock) = timed_app(&pool, NOW)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let version = form_version(&app, n, &agent).await?;
    let page = format!("/c/WS-{n}");
    assert_eq!(post(&app, n, "draft", &agent, form(&version, "vieux"), true).await?.0, StatusCode::NO_CONTENT);
    let old = attribute(&get(&app, &page, &agent).await?.1, "data-saved-at").ok_or("instant absent")?;
    assert_eq!(old, NOW.to_string());
    clock.advance(std::time::Duration::from_secs(6))?;
    let next = format!("{}&seen={old}", form(&version, "vieux, puis complet"));
    assert_eq!(post(&app, n, "draft", &agent, next, true).await?.0, StatusCode::NO_CONTENT);
    clock.advance(std::time::Duration::from_secs(6))?;
    for text in ["vieux et retouché", ""] {
        for seen in [format!("&seen={old}"), "&seen=".to_owned(), String::new()] {
            let (status, _, body) =
                post(&app, n, "draft", &agent, format!("{}{seen}", form(&version, text)), true).await?;
            assert_eq!((status, body.as_str()), (StatusCode::CONFLICT, "vieux, puis complet"), "{text:?} {seen}");
        }
    }
    let (_, html) = get(&app, &page, &agent).await?;
    assert_eq!(saved(&html).as_deref(), Some("vieux, puis complet"));
    assert_eq!(attribute(&html, "data-saved-version").as_deref(), Some(version.as_str()));
    for seen in ["abc", "-1", "1&seen=1", "99999999999999999999"] {
        let bad = format!("{}&seen={seen}", form(&version, "x"));
        assert_eq!(post(&app, n, "draft", &agent, bad, true).await?.0, StatusCode::BAD_REQUEST, "{seen}");
    }
    Ok(())
}

/// L'en-tête `X-Waqf-Draft-At` donne l'instant exact du brouillon enregistré (204) ou du plus récent (409), même si
/// l'horloge du serveur recule entre deux enregistrements.
#[tokio::test]
async fn ac_p1_t12_draft_time_returned_to_the_tab() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (first, late) = (app_at(&pool, NOW)?, app_at(&pool, NOW - 60_000_000)?);
    let agent = signed_in(&first, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let version = form_version(&first, n, &agent).await?;
    let sent = async |app: &Router, text: &str, seen: &str| -> R<(StatusCode, Option<String>)> {
        let req = Request::post(format!("/c/WS-{n}/draft"))
            .header(header::COOKIE, &agent.cookies)
            .header(header::ORIGIN, ORIGIN)
            .header("HX-CSRF", &agent.token)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
            .body(Body::from(format!("{}&seen={seen}", form(&version, text))))?;
        let res = app.clone().oneshot(req).await?;
        let at = res.headers().get("x-waqf-draft-at").and_then(|v| v.to_str().ok()).map(str::to_owned);
        Ok((res.status(), at))
    };
    let now = NOW.to_string();
    let next = (NOW + 1).to_string();
    assert_eq!(sent(&first, "un", "").await?, (StatusCode::NO_CONTENT, Some(now.clone())));
    assert_eq!(sent(&late, "un, suite", &now).await?, (StatusCode::NO_CONTENT, Some(next.clone())));
    assert_eq!(sent(&first, "vieux", &now).await?, (StatusCode::CONFLICT, Some(next.clone())));
    assert_eq!(sent(&first, "", &next).await?, (StatusCode::NO_CONTENT, None));
    Ok(())
}
