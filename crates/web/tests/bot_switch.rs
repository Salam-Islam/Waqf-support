//! P5-T5c2 : arrêter et relancer le bot depuis l'écran, sur une vraie base : qui voit et fait le geste, la clé d'accès
//! liée à la version montrée, le deuxième arrêt en 24 heures, le compte peut-être volé (G11) et chaque refus.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use data_encoding::{BASE64URL_NOPAD, HEXLOWER};
use domain::contact_form::DisposableDomains;
use domain::proof_of_work::Difficulty;
use domain::{AgentId, EmailAddress, Timestamp};
use sqlx::PgPool;
use store::bot_review::ContentDigest;
use store::sessions::{self, ReauthPurpose, ReauthTokenHash};
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{BotSource, ContactForm, CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;
const TOKEN: [u8; 32] = [9; 32];

fn app_with(pool: &PgPool, form: Option<ContactForm>, bot: BotSource, reports: Option<PgPool>) -> R<Router> {
    let origin = PublicOrigin::parse(ORIGIN)?;
    let settings = Settings {
        client_ip: ClientIpSource::parse("proxy", &origin)?,
        public_origin: origin,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: domain::response::AllowedLinks::default(),
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    };
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router_with_bot(settings, pool.clone(), clock, form, (bot, reports))?)
}

fn form() -> R<ContactForm> {
    let from = EmailAddress::parse("aide@example.org")?;
    Ok(ContactForm::new(ContactForm::origins(&[])?, DisposableDomains::default(), Difficulty::default(), from, None))
}

fn app(pool: &PgPool) -> R<Router> {
    app_with(pool, Some(form()?), BotSource::Live, None)
}

/// Avec le lecteur du journal, sans lequel le bot ne se montre à personne.
fn shown_app(pool: &PgPool) -> R<Router> {
    app_with(pool, Some(form()?), BotSource::Live, Some(pool.clone()))
}

struct Who {
    id: String,
    cookie: String,
    session: Vec<u8>,
}

/// Compte ancien (hors du délai après un changement de compte), session ouverte. `extra` : droit en plus.
async fn who(pool: &PgPool, name: &str, role: &str, extra: Option<&str>) -> R<Who> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role, security_changed_at)
         VALUES ($1 || '@example.org', 'Aïcha <' || $1 || '>', $2::agent_role, to_timestamp(0)) RETURNING id::text",
    )
    .bind(name)
    .bind(role)
    .fetch_one(pool)
    .await?;
    if let Some(extra) = extra {
        sqlx::query(
            "INSERT INTO agent_grants (agent_id, grant_name, granted_by, granted_at)
             SELECT $1::uuid, $2::agent_grant, id, to_timestamp(0) FROM agents WHERE role = 'admin' LIMIT 1",
        )
        .bind(&id)
        .bind(extra)
        .execute(pool)
        .await?;
    }
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &hash, AgentId::parse(&id)?, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok(Who { id, cookie: format!("__Host-sid={}", token.as_str()), session: hash.as_bytes().to_vec() })
}

/// Sa clé d'accès vient de signer pour `purpose`.
async fn sign(pool: &PgPool, who: &Who, purpose: ReauthPurpose) -> R {
    let token = ReauthTokenHash::of(&TOKEN, purpose);
    Ok(testkit::bot::signed(pool, &who.id, &who.session, token.as_bytes(), NOW).await?)
}

async fn get(app: &Router, uri: &str, who: &Who) -> R<(StatusCode, String)> {
    let req = Request::get(uri).header(header::COOKIE, &who.cookie).header(header::ACCEPT_LANGUAGE, "fr");
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 23).await?.to_vec())?))
}

