//! P5-T3g : exporter le bot et effacer les textes d'une ancienne version depuis l'écran, sur une vraie base : qui y a droit, la
//! clé d'accès liée à ce geste et à cette version, le fichier rendu, ce que la page annonce, et chaque refus.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::response::Response;
use data_encoding::BASE64URL_NOPAD;
use domain::{AgentId, Timestamp, limits};
use sqlx::PgPool;
use store::bot_exchange::ExportOf;
use store::sessions::{self, ReauthPurpose, ReauthTokenHash};
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;
const TOKEN: [u8; 32] = [9; 32];
const OK: StatusCode = StatusCode::OK;
const GONE: StatusCode = StatusCode::NOT_FOUND;
const REFUSED: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;
const CHANGED: StatusCode = StatusCode::CONFLICT;

fn app(pool: &PgPool) -> R<Router> {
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
    Ok(web::router(settings, pool.clone(), Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?)))?)
}

struct Who {
    id: String,
    cookie: String,
    session: Vec<u8>,
}

/// Compte ancien (hors du délai après un changement de compte), session ouverte.
async fn who(pool: &PgPool, role: &str) -> R<Who> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role, security_changed_at)
         VALUES ($1 || '@example.org', 'A', $1::agent_role, to_timestamp(0)) RETURNING id::text",
    )
    .bind(role)
    .fetch_one(pool)
    .await?;
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &hash, AgentId::parse(&id)?, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok(Who { id, cookie: format!("__Host-sid={}", token.as_str()), session: hash.as_bytes().to_vec() })
}

/// Sa clé d'accès vient de signer ce geste.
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

struct Said {
    status: StatusCode,
    why: Option<String>,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Said {
    fn refusal(&self) -> (StatusCode, Option<&str>) {
        (self.status, self.why.as_deref())
    }
}

async fn send(app: &Router, path: &str, who: &Who, body: &str, signed: bool) -> R<Response> {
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
        .header(header::ACCEPT_LANGUAGE, "fr")
        .header(header::CONTENT_TYPE, "application/json");
    if signed {
        req = req.header("X-Waqf-Reauth", BASE64URL_NOPAD.encode(&TOKEN));
    }
    Ok(app.clone().oneshot(req.body(Body::from(body.to_owned()))?).await?)
}

async fn post(app: &Router, path: &str, who: &Who, body: &str, signed: bool) -> R<Said> {
    let res = send(app, path, who, body, signed).await?;
    let why = res.headers().get("X-Waqf-Refused").map(|why| why.to_str().map(str::to_owned)).transpose()?;
    let (status, headers) = (res.status(), res.headers().clone());
    Ok(Said { status, why, headers, body: to_bytes(res.into_body(), 1 << 23).await?.to_vec() })
}

async fn export(app: &Router, who: &Who, version: &str, signed: bool) -> R<Said> {
    post(app, "/bot/export", who, &format!(r#"{{"version":"{version}"}}"#), signed).await
}

/// Comme la page l'envoie : l'identifiant du geste en plus, dont ce geste n'a pas besoin.
async fn redact(app: &Router, who: &Who, version: &str, signed: bool) -> R<Said> {
    post(app, "/bot/redact", who, &format!(r#"{{"op":"x","version":"{version}"}}"#), signed).await
}

async fn count(pool: &PgPool, sql: &'static str) -> R<i64> {
    Ok(sqlx::query_scalar(sql).fetch_one(pool).await?)
}

fn plan(text: &str) -> String {
    format!(
        r#"{{"format":3,"flows":[{{"id":1,"name":"Accueil","kind":"default","blocks":[
        {{"id":1,"type":"start","next":2}},{{"id":2,"type":"message","text":{{"fr":"{text}"}},"next":3}},{{"id":3,"type":"team"}}]}}],"responses":[]}}"#
    )
}

