//! P5-T12b : modifier le bot à plusieurs. La page de qui modifie envoie seule un battement (`POST /bot/presence`) et apprend qui d'autre est
//! là, sur quel bloc, et si le bot a changé depuis qu'elle l'a lu. Horloge simulée, données inventées.

use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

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

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;
const HERE: &str = "flow=1&block=2&kind=viewing&moved=1";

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

struct Person {
    cookies: String,
    token: String,
}

async fn signed_in(app: &Router, pool: &PgPool, name: &str, role: &str) -> R<Person> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES (md5($1) || '@example.org', $1, $2::agent_role) RETURNING id::text",
    )
    .bind(name)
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
    let token = between(&html, r#"<meta name="csrf-token" content=""#)?;
    Ok(Person { cookies: format!("{csrf}; {session}"), token })
}

fn between(html: &str, before: &str) -> R<String> {
    let after = html.split(before).nth(1).ok_or_else(|| format!("{before} absent : {html}"))?;
    Ok(after.split('"').next().unwrap_or_default().to_owned())
}

async fn send(app: &Router, who: &Person, uri: &str, form: &str) -> R<(StatusCode, String)> {
    let req = Request::post(uri)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
        .header(header::ACCEPT_LANGUAGE, "fr")
        .header(header::COOKIE, &who.cookies)
        .header("HX-CSRF", &who.token);
    let res = app.clone().oneshot(req.body(Body::from(form.to_owned()))?).await?;
    let status = res.status();
    if uri == "/bot/presence" {
        assert_eq!(res.headers().get(header::CACHE_CONTROL).ok_or("cache")?, "no-store", "{form:?}");
    }
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

async fn beat(app: &Router, who: &Person, form: &str) -> R<(StatusCode, String)> {
    send(app, who, "/bot/presence", form).await
}

async fn page(app: &Router, who: &Person, alone: bool) -> R<(StatusCode, String)> {
    let mut req = Request::get("/bot").header(header::COOKIE, &who.cookies).header(header::ACCEPT_LANGUAGE, "fr");
    if alone {
        req = req.header("X-Waqf-Background", "1");
    }
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

async fn draft(pool: &PgPool) -> R {
    sqlx::query(
        r#"INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at)
        SELECT 1, 3, 0, 4, 2, '{"format":3,"flows":[{"id":1,"name":"Accueil","kind":"default","blocks":[{"id":1,"type":"start","next":2},{"id":2,"type":"message","text":{"fr":"Bonjour."},"next":3},{"id":3,"type":"team"}]}],"responses":[]}',
        id, now() FROM agents LIMIT 1"#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Chacun voit les autres, leur bloc, et s'ils le modifient ; un nom est échappé et sans caractère de direction.
#[tokio::test]
async fn ac_p5_t12_colleague_named_on_the_block() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, clock) = app(&pool)?;
    let me = signed_in(&app, &pool, "Moi", "admin").await?;
    let amina = signed_in(&app, &pool, "Amina\u{202e} <b>", "admin").await?;
    let (status, html) = beat(&app, &me, HERE).await?;
    assert_eq!((status, html.contains("presence")), (StatusCode::OK, false), "on ne se voit pas : {html}");
    let (_, html) = beat(&app, &amina, "flow=3&block=7&kind=composing&moved=1").await?;
    assert!(html.contains(r#"class="presence" data-flow="1" data-bloc="2"><bdi>Moi</bdi> regarde<"#), "{html}");
    let (_, html) = beat(&app, &me, HERE).await?;
    let edits =
        r#"class="presence presence-composing" data-flow="3" data-bloc="7"><bdi>Amina &#60;b&#62;</bdi> modifie<"#;
    assert!(html.contains(edits), "{html}");
    beat(&app, &amina, "flow=3&block=&kind=viewing&moved=1").await?;
    // Le battement d'une page qui n'a pas bougé.
    assert_eq!(beat(&app, &amina, "flow=3&block=&kind=viewing&moved=0").await?.0, StatusCode::OK);
    let (_, html) = beat(&app, &me, HERE).await?;
    assert!(html.contains(r#"class="presence" data-flow="3"><bdi>"#), "aucun bloc ouvert : {html}");
    clock.advance(Duration::from_secs(30))?;
    let (_, html) = beat(&app, &me, HERE).await?;
    assert!(!html.contains("Amina"), "{html}");
    Ok(())
}

/// Un battement mal formé, ou de qui ne modifie pas le bot, ne garde rien.
#[tokio::test]
async fn ac_p5_t12_presence_refused() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, _) = app(&pool)?;
    let me = signed_in(&app, &pool, "Moi", "admin").await?;
    for form in [
        "",
        "flow=1&block=2",
        "block=2&flow=1&kind=viewing&moved=1",
        "flow=1&flow=2&kind=viewing&moved=1",
        "flow=1&block=2&mode=viewing&moved=1",
        "flow=1&block=2&kind=viewing&moved=1&plus=1",
        "flow=1&block=2&kind=viewing",
        "flow=1&block=2&kind=viewing&moved=2",
        "flow=1&block=2&kind=viewing&mouved=1",
        "flow=0&block=2&kind=viewing&moved=1",
        "flow=x&block=2&kind=viewing&moved=1",
        "flow=1&block=0&kind=viewing&moved=1",
        "flow=1&block=x&kind=viewing&moved=1",
        "flow=1&block=2&kind=typing&moved=1",
    ] {
        assert_eq!(beat(&app, &me, form).await?.0, StatusCode::BAD_REQUEST, "{form}");
    }
    for role in ["agent", "viewer"] {
        let other = signed_in(&app, &pool, role, role).await?;
        assert_eq!(beat(&app, &other, HERE).await?.0, StatusCode::FORBIDDEN, "{role}");
    }
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM bot_presence").fetch_one(&pool).await?;
    assert_eq!(kept, 0);
    sqlx::query("DROP TABLE bot_presence").execute(&pool).await?;
    assert_eq!(beat(&app, &me, HERE).await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}

/// La page et le battement portent la même empreinte tant que rien ne change ; un geste d'une autre personne change celle du battement.
#[tokio::test]
async fn ac_p5_t12_page_knows_when_it_is_late() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, _) = app(&pool)?;
    let (me, amina) = (signed_in(&app, &pool, "Moi", "admin").await?, signed_in(&app, &pool, "Amina", "admin").await?);
    draft(&pool).await?;
    let (_, html) = page(&app, &me, false).await?;
    let shown = between(&html, r#"data-empreinte=""#)?;
    assert_eq!(shown.len(), 64);
    let told = async |who| between(&beat(&app, who, HERE).await?.1, r#"data-etat=""#);
    assert_eq!(told(&me).await?, shown);
    let form = "op=0190a8f0-0000-7000-8000-0000000000f1&gesture=set&flow=1&layer=texts&block=2&field=text-fr&was=Bonjour.&value=Salut.";
    let (status, html) = send(&app, &amina, "/bot", form).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    let hers = between(&html, r#"data-empreinte=""#)?;
    assert_ne!(hers, shown);
    assert_eq!((told(&me).await?, told(&amina).await?), (hers.clone(), hers));
    // Lecture seule : ni zone des collègues, ni script qui envoie des battements.
    let agent = signed_in(&app, &pool, "Lit", "agent").await?;
    let (_, html) = page(&app, &agent, false).await?;
    assert!(html.contains("bloc-2") && !html.contains("collegues"), "{html}");
    Ok(())
}

/// Le battement et la page relue seule n'entretiennent pas la session : la fin pour inactivité arrive à son heure.
#[tokio::test]
async fn ac_p5_t12_open_page_does_not_keep_the_session() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, clock) = app(&pool)?;
    let me = signed_in(&app, &pool, "Moi", "admin").await?;
    draft(&pool).await?;
    let used = "SELECT last_seen_at::text FROM sessions";
    let before: String = sqlx::query_scalar(used).fetch_one(&pool).await?;
    clock.advance(Duration::from_secs(3_600))?;
    assert_eq!(beat(&app, &me, HERE).await?.0, StatusCode::OK);
    assert_eq!(page(&app, &me, true).await?.0, StatusCode::OK);
    // Le cadre de l'aperçu, que cette page recharge, ne porte aucun en-tête : son adresse le dit.
    let preview = |alone: &str| {
        let req = Request::get(format!("/bot/preview?flow=1&lang=fr{alone}")).header(header::COOKIE, &me.cookies);
        app.clone().oneshot(req.body(Body::empty()).unwrap_or_default())
    };
    assert_eq!(preview("&alone=1").await?.status(), StatusCode::OK);
    assert_eq!(sqlx::query_scalar::<_, String>(used).fetch_one(&pool).await?, before);
    assert_eq!(preview("").await?.status(), StatusCode::OK);
    let opened = sqlx::query_scalar::<_, String>(used).fetch_one(&pool).await?;
    assert_ne!(opened, before);
    clock.advance(Duration::from_secs(3_600))?;
    assert_eq!(page(&app, &me, false).await?.0, StatusCode::OK);
    assert_ne!(sqlx::query_scalar::<_, String>(used).fetch_one(&pool).await?, opened);
    Ok(())
}