/// Statut et raison du refus (`X-Waqf-Refused`).
async fn post(app: &Router, path: &str, who: &Who, body: &str, signed: bool) -> R<(StatusCode, Option<String>)> {
    let res =
        app.clone().oneshot(Request::get("/login").header(header::COOKIE, &who.cookie).body(Body::empty())?).await?;
    let cookie = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let csrf = after.split('"').next().ok_or("jeton mal formé")?;
    let mut req = Request::post(path)
        .header(header::COOKIE, format!("{cookie}; {}", who.cookie))
        .header("HX-CSRF", csrf)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json");
    if signed {
        req = req.header("X-Waqf-Reauth", BASE64URL_NOPAD.encode(&TOKEN));
    }
    let res = app.clone().oneshot(req.body(Body::from(body.to_owned()))?).await?;
    let why = res.headers().get("X-Waqf-Refused").map(|why| why.to_str().map(str::to_owned)).transpose()?;
    Ok((res.status(), why))
}

fn plan(question: &str) -> String {
    format!(
        r#"{{"format":3,"flows":[{{"id":1,"name":"Accueil","kind":"default","blocks":[
        {{"id":1,"type":"start","next":2}},
        {{"id":2,"type":"message","text":{{"fr":"{question}"}},"next":3}},
        {{"id":3,"type":"team"}}]}}],"responses":[]}}"#
    )
}

/// Une version aux empreintes exactes, désignée ; rend l'empreinte de son contenu.
async fn version(pool: &PgPool, number: i64, author: &str, texts: &str) -> R<ContentDigest> {
    let content: Vec<u8> = sqlx::query_scalar(
        "INSERT INTO bot_versions (number, origin, languages, plan, texts, content_digest, record_digest, author_id, created_at)
         SELECT $1, 'publish', '{fr}', '', t, c,
                sha256(convert_to('waqf-bot-version/1' || chr(10) || $1 || chr(10) || 'publish' || chr(10), 'UTF8') || c),
                $2::uuid, now()
         FROM (SELECT t, sha256(convert_to('waqf-bot-content/format-3' || chr(10) || 'fr,' || chr(10) || t, 'UTF8')) AS c
               FROM (SELECT $3::text AS t) AS texts) AS content
         RETURNING content_digest",
    )
    .bind(number)
    .bind(author)
    .bind(texts)
    .fetch_one(pool)
    .await?;
    sqlx::query("UPDATE bot_live SET version = $1").bind(number).execute(pool).await?;
    Ok(ContentDigest::parse_hex(&HEXLOWER.encode(&content))?)
}

/// Deux administrateurs, un agent ; la version 2 en marche.
async fn setup(pool: &PgPool) -> R<(Who, Who, ContentDigest)> {
    let admin = who(pool, "admin", "admin", None).await?;
    who(pool, "admin2", "admin", None).await?;
    let agent = who(pool, "agent", "agent", None).await?;
    let content = version(pool, 2, &agent.id, &plan("Bonjour.")).await?;
    sqlx::query("UPDATE bot_live SET state = 'running'").execute(pool).await?;
    Ok((admin, agent, content))
}

async fn state(pool: &PgPool) -> R<(String, Option<String>)> {
    Ok(sqlx::query_as("SELECT state, stop_reason FROM bot_live").fetch_one(pool).await?)
}

