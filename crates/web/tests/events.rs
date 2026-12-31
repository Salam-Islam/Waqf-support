//! P1-T8c (F-INBOX-3, AC-INBOX-1) : flux `/events` du temps réel. Il dit seulement « telle demande a changé » ou « tout
//! relire » ; il exige une session, il est borné par agent, et il ne prolonge jamais une session inactive.

use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response, StatusCode, header};
use domain::{ConversationId, Timestamp, limits};
use futures_util::StreamExt;
use sqlx::PgPool;
use store::realtime::{Change, Changes};
use store::sessions;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;
const ID: &str = "0190a8f0-0000-7000-8000-0000000000c1";

fn app(pool: &PgPool, changes: &Changes) -> R<(Router, Arc<FakeClock>)> {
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
    Ok((web::router_with_changes(settings, pool.clone(), clock.clone(), changes.clone())?, clock))
}

/// Cookie de session d'un agent de rôle `role`.
async fn session(pool: &PgPool, email: &str, role: &str) -> R<String> {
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
    Ok(format!("__Host-sid={}", token.as_str()))
}

async fn open(app: &Router, cookie: Option<&str>) -> R<Response<Body>> {
    let mut req = Request::get("/events");
    if let Some(cookie) = cookie {
        req = req.header(header::COOKIE, cookie);
    }
    Ok(app.clone().oneshot(req.body(Body::empty())?).await?)
}

/// Lit le flux jusqu'à trouver `wanted` (2 s au plus) ; rend tout ce qui a été lu.
async fn read_until(res: Response<Body>, wanted: &str) -> R<String> {
    let mut stream = res.into_body().into_data_stream();
    let mut seen = String::new();
    while !seen.contains(wanted) {
        let chunk = tokio::time::timeout(Duration::from_secs(2), stream.next()).await?.ok_or("flux fermé")??;
        seen.push_str(std::str::from_utf8(&chunk)?);
    }
    Ok(seen)
}

#[tokio::test]
async fn ac_p1_t8c_events_need_a_session() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let changes = Changes::default();
    let (app, _) = app(&pool, &changes)?;
    assert_eq!(open(&app, None).await?.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(open(&app, Some("__Host-sid=inconnu")).await?.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(changes.publish(Change::Resync), 0, "aucun flux ouvert sans session");
    Ok(())
}

/// Tout rôle reçoit le flux (toute l'équipe voit toutes les demandes) : seul l'identifiant de la demande y passe.
#[tokio::test]
async fn ac_p1_t8c_events_announce_changed_conversations() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let changes = Changes::default();
    let (app, _) = app(&pool, &changes)?;
    let viewer = session(&pool, "v@example.org", "viewer").await?;
    let res = open(&app, Some(&viewer)).await?;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers().get(header::CONTENT_TYPE).map(|v| v.as_bytes()), Some(&b"text/event-stream"[..]));
    assert_eq!(res.headers().get(header::CACHE_CONTROL).map(|v| v.as_bytes()), Some(&b"no-store"[..]));
    assert_eq!(changes.publish(Change::Conversation(ConversationId::parse(ID)?)), 1);
    let mut stream = res.into_body().into_data_stream();
    let first = tokio::time::timeout(Duration::from_secs(2), stream.next()).await?.ok_or("flux fermé")??;
    assert_eq!(std::str::from_utf8(&first)?, format!("event: conv\ndata: {ID}\n\n"));
    // Le flux reste ouvert entre deux changements (jusqu'à son échéance, `EVENTS_STREAM_MAX_SECS`).
    let waiting = tokio::spawn(async move { tokio::time::timeout(Duration::from_secs(2), stream.next()).await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(changes.publish(Change::Resync), 1);
    let next = waiting.await??.ok_or("flux fermé")??;
    assert!(std::str::from_utf8(&next)?.starts_with("event: resync\ndata: tout\n"));
    Ok(())
}

/// P5-T12b : les pages de l'éditeur du bot apprennent qu'il a changé, sans savoir quoi ni par qui.
#[tokio::test]
async fn ac_p5_t12_stream_says_the_bot_changed() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let changes = Changes::default();
    let (app, _) = app(&pool, &changes)?;
    let admin = session(&pool, "a@example.org", "admin").await?;
    let mut stream = open(&app, Some(&admin)).await?.into_body().into_data_stream();
    assert_eq!(changes.publish(Change::Bot), 1);
    let told = tokio::time::timeout(Duration::from_secs(2), stream.next()).await?.ok_or("flux fermé")??;
    assert_eq!(std::str::from_utf8(&told)?, "event: bot\ndata: change\n\n");
    Ok(())
}