/// Une version aux empreintes exactes, désignée.
async fn version(pool: &PgPool, number: i64, texts: &str) -> R {
    sqlx::query(
        "INSERT INTO bot_versions (number, origin, languages, plan, texts, content_digest, record_digest, note, author_id, created_at)
         SELECT $1, o, '{fr}', '', $2, c,
                sha256(convert_to('waqf-bot-version/1' || chr(10) || $1 || chr(10) || o || chr(10), 'UTF8') || c || convert_to('Note ' || $1, 'UTF8')),
                'Note ' || $1, CASE WHEN $1 > 1 THEN (SELECT id FROM agents LIMIT 1) END, '2026-12-26 10:05:00Z'
         FROM (SELECT CASE WHEN $1 > 1 THEN 'publish' ELSE 'first' END AS o,
                      sha256(convert_to('waqf-bot-content/format-3' || chr(10) || 'fr,' || chr(10) || $2, 'UTF8')) AS c) AS made",
    )
    .bind(number)
    .bind(texts)
    .execute(pool)
    .await?;
    sqlx::query("UPDATE bot_live SET version = $1").bind(number).execute(pool).await?;
    Ok(())
}

/// Des changements en attente : un message, puis l'équipe.
async fn pending(pool: &PgPool, text: &str) -> R {
    draft(pool, &plan(text)).await
}

async fn draft(pool: &PgPool, plan: &str) -> R {
    sqlx::query(
        "INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at)
         SELECT 1, 3, 0, 4, 2, $1, id, now() FROM agents LIMIT 1",
    )
    .bind(plan)
    .execute(pool)
    .await?;
    Ok(())
}

fn file_name(said: &Said) -> R<&str> {
    Ok(said.headers.get(header::CONTENT_DISPOSITION).ok_or("sans nom")?.to_str()?)
}