/// Relance demandée depuis une page lue maintenant.
async fn body(pool: &PgPool, content: ContentDigest) -> R<String> {
    let changed: i64 =
        sqlx::query_scalar("SELECT coalesce((extract(epoch FROM changed_at) * 1000000)::bigint, 0) FROM bot_live")
            .fetch_one(pool)
            .await?;
    Ok(format!(r#"{{"content":"{}","changed":"{changed}"}}"#, content.to_hex()))
}

const OK: (StatusCode, Option<String>) = (StatusCode::NO_CONTENT, None);

fn why(name: &str) -> (StatusCode, Option<String>) {
    (StatusCode::CONFLICT, Some(name.to_owned()))
}

/// Chaque rôle, avec ou sans D12 : ce qu'il voit et ce qu'il peut faire, bot en marche puis arrêté.
#[tokio::test]
async fn ac_p5_t5_role_gesture_matrix_exhaustive() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, _, content) = setup(&pool).await?;
    // Suit, arrête, relance (`kb_editor` n'existe plus en base, migration 0050).
    let roles = [
        ("p", "owner", None, true, true, true),
        ("a", "admin", None, true, true, true),
        ("d", "agent", Some("bot_resume"), true, true, true),
        ("g", "agent", None, true, true, false),
        ("v", "viewer", None, false, false, false),
    ];
    for (name, role, extra, follows, stops, resumes) in roles {
        sqlx::query("UPDATE bot_live SET state = 'running', stop_reason = NULL").execute(&pool).await?;
        let who = who(&pool, name, role, extra).await?;
        let (status, html) = get(&app, "/bot/history", &who).await?;
        assert_eq!(status == StatusCode::OK, follows, "{name}");
        assert_eq!(html.contains(r#"action="/bot/stop""#), stops, "{name}");
        let stopped = post(&app, "/bot/stop", &who, r#"{"reason":"other"}"#, false).await?.0;
        assert_eq!(stopped, if stops { StatusCode::NO_CONTENT } else { StatusCode::FORBIDDEN }, "{name}");
        sqlx::query("UPDATE bot_live SET state = 'stopped', stop_reason = 'other'").execute(&pool).await?;
        let page = get(&app, "/bot/resume", &who).await?.0;
        assert_eq!(page, if resumes { StatusCode::OK } else { StatusCode::NOT_FOUND }, "{name}");
        assert_eq!(get(&app, "/bot/history", &who).await?.1.contains(r#"href="/bot/resume""#), resumes, "{name}");
        sign(&pool, &who, ReauthPurpose::BotResume(content)).await?;
        let resumed = post(&app, "/bot/resume", &who, &body(&pool, content).await?, true).await?.0;
        assert_eq!(resumed, if resumes { StatusCode::NO_CONTENT } else { StatusCode::FORBIDDEN }, "{name}");
    }
    Ok(())
}

/// D9 : l'agent arrête tout de suite, avec un motif de la liste ; l'historique dit l'état, le motif et qui. Sans D12, il ne
/// relance pas ; l'observateur ne fait rien.
#[tokio::test]
async fn ac_p5_t5_stop_from_history() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = shown_app(&pool)?;
    let (admin, agent, content) = setup(&pool).await?;
    let viewer = who(&pool, "viewer", "viewer", None).await?;
    let (_, html) = get(&app, "/bot/history", &agent).await?;
    for said in
        ["Le bot est en marche.", "Version en place : 2", r#"action="/bot/stop""#, r#"value="wrong_answer" required"#]
    {
        assert!(html.contains(said), "{said} : {html}");
    }
    for absent in ["required checked", r#"id="reauth""#, "ne montre pas encore", "/bot/resume", "Le bot est arrêté."]
    {
        assert!(!html.contains(absent), "{absent}");
    }
    let wrong = r#"{"reason":"wrong_answer"}"#;
    assert_eq!(post(&app, "/bot/stop", &viewer, wrong, false).await?.0, StatusCode::FORBIDDEN);
    for bad in [r#"{"reason":"autre"}"#, r#"{}"#] {
        assert_eq!(post(&app, "/bot/stop", &agent, bad, false).await?.0, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    }
    let long = format!(r#"{{"reason":"other","content":"{}"}}"#, "a".repeat(1_024));
    assert_eq!(post(&app, "/bot/stop", &agent, &long, false).await?.0, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(state(&pool).await?, ("running".into(), None));
    assert_eq!(post(&app, "/bot/stop", &agent, wrong, false).await?, OK);
    assert_eq!(state(&pool).await?, ("stopped".into(), Some("wrong_answer".into())));
    let (_, html) = get(&app, "/bot/history", &agent).await?;
    for said in [
        "Le bot est arrêté.",
        "Une réponse est fausse",
        "Aïcha &#60;agent&#62;",
        r#"datetime="2026-11-"#,
        "Signaler un compte peut-être volé",
    ] {
        assert!(html.contains(said), "{said} : {html}");
    }
    assert!(!html.contains("/bot/resume") && !html.contains(r#"type="radio""#), "{html}");
    assert_eq!(get(&app, "/bot/resume", &agent).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(post(&app, "/bot/resume", &agent, &body(&pool, content).await?, true).await?.0, StatusCode::FORBIDDEN);
    assert!(get(&app, "/bot/history", &admin).await?.1.contains(r#"href="/bot/resume""#));
    Ok(())
}

/// Le site qui ne montre pas la version en ligne le dit ; arrêté par l'outil, sans nom ; sans version, aucun geste.
#[tokio::test]
async fn ac_p5_t5_state_says_what_visitors_see() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = who(&pool, "admin", "admin", None).await?;
    who(&pool, "admin2", "admin", None).await?;
    let (_, html) = get(&shown_app(&pool)?, "/bot/history", &admin).await?;
    for absent in ["Le bot est", "/bot/stop", "/bot/resume"] {
        assert!(!html.contains(absent), "{absent}");
    }
    assert_eq!(get(&shown_app(&pool)?, "/bot/resume", &admin).await?.0, StatusCode::SEE_OTHER);
    version(&pool, 2, &admin.id, &plan("Bonjour.")).await?;
    sqlx::query("UPDATE bot_live SET stop_reason = 'broken', stopped_at = to_timestamp(0)").execute(&pool).await?;
    // Sans le formulaire, la page publique du bot n'existe pas.
    let hidden = [(Some(form()?), BotSource::Off), (Some(form()?), BotSource::Example), (None, BotSource::Live)];
    for (form, source) in hidden {
        let app = app_with(&pool, form, source, Some(pool.clone()))?;
        let (_, html) = get(&app, "/bot/history", &admin).await?;
        assert!(html.contains("ne montre pas encore") && html.contains("Arrêté par l’outil"), "{html}");
        let (_, resume) = get(&app, "/bot/resume", &admin).await?;
        assert!(!html.contains("Les visiteurs") && !resume.contains("Les visiteurs"), "{html} {resume}");
    }
    assert!(
        get(&shown_app(&pool)?, "/bot/resume", &admin).await?.1.contains("Les visiteurs verront de nouveau le bot.")
    );
    // Arrêt d'avant la migration 0144 : ni date ni nom, rien d'inventé.
    sqlx::query("UPDATE bot_live SET stopped_at = NULL").execute(&pool).await?;
    assert!(!get(&shown_app(&pool)?, "/bot/history", &admin).await?.1.contains("Arrêté par"));
    assert!(!get(&shown_app(&pool)?, "/bot/history", &admin).await?.1.contains("ne montre pas encore"));
    Ok(())
}

/// P5-T17 : un assouplissement des protections qui attend se lit sur les pages du bot, pour qui peut l'annuler.
#[tokio::test]
async fn ac_p5_t17_waiting_loosening_is_said_on_the_bot_pages() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = who(&pool, "admin", "admin", None).await?;
    let agent = who(&pool, "agent", "agent", None).await?;
    version(&pool, 2, &admin.id, &plan("Bonjour.")).await?;
    let app = app(&pool)?;
    let said = async |who: &Who| {
        Ok::<_, Box<dyn Error>>(get(&app, "/bot/history", who).await?.1.contains("va devenir plus souple"))
    };
    assert!(!said(&admin).await?);
    let waits =
        "UPDATE service_settings SET bot_lockout_hours = 24, bot_second_person = 'risky', bot_next_lockout_hours = 1,
                   bot_next_second_person = 'risky', bot_next_at = to_timestamp($1::bigint / 1000000)";
    sqlx::query(waits).bind(NOW + 1_000_000).execute(&pool).await?;
    assert_eq!((said(&admin).await?, said(&agent).await?), (true, false));
    sqlx::query(waits).bind(NOW).execute(&pool).await?;
    assert!(!said(&admin).await?, "déjà en vigueur");
    Ok(())
}

/// X43 : le deuxième arrêt du même compte en 24 heures demande sa clé, signée pour la version montrée.
#[tokio::test]
async fn ac_p5_t5_second_stop_needs_reauth() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent, content) = setup(&pool).await?;
    sqlx::query(
        "UPDATE agents SET bot_stopped_at = to_timestamp($1::bigint / 1000000) - interval '1 hour' WHERE id = $2::uuid",
    )
    .bind(NOW)
    .bind(&agent.id)
    .execute(&pool)
    .await?;
    let (_, html) = get(&app, "/bot/history", &agent).await?;
    for said in [
        r#"data-purpose="bot_stop""#,
        "data-after-reauth hidden",
        &format!(r#"name="content" value="{}""#, content.to_hex()),
    ] {
        assert!(html.contains(said), "{said} : {html}");
    }
    let stop = format!(r#"{{"reason":"broken","content":"{}"}}"#, content.to_hex());
    // Page ouverte avant le premier arrêt : à recharger. Jeton faux, ou d'un autre geste : refusé.
    assert_eq!(post(&app, "/bot/stop", &agent, &stop, false).await?, (StatusCode::CONFLICT, None));
    assert_eq!(post(&app, "/bot/stop", &agent, &stop, true).await?.0, StatusCode::UNAUTHORIZED);
    sign(&pool, &agent, ReauthPurpose::BotResume(content)).await?;
    assert_eq!(post(&app, "/bot/stop", &agent, &stop, true).await?.0, StatusCode::UNAUTHORIZED);
    // La version a changé depuis : rien ne se fait, la page est à recharger.
    sign(&pool, &agent, ReauthPurpose::BotStop(content)).await?;
    let other = version(&pool, 3, &agent.id, &plan("Salam.")).await?;
    assert_eq!(post(&app, "/bot/stop", &agent, &stop, true).await?, (StatusCode::CONFLICT, None));
    assert_eq!(post(&app, "/bot/stop", &agent, r#"{"reason":"broken"}"#, true).await?, (StatusCode::CONFLICT, None));
    assert_eq!(state(&pool).await?.0, "running");
    sign(&pool, &agent, ReauthPurpose::BotStop(other)).await?;
    let stop = format!(r#"{{"reason":"broken","content":"{}"}}"#, other.to_hex());
    assert_eq!(post(&app, "/bot/stop", &agent, &stop, true).await?, OK);
    assert_eq!(state(&pool).await?, ("stopped".into(), Some("broken".into())));
    Ok(())
}

/// D12 : la page montre ce qui a changé depuis la version vue du public, puis la relance vaut pour cette version seule.
#[tokio::test]
async fn ac_p5_t5_resume_shows_changes_and_binds_content() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (admin, agent, content) = setup(&pool).await?;
    assert_eq!(get(&app, "/bot/resume", &admin).await?.0, StatusCode::SEE_OTHER);
    assert_eq!(post(&app, "/bot/stop", &agent, r#"{"reason":"other"}"#, false).await?, OK);
    let (_, html) = get(&app, "/bot/resume", &admin).await?;
    for said in
        ["Rien n’a changé depuis l’arrêt", r#"data-purpose="bot_resume""#, &format!(r#"value="{}""#, content.to_hex())]
    {
        assert!(html.contains(said), "{said} : {html}");
    }
    let next = version(&pool, 3, &agent.id, &plan("Salam à tous.")).await?;
    let (_, html) = get(&app, "/bot/resume", &admin).await?;
    for said in
        ["Ce qui change depuis la version 2", "Bonjour.", "Salam à tous.", "La version 3 sera remise en marche."]
    {
        assert!(html.contains(said), "{said} : {html}");
    }
    assert!(!html.contains("Rien n’a changé depuis l’arrêt"));
    assert_eq!(post(&app, "/bot/resume", &admin, &body(&pool, next).await?, false).await?.0, StatusCode::UNAUTHORIZED);
    assert_eq!(post(&app, "/bot/resume", &admin, &body(&pool, next).await?, true).await?.0, StatusCode::UNAUTHORIZED);
    sign(&pool, &admin, ReauthPurpose::BotResume(content)).await?;
    assert_eq!(
        post(&app, "/bot/resume", &admin, &body(&pool, content).await?, true).await?,
        (StatusCode::CONFLICT, None)
    );
    assert_eq!(post(&app, "/bot/resume", &admin, &body(&pool, next).await?, true).await?.0, StatusCode::UNAUTHORIZED);
    assert_eq!(state(&pool).await?.0, "stopped");
    sign(&pool, &admin, ReauthPurpose::BotResume(next)).await?;
    assert_eq!(post(&app, "/bot/resume", &admin, &body(&pool, next).await?, true).await?, OK);
    assert_eq!(state(&pool).await?, ("running".into(), None));
    Ok(())
}

/// Jamais vue du public, ou ancienne version caviardée : tout le contenu, jamais « rien n'a changé ». Version désignée
/// caviardée : elle ne se relance pas.
#[tokio::test]
async fn ac_p5_t5_resume_shows_everything_without_reference() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (admin, agent, _) = setup(&pool).await?;
    sqlx::query("UPDATE bot_live SET state = 'stopped', stop_reason = 'other'").execute(&pool).await?;
    let (_, html) = get(&app, "/bot/resume", &admin).await?;
    assert!(html.contains("voici tout le contenu") && html.contains("Bonjour."), "{html}");
    version(&pool, 3, &agent.id, &plan("Salam.")).await?;
    sqlx::query("UPDATE bot_live SET stopped_version = 2").execute(&pool).await?;
    sqlx::query("UPDATE bot_versions SET texts = '{}' WHERE number = 2").execute(&pool).await?;
    let (_, html) = get(&app, "/bot/resume", &admin).await?;
    assert!(html.contains("voici tout le contenu") && html.contains("Salam."), "{html}");
    sqlx::query("UPDATE bot_versions SET texts = '{}' WHERE number = 3").execute(&pool).await?;
    let (_, html) = get(&app, "/bot/resume", &admin).await?;
    assert!(
        html.contains(r#"role="alert""#) && !html.contains("bot-gesture") && !html.contains(r#"id="reauth""#),
        "{html}"
    );
    sqlx::query("ALTER TABLE bot_versions RENAME TO ailleurs").execute(&pool).await?;
    assert_eq!(get(&app, "/bot/resume", &admin).await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}

/// G11 : arrêté pour un compte peut-être volé, l'agent qui a reçu D12 ne relance pas ; un arrêt bénin s'aggrave.
#[tokio::test]
async fn ac_p5_t5_account_at_risk_waits_for_admin() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (admin, agent, content) = setup(&pool).await?;
    let delegate = who(&pool, "delegue", "agent", Some("bot_resume")).await?;
    assert_eq!(post(&app, "/bot/stop", &agent, r#"{"reason":"other"}"#, false).await?, OK);
    assert!(get(&app, "/bot/history", &delegate).await?.1.contains(r#"href="/bot/resume""#));
    assert_eq!(get(&app, "/bot/resume", &delegate).await?.0, StatusCode::OK);
    assert_eq!(post(&app, "/bot/stop", &agent, r#"{"reason":"account_at_risk"}"#, false).await?, OK);
    assert_eq!(state(&pool).await?.1.as_deref(), Some("account_at_risk"));
    let (_, html) = get(&app, "/bot/history", &delegate).await?;
    assert!(
        html.contains("seul un administrateur peut le relancer") && !html.contains(r#"href="/bot/resume""#),
        "{html}"
    );
    assert!(!html.contains("/bot/stop"), "rien de plus à signaler");
    assert_eq!(get(&app, "/bot/resume", &delegate).await?.0, StatusCode::SEE_OTHER);
    sign(&pool, &delegate, ReauthPurpose::BotResume(content)).await?;
    assert_eq!(post(&app, "/bot/resume", &delegate, &body(&pool, content).await?, true).await?, why("admin"));
    assert!(get(&app, "/bot/history", &admin).await?.1.contains(r#"href="/bot/resume""#));
    Ok(())
}

/// La page montre un arrêt bénin ; un collègue signale ensuite un compte volé : même signé par un administrateur, le bot
/// ne repart pas sans que la page soit relue.
#[tokio::test]
async fn ac_p5_t5_resume_only_for_the_stop_shown() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (admin, agent, content) = setup(&pool).await?;
    assert_eq!(post(&app, "/bot/stop", &agent, r#"{"reason":"other"}"#, false).await?, OK);
    let shown = body(&pool, content).await?;
    let changed = shown.split(r#""changed":""#).nth(1).and_then(|rest| rest.split('"').next()).ok_or("changed")?;
    let (_, html) = get(&app, "/bot/resume", &admin).await?;
    assert!(html.contains(&format!(r#"name="changed" value="{changed}""#)), "{html}");
    // Une heure plus tard, vue par le même serveur de test : seule la date du geste compte.
    sqlx::query("UPDATE bot_live SET changed_at = changed_at + interval '1 hour', stop_reason = 'account_at_risk'")
        .execute(&pool)
        .await?;
    sign(&pool, &admin, ReauthPurpose::BotResume(content)).await?;
    assert_eq!(post(&app, "/bot/resume", &admin, &shown, true).await?, (StatusCode::CONFLICT, None));
    assert_eq!(state(&pool).await?, ("stopped".into(), Some("account_at_risk".into())));
    let bad = format!(r#"{{"content":"{}","changed":"x"}}"#, content.to_hex());
    assert_eq!(post(&app, "/bot/resume", &admin, &bad, true).await?.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(post(&app, "/bot/resume", &admin, &body(&pool, content).await?, true).await?, OK);
    Ok(())
}

/// Chaque refus de la relance a sa raison, que la page explique ; le bot reste arrêté.
#[tokio::test]
async fn ac_p5_t5_resume_refusals_have_a_reason() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let plain = app(&pool)?;
    let (admin, agent, content) = setup(&pool).await?;
    assert_eq!(post(&plain, "/bot/stop", &agent, r#"{"reason":"other"}"#, false).await?, OK);
    // Délai de sécurité coché, compte changé il y a moins de 24 heures.
    testkit::bot::delay(&pool, 24, "risky").await?;
    let changed =
        "UPDATE agents SET security_changed_at = to_timestamp($1::bigint / 1000000) WHERE email = 'admin@example.org'";
    sqlx::query(changed).bind(NOW).execute(&pool).await?;
    sign(&pool, &admin, ReauthPurpose::BotResume(content)).await?;
    assert_eq!(post(&plain, "/bot/resume", &admin, &body(&pool, content).await?, true).await?, why("locked"));
    sqlx::query(changed).bind(0_i64).execute(&pool).await?;
    // Journal d'audit lu quand le serveur l'a : aucune mise en ligne notée pour cette version.
    sign(&pool, &admin, ReauthPurpose::BotResume(content)).await?;
    let audited = shown_app(&pool)?;
    assert_eq!(post(&audited, "/bot/resume", &admin, &body(&pool, content).await?, true).await?, why("unreadable"));
    // Un lien hors de la liste du jour.
    let link = r#"{"format":3,"flows":[{"id":1,"name":"Accueil","kind":"default","blocks":[{"id":1,"type":"start","next":2},
        {"id":2,"type":"answer","response":"0193b5f0-0000-7000-8000-000000000001"}]}],
        "responses":[{"id":"0193b5f0-0000-7000-8000-000000000001","title":"Réglages","official":false,
        "texts":{"fr":"Voir [la page](https://ailleurs.example.net/page)"}}]}"#;
    let linked = version(&pool, 3, &agent.id, link).await?;
    sign(&pool, &admin, ReauthPurpose::BotResume(linked)).await?;
    assert_eq!(post(&plain, "/bot/resume", &admin, &body(&pool, linked).await?, true).await?, why("link"));
    // Un seul administrateur actif.
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE email = 'admin2@example.org'").execute(&pool).await?;
    sign(&pool, &admin, ReauthPurpose::BotResume(linked)).await?;
    assert_eq!(post(&plain, "/bot/resume", &admin, &body(&pool, linked).await?, true).await?, why("admins"));
    // Dit avant la page et la clé d'accès (P1-T22r).
    let (_, html) = get(&plain, "/bot/history", &admin).await?;
    assert!(html.contains("au moins deux administrateurs actifs") && !html.contains(r#"href="/bot/resume""#), "{html}");
    assert_eq!(get(&plain, "/bot/resume", &admin).await?.0, StatusCode::SEE_OTHER);
    assert_eq!(state(&pool).await?.0, "stopped");
    Ok(())
}

/// La ré-authentification du bot exige l'empreinte de la version montrée.
#[tokio::test]
async fn ac_p5_t5_reauth_needs_shown_version() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent, content) = setup(&pool).await?;
    for purpose in ["bot_stop", "bot_resume", "bot_publish", "bot_approve", "bot_rollback"] {
        for content in ["", r#","content":"00""#, r#","content":null"#] {
            let body = format!(r#"{{"purpose":"{purpose}"{content}}}"#);
            assert_eq!(
                post(&app, "/reauth/options", &agent, &body, false).await?.0,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{body}"
            );
        }
        let body = format!(r#"{{"purpose":"{purpose}","content":"{}"}}"#, content.to_hex());
        assert_ne!(post(&app, "/reauth/options", &agent, &body, false).await?.0, StatusCode::UNPROCESSABLE_ENTITY);
    }
    // Garder un changement écarté : l'écart et la révision montrés.
    for (rest, good) in [
        ("", false),
        (r#","mark":"4""#, false),
        (r#","revision":"2""#, false),
        (r#","mark":"x","revision":"2""#, false),
        (r#","mark":"4","revision":"2""#, true),
    ] {
        let body = format!(r#"{{"purpose":"bot_confirm"{rest}}}"#);
        let status = post(&app, "/reauth/options", &agent, &body, false).await?.0;
        assert_eq!(status != StatusCode::UNPROCESSABLE_ENTITY, good, "{body}");
    }
    Ok(())
}

/// Délai de sécurité coché, compte changé il y a une heure : la page doit dire quand il pourra de nouveau signer.
async fn changed_an_hour_ago(pool: &PgPool) -> R<String> {
    testkit::bot::delay(pool, 24, "risky").await?;
    Ok(sqlx::query_scalar(
        "WITH changed AS (UPDATE agents SET security_changed_at = to_timestamp($1::bigint / 1000000) - interval '1 hour' RETURNING 1)
         SELECT to_char((to_timestamp($1::bigint / 1000000) + interval '23 hours' + interval '59.999999 seconds') AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI\"Z\"')
         FROM (SELECT count(*) FROM changed) AS done",
    )
    .bind(NOW)
    .fetch_one(pool)
    .await?)
}

/// Le délai et son heure de fin, sans passkey demandée ni geste offert.
fn says_locked(html: &str, until: &str) {
    assert!(html.contains("Votre compte a changé il y a peu"), "{html}");
    assert!(html.contains(&format!(r#"datetime="{until}""#)), "{until} : {html}");
    for gone in [r#"id="reauth""#, r#"id="bot-gesture""#, r#"id="bot-import""#, r#"id="bot-file""#] {
        assert!(!html.contains(gone), "{gone} : {html}");
    }
}

/// Relancer et arrêter une deuxième fois demandent la clé : le délai est dit avant. Le premier arrêt, sans clé, reste offert.
#[tokio::test]
async fn ac_p5_t6_locked_account_is_told_before_stop_and_resume() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (admin, agent, _) = setup(&pool).await?;
    let until = changed_an_hour_ago(&pool).await?;
    let (_, html) = get(&app, "/bot/history", &agent).await?;
    assert!(html.contains(r#"id="bot-gesture""#) && !html.contains("il y a peu (passkey, rôle ou droit). "), "{html}");
    assert_eq!(post(&app, "/bot/stop", &agent, r#"{"reason":"other"}"#, false).await?, OK);
    says_locked(&get(&app, "/bot/resume", &admin).await?.1, &until);
    sqlx::query("UPDATE bot_live SET state = 'running', stop_reason = NULL").execute(&pool).await?;
    says_locked(&get(&app, "/bot/history", &agent).await?.1, &until);
    Ok(())
}