/// Un flux qui ne suit pas perd les plus anciens changements et reçoit « tout relire » : rien ne grossit sans borne.
#[tokio::test]
async fn ac_p1_t8c_late_stream_asks_to_reload_everything() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let changes = Changes::default();
    let (app, _) = app(&pool, &changes)?;
    let agent = session(&pool, "a@example.org", "agent").await?;
    let res = open(&app, Some(&agent)).await?;
    for _ in 0..=limits::CHANGES_BUFFER {
        changes.publish(Change::Conversation(ConversationId::parse(ID)?));
    }
    let seen = read_until(res, "\n\n").await?;
    assert!(seen.starts_with("event: resync\ndata: tout\n"), "{seen}");
    Ok(())
}

/// Demande si la session vaut encore, sans ouvrir de flux (`HEAD`, fait par la page quand le flux est perdu).
async fn probe(app: &Router, cookie: Option<&str>) -> R<Response<Body>> {
    let mut req = Request::head("/events");
    if let Some(cookie) = cookie {
        req = req.header(header::COOKIE, cookie);
    }
    Ok(app.clone().oneshot(req.body(Body::empty())?).await?)
}

/// Au plus `EVENTS_STREAMS_PER_AGENT_MAX` flux par agent (onglets) ; un flux fermé rend sa place. Un `HEAD` n'en garde
/// aucune.
#[tokio::test]
async fn ac_p1_t8c_events_limited_per_agent() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let changes = Changes::default();
    let (app, _) = app(&pool, &changes)?;
    let agent = session(&pool, "a@example.org", "agent").await?;
    let other = session(&pool, "b@example.org", "agent").await?;
    let mut probes = Vec::new();
    for _ in 0..=limits::EVENTS_STREAMS_PER_AGENT_MAX {
        probes.push(probe(&app, Some(&agent)).await?);
    }
    assert!(probes.iter().all(|res| res.status() == StatusCode::OK), "{probes:?}");
    assert_eq!(probe(&app, None).await?.status(), StatusCode::UNAUTHORIZED);
    let mut kept = Vec::new();
    for _ in 0..limits::EVENTS_STREAMS_PER_AGENT_MAX {
        let res = open(&app, Some(&agent)).await?;
        assert_eq!(res.status(), StatusCode::OK);
        kept.push(res);
    }
    assert_eq!(open(&app, Some(&agent)).await?.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(open(&app, Some(&other)).await?.status(), StatusCode::OK, "la borne est par agent");
    // Un flux fermé rend une place, une seule.
    drop(kept.pop());
    kept.push(open(&app, Some(&agent)).await?);
    assert_eq!(kept.last().map(Response::status), Some(StatusCode::OK));
    assert_eq!(open(&app, Some(&agent)).await?.status(), StatusCode::TOO_MANY_REQUESTS);
    Ok(())
}

/// Ni le flux ni une page relue par le temps réel (`X-Waqf-Background`) ne repoussent la fin de session pour
/// inactivité (SECURITY) ; une page ouverte par l'agent la repousse.
#[tokio::test]
async fn ac_p1_t8c_background_reads_do_not_keep_session_alive() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let changes = Changes::default();
    let (app, clock) = app(&pool, &changes)?;
    let agent = session(&pool, "a@example.org", "agent").await?;
    let seen = || {
        sqlx::query_scalar::<_, i64>("SELECT (extract(epoch FROM last_seen_at) * 1000000)::bigint FROM sessions")
            .fetch_one(&pool)
    };
    let before = seen().await?;
    clock.advance(Duration::from_secs(3600))?;
    assert_eq!(open(&app, Some(&agent)).await?.status(), StatusCode::OK);
    assert_eq!(probe(&app, Some(&agent)).await?.status(), StatusCode::OK);
    let req = Request::get("/inbox").header(header::COOKIE, &agent).header("X-Waqf-Background", "1");
    assert_eq!(app.clone().oneshot(req.body(Body::empty())?).await?.status(), StatusCode::OK);
    assert_eq!(seen().await?, before, "lecture de fond : pas une activité");
    // L'en-tête ne vaut que pour la file : ailleurs, la requête reste une activité.
    let req = Request::get("/search").header(header::COOKIE, &agent).header("X-Waqf-Background", "1");
    assert_eq!(app.clone().oneshot(req.body(Body::empty())?).await?.status(), StatusCode::OK);
    let touched = seen().await?;
    assert!(touched > before, "en-tête ignoré hors de la file");
    clock.advance(Duration::from_secs(3600))?;
    let req = Request::get("/inbox").header(header::COOKIE, &agent);
    assert_eq!(app.clone().oneshot(req.body(Body::empty())?).await?.status(), StatusCode::OK);
    assert!(seen().await? > touched, "ouvrir la page compte");
    Ok(())
}

/// À l'arrêt du serveur, chaque flux ouvert se ferme tout de suite (l'arrêt n'attend pas son échéance) et rend sa place.
#[tokio::test]
async fn ac_p1_t8c_events_close_when_server_stops() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let changes = Changes::default();
    let (app, _) = app(&pool, &changes)?;
    let agent = session(&pool, "a@example.org", "agent").await?;
    let res = open(&app, Some(&agent)).await?;
    assert_eq!(res.status(), StatusCode::OK);
    let mut stream = res.into_body().into_data_stream();
    changes.close();
    let end = tokio::time::timeout(Duration::from_secs(2), stream.next()).await?;
    assert!(end.is_none(), "flux fermé à l'arrêt : {end:?}");
    assert_eq!(changes.publish(Change::Resync), 0, "plus aucun abonné");
    Ok(())
}

