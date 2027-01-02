//! P6-T4a : l'étiquette proposée par l'IA, dans la page d'une demande. Aucun modèle n'est appelé. Données inventées, domaines
//! `example.*`.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::Timestamp;
use domain::ai_run::Usage;
use domain::{ConversationId, TagId};
use sqlx::PgPool;
use store::ai_runs::Plan;
use store::ai_tags;
use store::sessions;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, IpHashKey, Options, PublicOrigin, Settings, Shared};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;

struct NoTasks;

impl domain::ports::TaskHealth for NoTasks {
    fn stalled(&self, _: Timestamp) -> Vec<&'static str> {
        Vec::new()
    }
}

/// `ai` : un modèle est configuré.
fn app(pool: &PgPool, ai: bool) -> R<Router> {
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
    let options = Options { ai: ai.then(|| web::AiModel::new(web::AiPlace::Ours, |_| 0)), ..Options::default() };
    Ok(web::router_with_tasks(settings, pool.clone(), clock, Arc::new(NoTasks), Shared::default(), options)?)
}

/// Destination d'une réponse acceptée : `HX-Redirect` (autre page), ou la page relue sans rechargement (`HX-Location`,
/// P1-T20c).
fn destination(headers: &header::HeaderMap) -> Option<String> {
    if let Some(to) = headers.get("hx-redirect") {
        return to.to_str().ok().map(str::to_owned);
    }
    let location: serde_json::Value = serde_json::from_slice(headers.get("hx-location")?.as_bytes()).ok()?;
    location.get("path")?.as_str().map(str::to_owned)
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

/// Envoi d'un formulaire de la page, avec ou sans jeton CSRF.
async fn post(
    app: &Router,
    uri: &str,
    body: String,
    who: &Agent,
    csrf: bool,
) -> R<(StatusCode, Option<String>, String)> {
    let mut req = Request::post(uri)
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8");
    if csrf {
        req = req.header("HX-CSRF", &who.token);
    }
    let res = app.clone().oneshot(req.body(Body::from(body))?).await?;
    let (status, to) = (res.status(), destination(res.headers()));
    Ok((status, to, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Une demande, la fonction allumée, et l'étiquette « Écran » proposée comme le ferait la tâche de fond : (numéro, étiquette).
async fn suggested(pool: &PgPool) -> R<(i64, String)> {
    sqlx::query("UPDATE service_settings SET ai_on = true, ai_uses = '{tags:server}'").execute(pool).await?;
    let tag: String = sqlx::query_scalar(
        "INSERT INTO tags (slug, label, color, description)
         VALUES ('ecran', '{\"fr\":\"Écran <b>\",\"ar\":\"شاشة\",\"en\":\"Screen\"}', '#336699', 'écran noir') RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    let n = conversation(pool).await?;
    let id: String = sqlx::query_scalar(
        "WITH c AS (UPDATE conversations SET created_at = 'epoch'::timestamptz + $2 * interval '1 microsecond' WHERE number = $1
                    RETURNING id, contact_id)
         INSERT INTO messages (conversation_id, kind, author_contact_id, body_text) SELECT id, 'inbound', contact_id, 'Écran noir' FROM c
         RETURNING conversation_id::text",
    )
    .bind(n)
    .bind(NOW)
    .fetch_one(pool)
    .await?;
    let (mut conn, now) = (pool.acquire().await?, Timestamp::from_unix_micros(NOW)?);
    let plan = Plan { model: "essai", rules_version: 1, worst: Usage::default() };
    let job = ai_tags::claim(&mut conn, plan, now).await?.ok_or("rien à lire")?;
    assert_eq!(job.conversation, ConversationId::parse(&id)?);
    assert!(ai_tags::finish(&mut conn, job.conversation, Some(TagId::parse(&tag)?), Usage::default(), now).await?);
    Ok((n, tag))
}

/// Le bloc de la proposition, dans la page de la demande.
async fn block(app: &Router, n: i64, who: &Agent) -> R<Option<String>> {
    let (status, html) = get(app, &format!("/c/WS-{n}"), who).await?;
    assert_eq!(status, StatusCode::OK);
    Ok(html.split(r#"<div class="tag-ia""#).nth(1).and_then(|rest| rest.split("</div>").next()).map(str::to_owned))
}

/// L'agent voit la proposition, l'ajoute par le geste habituel, et elle devient une étiquette comme les autres, posée par l'agent.
#[tokio::test]
async fn ac_p6_t4_agent_accepts_the_suggested_tag() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let (n, tag) = suggested(&pool).await?;
    let shown = block(&app, n, &agent).await?.ok_or("pas de proposition")?;
    for part in [
        "Proposée par l’IA",
        "Écran &#60;b&#62;",
        r#"title="écran noir""#,
        "Ajouter</button>",
        "Écarter</button>",
        &tag,
    ] {
        assert!(shown.contains(part), "{part} : {shown}");
    }
    let uri = format!("/c/WS-{n}/tag");
    assert_eq!(post(&app, &uri, format!("version=0&value={tag}"), &agent, true).await?.0, StatusCode::OK);
    assert!(block(&app, n, &agent).await?.is_none(), "posée : plus rien à proposer");
    let by: (String, String) =
        sqlx::query_as("SELECT type, actor_kind FROM conversation_events").fetch_one(&pool).await?;
    assert_eq!(by, ("Tagged".to_owned(), "agent".to_owned()));
    Ok(())
}

/// Écartée par un agent : plus personne ne la voit, rien n'est posé ; un second envoi dit pourquoi il ne fait rien.
#[tokio::test]
async fn ac_p6_t4_agent_dismisses_the_suggested_tag() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let other = signed_in(&app, &pool, "b@example.org", "agent").await?;
    let reader = signed_in(&app, &pool, "lecteur@example.org", "viewer").await?;
    let (n, tag) = suggested(&pool).await?;
    let (uri, good) = (format!("/c/WS-{n}/tag/dismiss"), format!("value={tag}"));
    assert!(block(&app, n, &reader).await?.is_none(), "un observateur ne classe pas");
    assert_eq!(post(&app, &uri, good.clone(), &reader, true).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(post(&app, &uri, good.clone(), &agent, false).await?.0, StatusCode::FORBIDDEN, "sans jeton");
    for bad in ["", "value=x", &format!("tag={tag}"), &format!("{good}&version=0")] {
        assert_eq!(post(&app, &uri, bad.to_owned(), &agent, true).await?.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    for absent in ["/c/WS-999/tag/dismiss", "/c/x/tag/dismiss"] {
        assert_eq!(post(&app, absent, good.clone(), &agent, true).await?.0, StatusCode::NOT_FOUND, "{absent}");
    }
    assert!(block(&app, n, &other).await?.is_some(), "aucun refus n'a rien changé");
    let (status, to, _) = post(&app, &uri, good.clone(), &agent, true).await?;
    assert_eq!((status, to.as_deref()), (StatusCode::OK, Some(format!("/c/WS-{n}").as_str())));
    assert!(block(&app, n, &other).await?.is_none());
    let (status, _, said) = post(&app, &uri, good, &other, true).await?;
    assert_eq!(
        (status, said.as_str()),
        (StatusCode::CONFLICT, "Cette proposition a déjà été écartée. Rechargez la page.")
    );
    let posed: i64 = sqlx::query_scalar("SELECT count(*) FROM conversation_tags").fetch_one(&pool).await?;
    assert_eq!(posed, 0);
    Ok(())
}

/// Fonction éteinte, IA éteinte ou aucun modèle : la proposition déjà écrite ne paraît plus.
#[tokio::test]
async fn ac_p6_t4_suggestion_hidden_once_turned_off() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (with, without) = (app(&pool, true)?, app(&pool, false)?);
    let agent = signed_in(&with, &pool, "a@example.org", "agent").await?;
    let (n, _) = suggested(&pool).await?;
    assert!(block(&without, n, &agent).await?.is_none());
    for off in [
        "UPDATE service_settings SET ai_uses = '{}'",
        "UPDATE service_settings SET ai_on = false, ai_uses = '{tags:server}'",
    ] {
        sqlx::query(off).execute(&pool).await?;
        assert!(block(&with, n, &agent).await?.is_none(), "{off}");
    }
    sqlx::query("UPDATE service_settings SET ai_on = true").execute(&pool).await?;
    assert!(block(&with, n, &agent).await?.is_some());
    Ok(())
}