/// Les changements en attente partent en un fichier que l'import relit, jamais gardé en cache, avec sa ligne d'audit.
#[tokio::test]
async fn ac_p5_t3_export_screen_gives_the_pending_file() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = who(&pool, "admin").await?;
    let (status, html) = get(&app, "/bot/export", &admin).await?;
    assert_eq!(status, OK);
    assert!(html.contains("Aucun changement en attente") && !html.contains(r#"id="bot-export""#), "{html}");
    sign(&pool, &admin, ReauthPurpose::BotExport(ExportOf::Pending)).await?;
    assert_eq!(export(&app, &admin, "pending", true).await?.refusal(), (CHANGED, None));

    pending(&pool, "Phrase inventée.").await?;
    let (_, html) = get(&app, "/bot/export", &admin).await?;
    assert!(html.contains(r#"id="bot-export""#) && html.contains(r#"name="version" value="pending""#), "{html}");
    assert!(html.contains(r#"data-purpose="bot_export""#), "{html}");
    assert!(get(&app, "/bot", &admin).await?.1.contains(r#"href="/bot/export""#));
    let said = export(&app, &admin, "pending", true).await?;
    assert_eq!(said.refusal(), (OK, None));
    assert_eq!(file_name(&said)?, r#"attachment; filename="bot-en-attente.json""#);
    assert_eq!(said.headers.get(header::CACHE_CONTROL).ok_or("cache")?, "no-store");
    assert_eq!(said.headers.get(header::CONTENT_TYPE).ok_or("type")?, "application/json");
    assert!(String::from_utf8(said.body)?.contains("Phrase inventée."));
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.exported'").await?, 1);
    // La clé ne sert qu'une fois.
    assert_eq!(export(&app, &admin, "pending", true).await?.status, StatusCode::UNAUTHORIZED);
    Ok(())
}

/// Une version part à l'octet près, sous son numéro, avec la clé signée pour elle seule.
#[tokio::test]
async fn ac_p5_t3_export_screen_gives_one_version() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = who(&pool, "admin").await?;
    version(&pool, 1, &plan("Une.")).await?;
    version(&pool, 2, &plan("Deux.")).await?;
    // La version en place s'exporte aussi.
    for number in [1, 2] {
        let page = get(&app, &format!("/bot/history/{number}"), &admin).await?.1;
        assert!(page.contains(&format!(r#"href="/bot/history/{number}/export""#)), "{page}");
        let (status, html) = get(&app, &format!("/bot/history/{number}/export"), &admin).await?;
        assert_eq!(status, OK);
        assert!(html.contains(&format!(r#"name="version" value="{number}""#)), "{html}");
    }
    for wrong in [ExportOf::Pending, ExportOf::Version(2)] {
        sign(&pool, &admin, ReauthPurpose::BotExport(wrong)).await?;
        assert_eq!(export(&app, &admin, "1", true).await?.status, StatusCode::UNAUTHORIZED);
    }
    sign(&pool, &admin, ReauthPurpose::BotExport(ExportOf::Version(1))).await?;
    let said = export(&app, &admin, "1", true).await?;
    assert_eq!(said.status, OK);
    assert_eq!(file_name(&said)?, r#"attachment; filename="bot-version-1.json""#);
    assert_eq!(String::from_utf8(said.body)?, plan("Une."));
    Ok(())
}

/// Administrateur seul (D22) : ni page, ni lien, ni geste pour les autres ; adresses et corps mal formés refusés.
#[tokio::test]
async fn ac_p5_t3_export_and_redact_screens_need_admin() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (admin, agent) = (who(&pool, "admin").await?, who(&pool, "agent").await?);
    version(&pool, 1, &plan("Une.")).await?;
    version(&pool, 2, &plan("Deux.")).await?;
    pending(&pool, "Trois.").await?;
    for uri in ["/bot/export", "/bot/history/1/export", "/bot/history/1/redact"] {
        assert_eq!(get(&app, uri, &agent).await?.0, GONE, "{uri}");
        assert_eq!(get(&app, uri, &admin).await?.0, OK, "{uri}");
    }
    assert!(!get(&app, "/bot", &agent).await?.1.contains("/bot/export"));
    let page = get(&app, "/bot/history/1", &agent).await?.1;
    assert!(!page.contains("/bot/history/1/export") && !page.contains("/bot/history/1/redact"), "{page}");
    sign(&pool, &agent, ReauthPurpose::BotExport(ExportOf::Version(1))).await?;
    assert_eq!(export(&app, &agent, "1", true).await?.status, StatusCode::FORBIDDEN);
    sign(&pool, &agent, ReauthPurpose::BotRedact(1)).await?;
    assert_eq!(redact(&app, &agent, "1", true).await?.status, StatusCode::FORBIDDEN);
    for uri in ["/bot/history/x/export", "/bot/history/9/export", "/bot/history/x/redact", "/bot/history/9/redact"] {
        assert_eq!(get(&app, uri, &admin).await?.0, GONE, "{uri}");
    }
    for bad in ["", "x", "-1"] {
        assert_eq!(export(&app, &admin, bad, true).await?.status, REFUSED, "{bad}");
        assert_eq!(redact(&app, &admin, bad, true).await?.status, REFUSED, "{bad}");
    }
    assert_eq!(redact(&app, &admin, "pending", true).await?.status, REFUSED);
    assert_eq!(export(&app, &admin, "1", false).await?.status, StatusCode::UNAUTHORIZED);
    assert_eq!(redact(&app, &admin, "1", false).await?.status, StatusCode::UNAUTHORIZED);
    let kept = "SELECT count(*) FROM bot_versions WHERE redacted_at IS NULL";
    assert_eq!(count(&pool, kept).await?, 2);
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action LIKE 'bot.%'").await?, 0);
    Ok(())
}

/// La signature vise une version précise : la demander sans elle, ou mal écrite, est refusé avant la clé.
#[tokio::test]
async fn ac_p5_t3_export_and_redact_key_names_the_version() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = who(&pool, "admin").await?;
    for (purpose, version, known) in [
        ("bot_export", r#","version":"pending""#, true),
        ("bot_export", r#","version":"7""#, true),
        ("bot_export", r#","version":"x""#, false),
        ("bot_export", "", false),
        ("bot_redact", r#","version":"7""#, true),
        ("bot_redact", r#","version":"pending""#, false),
        ("bot_redact", "", false),
    ] {
        let body = format!(r#"{{"purpose":"{purpose}"{version}}}"#);
        let status = post(&app, "/reauth/options", &admin, &body, false).await?.status;
        // Un compte de test n'a pas de clé : une demande bien formée va jusque-là.
        assert_eq!(status != REFUSED, known, "{body} {status}");
    }
    Ok(())
}

/// Les textes et la note partent, la page l'annonce et dit où le même texte peut rester ; rejoué, le geste ne fait rien.
#[tokio::test]
async fn ac_p5_t3_redact_screen_erases_an_old_version() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = who(&pool, "admin").await?;
    version(&pool, 1, &plan("Une.")).await?;
    version(&pool, 2, &plan("Deux.")).await?;
    let page = get(&app, "/bot/history/1", &admin).await?.1;
    assert!(page.contains(r#"href="/bot/history/1/redact""#), "{page}");
    let (_, html) = get(&app, "/bot/history/1/redact", &admin).await?;
    for said in [
        r#"action="/bot/redact""#,
        r#"data-next="/bot/history/1""#,
        r#"data-purpose="bot_redact""#,
        r#"name="version" value="1""#,
        "sans retour possible",
        "sauvegardes",
        "avant ou après celle-ci",
        "Les images de cette version restent",
        "bibliothèque",
        "Note 1",
    ] {
        assert!(html.contains(said), "{said} : {html}");
    }
    sign(&pool, &admin, ReauthPurpose::BotRedact(2)).await?;
    assert_eq!(redact(&app, &admin, "1", true).await?.status, StatusCode::UNAUTHORIZED);
    sign(&pool, &admin, ReauthPurpose::BotRedact(1)).await?;
    for _ in 0..2 {
        let said = redact(&app, &admin, "1", true).await?;
        assert_eq!(said.refusal(), (StatusCode::NO_CONTENT, None));
        assert_eq!(said.headers.get(header::CACHE_CONTROL).ok_or("cache")?, "no-store");
    }
    let left =
        "SELECT count(*) FROM bot_versions WHERE number = 1 AND texts = '' AND note = '' AND redacted_at IS NOT NULL";
    assert_eq!(count(&pool, left).await?, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.version.redacted'").await?, 1);

    // Plus rien à exporter ni à effacer.
    let page = get(&app, "/bot/history/1", &admin).await?.1;
    assert!(page.contains("Les textes de cette version ont été effacés.") && !page.contains("Note 1"), "{page}");
    assert!(!page.contains("/bot/history/1/export") && !page.contains("/bot/history/1/redact"), "{page}");
    for uri in ["/bot/history/1/export", "/bot/history/1/redact"] {
        assert_eq!(get(&app, uri, &admin).await?.0, GONE, "{uri}");
    }
    sign(&pool, &admin, ReauthPurpose::BotExport(ExportOf::Version(1))).await?;
    assert_eq!(export(&app, &admin, "1", true).await?.refusal(), (CHANGED, None));
    Ok(())
}

/// La version en place ne s'efface pas, même bot arrêté : la page le dit et n'offre rien ; mise en place entre-temps, le geste
/// est refusé avec ce motif.
#[tokio::test]
async fn ac_p5_t3_redact_screen_keeps_the_version_in_place() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = who(&pool, "admin").await?;
    version(&pool, 1, &plan("Une.")).await?;
    let page = get(&app, "/bot/history/1", &admin).await?.1;
    assert!(!page.contains("/bot/history/1/redact"), "{page}");
    let (status, html) = get(&app, "/bot/history/1/redact", &admin).await?;
    assert_eq!(status, OK);
    assert!(html.contains("mettez d’abord une autre version en ligne"), "{html}");
    assert!(!html.contains(r#"id="reauth""#) && !html.contains(r#"id="bot-gesture""#), "{html}");
    sign(&pool, &admin, ReauthPurpose::BotRedact(1)).await?;
    assert_eq!(redact(&app, &admin, "1", true).await?.refusal(), (CHANGED, Some("live")));
    assert_eq!(redact(&app, &admin, "9", true).await?.status, GONE);
    Ok(())
}

/// Une version réécrite en base ne s'exporte pas, mais ses textes s'effacent.
#[tokio::test]
async fn ac_p5_t3_altered_version_is_erased_never_exported() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = who(&pool, "admin").await?;
    version(&pool, 1, &plan("Une.")).await?;
    version(&pool, 2, &plan("Deux.")).await?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica").execute(&mut *tx).await?;
    sqlx::query("UPDATE bot_versions SET texts = texts || ' ' WHERE number = 1").execute(&mut *tx).await?;
    tx.commit().await?;
    let page = get(&app, "/bot/history/1", &admin).await?.1;
    assert!(!page.contains("/bot/history/1/export") && page.contains("/bot/history/1/redact"), "{page}");
    assert_eq!(get(&app, "/bot/history/1/export", &admin).await?.0, GONE);
    sign(&pool, &admin, ReauthPurpose::BotExport(ExportOf::Version(1))).await?;
    assert_eq!(export(&app, &admin, "1", true).await?.refusal(), (REFUSED, Some("unreadable")));
    sign(&pool, &admin, ReauthPurpose::BotRedact(1)).await?;
    assert_eq!(redact(&app, &admin, "1", true).await?.status, StatusCode::NO_CONTENT);
    Ok(())
}

/// Compte bloqué après un changement : dit à l'ouverture, sans clé demandée ; refusé aussi au geste.
#[tokio::test]
async fn ac_p5_t3_export_and_redact_screens_say_locked() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = who(&pool, "admin").await?;
    version(&pool, 1, &plan("Une.")).await?;
    version(&pool, 2, &plan("Deux.")).await?;
    pending(&pool, "Trois.").await?;
    testkit::bot::delay(&pool, 24, "risky").await?;
    sqlx::query("UPDATE agents SET security_changed_at = to_timestamp(1795999000)").execute(&pool).await?;
    for uri in ["/bot/export", "/bot/history/1/export", "/bot/history/1/redact"] {
        let (status, html) = get(&app, uri, &admin).await?;
        assert!(status == OK && html.contains("Votre compte a changé il y a peu"), "{uri} : {html}");
        for gone in [r#"id="reauth""#, r#"id="bot-gesture""#, r#"id="bot-export""#] {
            assert!(!html.contains(gone), "{uri} {gone} : {html}");
        }
    }
    sign(&pool, &admin, ReauthPurpose::BotExport(ExportOf::Version(1))).await?;
    assert_eq!(export(&app, &admin, "1", true).await?.refusal(), (REFUSED, Some("locked")));
    sign(&pool, &admin, ReauthPurpose::BotRedact(1)).await?;
    assert_eq!(redact(&app, &admin, "1", true).await?.refusal(), (REFUSED, Some("locked")));
    Ok(())
}

/// Des changements en attente qui citent une réponse absente de la bibliothèque : dit, au lieu d'une panne.
#[tokio::test]
async fn ac_p5_t3_export_says_a_cited_answer_is_missing() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = who(&pool, "admin").await?;
    let answer = r#"{"id":3,"type":"answer","response":"0193b5f0-0000-7000-8000-0000000000a1"}"#;
    draft(&pool, &plan("Une.").replace(r#"{"id":3,"type":"team"}"#, answer)).await?;
    sign(&pool, &admin, ReauthPurpose::BotExport(ExportOf::Pending)).await?;
    assert_eq!(export(&app, &admin, "pending", true).await?.refusal(), (REFUSED, Some("missing")));
    Ok(())
}

/// Corps borné : ces gestes ne portent qu'un numéro.
#[tokio::test]
async fn ac_p5_t3_export_and_redact_bodies_are_bounded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = who(&pool, "admin").await?;
    for path in ["/bot/export", "/bot/redact"] {
        let body = format!(r#"{{"version":"{}"}}"#, "1".repeat(limits::BOT_GESTURE_MAX_BYTES));
        assert_eq!(post(&app, path, &admin, &body, true).await?.status, StatusCode::PAYLOAD_TOO_LARGE, "{path}");
    }
    Ok(())
}

/// Un export tient sa place jusqu'au bout du téléchargement, sans prendre celles des fichiers joints ; puis il la rend.
#[tokio::test]
async fn ac_p5_t3_exports_at_once_are_bounded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = who(&pool, "admin").await?;
    version(&pool, 1, &plan("Une.")).await?;
    let one = r#"{"version":"1"}"#;
    let mut held = Vec::new();
    for _ in 0..limits::BOT_EXPORTS_AT_ONCE {
        sign(&pool, &admin, ReauthPurpose::BotExport(ExportOf::Version(1))).await?;
        let res = send(&app, "/bot/export", &admin, one, true).await?;
        assert_eq!(res.status(), OK);
        held.push(res);
    }
    sign(&pool, &admin, ReauthPurpose::BotExport(ExportOf::Version(1))).await?;
    assert_eq!(export(&app, &admin, "1", true).await?.refusal(), (StatusCode::LOCKED, Some("busy")));
    drop(held);
    assert_eq!(export(&app, &admin, "1", true).await?.status, OK);
    Ok(())
}

/// Une base qui ne répond pas comme prévu se dit en panne, jamais par une page vide.
#[tokio::test]
async fn ac_p5_t3_export_and_redact_screens_say_a_failure() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = who(&pool, "admin").await?;
    sqlx::query("ALTER TABLE bot_draft RENAME TO bot_draft_absente").execute(&pool).await?;
    sqlx::query("ALTER TABLE bot_versions RENAME TO bot_versions_absente").execute(&pool).await?;
    for uri in ["/bot/export", "/bot/history/1/export", "/bot/history/1/redact"] {
        assert_eq!(get(&app, uri, &admin).await?.0, StatusCode::INTERNAL_SERVER_ERROR, "{uri}");
    }
    Ok(())
}