/// Au plus `EVENTS_STREAMS_MAX` flux pour tout le serveur, quel que soit le nombre d'agents.
#[tokio::test]
async fn ac_p1_t8c_events_limited_for_the_whole_server() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let changes = Changes::default();
    let (app, _) = app(&pool, &changes)?;
    let mut kept = Vec::new();
    let agents = limits::EVENTS_STREAMS_MAX.div_ceil(limits::EVENTS_STREAMS_PER_AGENT_MAX);
    for n in 0..agents {
        let cookie = session(&pool, &format!("a{n}@example.org"), "agent").await?;
        for _ in 0..limits::EVENTS_STREAMS_PER_AGENT_MAX {
            if kept.len() < limits::EVENTS_STREAMS_MAX {
                let res = open(&app, Some(&cookie)).await?;
                assert_eq!(res.status(), StatusCode::OK);
                kept.push(res);
            }
        }
    }
    let late = session(&pool, "late@example.org", "agent").await?;
    assert_eq!(open(&app, Some(&late)).await?.status(), StatusCode::TOO_MANY_REQUESTS);
    drop(kept.pop());
    assert_eq!(open(&app, Some(&late)).await?.status(), StatusCode::OK);
    Ok(())
}

/// Audit du 22 déc. 2026 (S10) : la session du flux est relue avant d'annoncer un changement, dès que la dernière lecture
/// a `EVENTS_SESSION_RECHECK`. Révoquée : le flux se ferme sans rien annoncer. Toujours valable : il continue.
#[tokio::test]
async fn ac_p2_t21b_stream_stops_with_its_session() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let changes = Changes::default();
    let (app, clock) = app(&pool, &changes)?;
    let revoked = open(&app, Some(&session(&pool, "a@example.org", "agent").await?)).await?;
    let kept = open(&app, Some(&session(&pool, "b@example.org", "agent").await?)).await?;
    sqlx::query(
        "UPDATE sessions SET revoked_at = now() WHERE agent_id = (SELECT id FROM agents WHERE email = 'a@example.org')",
    )
    .execute(&pool)
    .await?;
    clock.set(Timestamp::from_unix_micros(NOW)?.checked_add(limits::EVENTS_SESSION_RECHECK)?);
    assert_eq!(changes.publish(Change::Resync), 2);
    let next = tokio::time::timeout(Duration::from_secs(2), revoked.into_body().into_data_stream().next()).await?;
    assert!(next.is_none(), "flux d'une session révoquée fermé, sans annonce");
    read_until(kept, "event: resync\ndata: tout").await?;
    Ok(())
}

/// Entre deux relectures, un changement est annoncé sans interroger la base (une requête par flux et par 30 s au plus).
#[tokio::test]
async fn ac_p2_t21b_stream_session_read_at_most_every_30_s() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let changes = Changes::default();
    let (app, clock) = app(&pool, &changes)?;
    let cookie = session(&pool, "a@example.org", "agent").await?;
    let res = open(&app, Some(&cookie)).await?;
    pool.close().await;
    let almost = limits::EVENTS_SESSION_RECHECK.checked_sub(Duration::from_secs(1)).ok_or("délai")?;
    clock.set(Timestamp::from_unix_micros(NOW)?.checked_add(almost)?);
    changes.publish(Change::Resync);
    read_until(res, "event: resync\ndata: tout").await?;
    Ok(())
}

/// Arrêt du serveur pendant la relecture d'une session (base occupée) : le flux se ferme tout de suite, sans attendre.
#[tokio::test]
async fn ac_p2_t21b_stream_stops_during_session_read() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let changes = Changes::default();
    let (app, clock) = app(&pool, &changes)?;
    let res = open(&app, Some(&session(&pool, "a@example.org", "agent").await?)).await?;
    let mut busy = Vec::new();
    for _ in 0..pool.options().get_max_connections() {
        busy.push(pool.acquire().await?);
    }
    clock.set(Timestamp::from_unix_micros(NOW)?.checked_add(limits::EVENTS_SESSION_RECHECK)?);
    changes.publish(Change::Resync);
    let mut stream = res.into_body().into_data_stream();
    let end = tokio::spawn(async move { stream.next().await.is_none() });
    tokio::time::sleep(limits::EVENTS_SESSION_SPREAD + Duration::from_millis(100)).await;
    assert!(!end.is_finished(), "relecture en attente d'une connexion");
    changes.close();
    assert!(tokio::time::timeout(Duration::from_secs(2), end).await??, "fermé sans annonce");
    drop(busy);
    Ok(())
}
