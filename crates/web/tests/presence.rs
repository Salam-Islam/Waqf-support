//! P1-T11c : présence sur une demande. La page envoie un battement toutes les 10 s (`viewing`, ou `composing` quand le
//! champ de réponse n'est pas vide) et reçoit la liste des collègues présents. Horloge simulée, données inventées.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use std::time::Duration;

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
const NOW: i64 = 1_796_000_000_000_000;

fn app(pool: &PgPool) -> R<(Router, Arc<FakeClock>)> {
    let settings = Settings {
        public_origin: PublicOrigin::parse(ORIGIN)?,
        client_ip: ClientIpSource::parse("proxy", &PublicOrigin::parse(ORIGIN)?)?,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        allowed_links: domain::response::AllowedLinks::default(),
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
    };
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok((web::router(settings, pool.clone(), clock.clone())?, clock))
}

/// Session d'un agent de rôle `role` : cookie de session et de CSRF, jeton CSRF.
struct Agent {
    cookies: String,
    token: String,
}

async fn signed_in(app: &Router, pool: &PgPool, email: &str, name: &str, role: &str) -> R<Agent> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, $3, $2::agent_role) RETURNING id::text",
    )
    .bind(email)
    .bind(role)
    .bind(name)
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

/// Battement tel que l'envoie htmx : `kind=…`, avec le jeton CSRF ; une liste ou un refus du gestionnaire est `no-store`.
async fn beat(app: &Router, n: i64, who: &Agent, form: &str) -> R<(StatusCode, String)> {
    let req = Request::post(format!("/c/WS-{n}/presence"))
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
        .header(header::COOKIE, &who.cookies)
        .header("HX-CSRF", &who.token);
    let res = app.clone().oneshot(req.body(Body::from(form.to_owned()))?).await?;
    let status = res.status();
    let cache = res.headers().get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok());
    if status.is_success() || status == StatusCode::BAD_REQUEST || status == StatusCode::NOT_FOUND {
        assert_eq!(cache, Some("no-store"), "{form:?}");
    }
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 20).await?.to_vec())?))
}

/// Chaque agent voit les autres (pas lui-même) : « consulte » ou « écrit une réponse », jusqu'à 30 s après leur
/// dernier battement. Un nom est neutralisé (caractères de direction retirés) et isolé dans `<bdi>`.
#[tokio::test]
async fn ac_p1_t11_presence_shows_colleagues_until_30s() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, clock) = app(&pool)?;
    let me = signed_in(&app, &pool, "moi@example.org", "Moi", "agent").await?;
    let amina = signed_in(&app, &pool, "amina@example.org", "Amina\u{202e}", "agent").await?;
    let n = conversation(&pool).await?;

    let (status, html) = beat(&app, n, &me, "kind=viewing").await?;
    assert_eq!((status, html.contains("Moi")), (StatusCode::OK, false), "on ne se voit pas : {html}");
    let (status, html) = beat(&app, n, &amina, "kind=composing").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("<bdi>Moi</bdi> consulte"), "{html}");
    let (_, html) = beat(&app, n, &me, "kind=viewing").await?;
    assert!(html.contains("<bdi>Amina</bdi> écrit une réponse"), "{html}");

    clock.advance(Duration::from_secs(29))?;
    let (_, html) = beat(&app, n, &me, "kind=viewing").await?;
    assert!(html.contains("<bdi>Amina</bdi>"), "toujours là à 29 s : {html}");
    clock.advance(Duration::from_secs(1))?;
    let (_, html) = beat(&app, n, &me, "kind=viewing").await?;
    assert!(!html.contains("Amina"), "partie à 30 s : {html}");
    Ok(())
}

/// Un `viewer` signale qu'il consulte, jamais qu'il écrit (403). Champ inconnu, doublé ou valeur hors liste : 400.
/// Demande inconnue : 404. Sans cookie de session : refus (403 de la protection CSRF). Compte désactivé après sa
/// connexion, cookies valides : 401. Aucun refus n'écrit rien.
#[tokio::test]
async fn ac_p1_t11_presence_beat_is_checked() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, _) = app(&pool)?;
    let viewer = signed_in(&app, &pool, "v@example.org", "Lecteur", "viewer").await?;
    let n = conversation(&pool).await?;
    assert_eq!(beat(&app, n, &viewer, "kind=viewing").await?.0, StatusCode::OK);
    assert_eq!(beat(&app, n, &viewer, "kind=composing").await?.0, StatusCode::FORBIDDEN);
    for bad in ["", "kind=typing", "kind=viewing&kind=viewing", "kind=viewing&x=1", "x=viewing", "kind=Viewing"] {
        assert_eq!(beat(&app, n, &viewer, bad).await?.0, StatusCode::BAD_REQUEST, "{bad:?}");
    }
    assert_eq!(beat(&app, n + 1000, &viewer, "kind=viewing").await?.0, StatusCode::NOT_FOUND);
    let csrf_only =
        Agent { cookies: viewer.cookies.split(';').next().ok_or("cookie")?.to_owned(), token: viewer.token };
    assert_eq!(beat(&app, n, &csrf_only, "kind=viewing").await?.0, StatusCode::FORBIDDEN);
    let rows: Vec<String> = sqlx::query_scalar("SELECT kind::text FROM presence").fetch_all(&pool).await?;
    assert_eq!(rows, ["viewing"]);
    sqlx::query("DELETE FROM presence").execute(&pool).await?;
    let viewer = signed_in(&app, &pool, "v2@example.org", "Lecteur 2", "viewer").await?;
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE email = 'v2@example.org'").execute(&pool).await?;
    assert_eq!(beat(&app, n, &viewer, "kind=viewing").await?.0, StatusCode::UNAUTHORIZED);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM presence").fetch_one(&pool).await?;
    assert_eq!(rows, 0, "un compte désactivé n'écrit rien");
    Ok(())
}

/// Le battement n'est pas une activité de l'agent : il ne repousse pas la fin de session après 12 h d'inactivité
/// (SECURITY), alors qu'une page ouverte le fait.
#[tokio::test]
async fn ac_p1_t11_presence_beat_does_not_keep_session_alive() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, clock) = app(&pool)?;
    let me = signed_in(&app, &pool, "moi@example.org", "Moi", "agent").await?;
    let n = conversation(&pool).await?;
    let seen = || {
        sqlx::query_scalar::<_, i64>("SELECT (extract(epoch FROM last_seen_at) * 1000000)::bigint FROM sessions")
            .fetch_one(&pool)
    };
    let before = seen().await?;
    clock.advance(Duration::from_secs(3600))?;
    assert_eq!(beat(&app, n, &me, "kind=composing").await?.0, StatusCode::OK);
    assert_eq!(seen().await?, before, "le battement ne compte pas comme une activité");
    let res = app
        .clone()
        .oneshot(Request::get(format!("/c/WS-{n}")).header(header::COOKIE, &me.cookies).body(Body::empty())?)
        .await?;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(seen().await? > before, "ouvrir la page compte");
    Ok(())
}
