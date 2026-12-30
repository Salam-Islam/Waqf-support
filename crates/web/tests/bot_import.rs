//! P5-T3f : importer un bot depuis l'écran, sur une vraie base : qui y a droit, la clé d'accès liée au fichier, ce que
//! l'équipe voit ensuite, ce que le public ne voit pas, et chaque refus.

use std::error::Error;
use std::fmt::{Debug, Write as _};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use data_encoding::{BASE64URL_NOPAD, HEXLOWER};
use domain::contact_form::DisposableDomains;
use domain::proof_of_work::Difficulty;
use domain::response::AllowedLinks;
use domain::{AgentId, EmailAddress, Timestamp, limits};
use sqlx::PgPool;
use store::bot_exchange::FileDigest;
use store::sessions::{self, ReauthPurpose, ReauthTokenHash};
use testkit::FakeClock;
use tower::ServiceExt;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{BotSource, ContactForm, CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;
const TOKEN: [u8; 32] = [9; 32];
const ANSWER: &str = "0193b5f0-0000-7000-8000-0000000000a1";
const URL: &str = "/bot/import?op=0193b5f0-0000-7000-8000-000000000001&expected=";

fn app(pool: &PgPool) -> R<Router> {
    let origin = PublicOrigin::parse(ORIGIN)?;
    let settings = Settings {
        client_ip: ClientIpSource::parse("proxy", &origin)?,
        public_origin: origin,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: AllowedLinks::parse(&["example.org/aide"])?,
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    };
    let from = EmailAddress::parse("aide@example.org")?;
    let form =
        ContactForm::new(ContactForm::origins(&[])?, DisposableDomains::default(), Difficulty::default(), from, None);
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router_with_bot(settings, pool.clone(), clock, Some(form), (BotSource::Example, None))?)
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

/// Sa clé d'accès vient de signer ce fichier.
async fn sign(pool: &PgPool, who: &Who, file: &str) -> R {
    let token = ReauthTokenHash::of(&TOKEN, ReauthPurpose::BotImport(FileDigest::of(file.as_bytes())));
    Ok(testkit::bot::signed(pool, &who.id, &who.session, token.as_bytes(), NOW).await?)
}

async fn get(app: &Router, uri: &str, cookie: &str) -> R<(StatusCode, String)> {
    let req = Request::get(uri)
        .header(header::COOKIE, cookie)
        .header(header::ACCEPT_LANGUAGE, "fr")
        .header("x-waqf-client-ip", "192.0.2.7");
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 23).await?.to_vec())?))
}

/// Statut, raison du refus, corps.
async fn post(
    app: &Router,
    path: &str,
    who: &Who,
    body: &str,
    signed: bool,
) -> R<(StatusCode, Option<String>, String)> {
    let res =
        app.clone().oneshot(Request::get("/login").header(header::COOKIE, &who.cookie).body(Body::empty())?).await?;
    let cookie = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let csrf = after.split('"').next().ok_or("jeton mal formé")?;
    let kind = if path.starts_with("/reauth") { "application/json" } else { "application/octet-stream" };
    let mut req = Request::post(path)
        .header(header::COOKIE, format!("{cookie}; {}", who.cookie))
        .header("HX-CSRF", csrf)
        .header(header::ORIGIN, ORIGIN)
        .header(header::ACCEPT_LANGUAGE, "fr")
        .header(header::CONTENT_TYPE, kind);
    if signed {
        req = req.header("X-Waqf-Reauth", BASE64URL_NOPAD.encode(&TOKEN));
    }
    let res = app.clone().oneshot(req.body(Body::from(body.to_owned()))?).await?;
    let why = res.headers().get("X-Waqf-Refused").map(|why| why.to_str().map(str::to_owned)).transpose()?;
    let status = res.status();
    Ok((status, why, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Début, message, puis une réponse citée, dont le texte est `answer`.
fn file(answer: &str) -> String {
    format!(
        r#"{{"format":3,"flows":[{{"id":1,"name":"Accueil","kind":"default","blocks":[
        {{"id":1,"type":"start","next":2}},
        {{"id":2,"type":"message","text":{{"fr":"Phrase inventée."}},"next":3}},
        {{"id":3,"type":"answer","response":"{ANSWER}"}}]}}],
        "responses":[{{"id":"{ANSWER}","title":"Titre inventé","official":false,"texts":{{"fr":"{answer}"}}}}]}}"#
    )
}

const OK: StatusCode = StatusCode::OK;
const UNREAD: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;

/// L'équipe voit le bot importé, le public garde l'exemple : `bot_source = "example"` n'arrête plus l'import.
#[tokio::test]
async fn ac_p5_t3_import_screen_shows_team_only() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = who(&pool, "admin").await?;
    let (status, html) = get(&app, "/bot/import", &admin.cookie).await?;
    assert_eq!(status, OK);
    assert!(html.contains(r#"data-expected="""#) && !html.contains("remplace tous"), "{html}");
    assert!(get(&app, "/bot", &admin.cookie).await?.1.contains(r#"href="/bot/import""#));

    let sent = file("Texte inventé.");
    sign(&pool, &admin, &sent).await?;
    assert_eq!(post(&app, URL, &admin, &sent, true).await?, (OK, None, r#"{"gaps":[]}"#.to_owned()));
    // Rejoué après une coupure : même réponse, sans clé neuve.
    assert_eq!(post(&app, URL, &admin, &sent, true).await?.0, OK);
    assert!(get(&app, "/bot", &admin.cookie).await?.1.contains("Phrase inventée."));
    let (status, public) = get(&app, "/w/v1/bot?lang=fr", "").await?;
    assert!(status == OK && !public.contains("inventé"), "{status} {public}");
    let (status, demo) = get(&app, "/demo", "").await?;
    assert!(status == OK && !demo.contains("inventé"), "{status}");
    let (_, html) = get(&app, "/bot/import", &admin.cookie).await?;
    assert!(html.contains(r#"data-expected="0""#) && html.contains("remplace tous"), "{html}");

    // Un autre texte pour une réponse déjà là : dit, avec son titre, sans la changer.
    let other = file("Autre texte.");
    sign(&pool, &admin, &other).await?;
    let again = URL.replace("0001&expected=", "0002&expected=0");
    let (status, _, said) = post(&app, &again, &admin, &other, true).await?;
    assert_eq!((status, said.as_str()), (OK, r#"{"gaps":[["Titre inventé","textes ou langues différents"]]}"#));
    Ok(())
}

/// Administrateur seul, et clé d'accès pour ces octets précis.
#[tokio::test]
async fn ac_p5_t3_import_screen_needs_admin_and_key() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (admin, agent) = (who(&pool, "admin").await?, who(&pool, "agent").await?);
    let sent = file("Texte inventé.");
    assert_eq!(get(&app, "/bot/import", &agent.cookie).await?.0, StatusCode::NOT_FOUND);
    assert!(!get(&app, "/bot", &agent.cookie).await?.1.contains("/bot/import"));
    sign(&pool, &agent, &sent).await?;
    assert_eq!(post(&app, URL, &agent, &sent, true).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(post(&app, URL, &admin, &sent, false).await?.0, StatusCode::UNAUTHORIZED);
    sign(&pool, &admin, &file("Autre.")).await?;
    assert_eq!(post(&app, URL, &admin, &sent, true).await?.0, StatusCode::UNAUTHORIZED);
    let drafts: i64 = sqlx::query_scalar("SELECT count(*) FROM bot_draft").fetch_one(&pool).await?;
    assert_eq!(drafts, 0);

    let digest = HEXLOWER.encode(FileDigest::of(sent.as_bytes()).as_bytes());
    for (content, expected) in [(digest.as_str(), OK), (&digest[2..], UNREAD), ("", UNREAD)] {
        let body = format!(r#"{{"purpose":"bot_import","content":"{content}"}}"#);
        let status = post(&app, "/reauth/options", &admin, &body, false).await?.0;
        // Un compte de test n'a pas de clé : une empreinte bien formée va jusque-là.
        assert_eq!(status == UNREAD, expected == UNREAD, "{content} {status}");
    }
    Ok(())
}

/// Chaque refus a son code, sans rien répéter du fichier, et n'écrit rien.
#[tokio::test]
async fn ac_p5_t3_import_screen_says_why() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = who(&pool, "admin").await?;
    let good = file("Texte inventé.");
    for (sent, why) in [
        ("pas du JSON".to_owned(), "format"),
        (good.replace(r#""format":3"#, r#""format":99"#), "format"),
        (file("[secret](https://ailleurs.example.net/x)"), "link"),
        (good.replace(r#""next":3"#, r#""next":77"#), "content"),
    ] {
        sign(&pool, &admin, &sent).await?;
        assert_eq!(post(&app, URL, &admin, &sent, true).await?, (UNREAD, Some(why.to_owned()), String::new()));
    }
    sign(&pool, &admin, &good).await?;
    assert_eq!(post(&app, &format!("{URL}4"), &admin, &good, true).await?.0, StatusCode::CONFLICT);
    for bad in ["/bot/import?op=x&expected=", &format!("{URL}x")] {
        assert_eq!(post(&app, bad, &admin, &good, true).await?.0, StatusCode::BAD_REQUEST);
    }
    let exact = format!("{good}{}", " ".repeat(limits::BOT_FILE_MAX_BYTES - good.len()));
    assert_eq!(post(&app, URL, &admin, &format!("{exact} "), true).await?.0, StatusCode::PAYLOAD_TOO_LARGE);
    testkit::bot::delay(&pool, 24, "risky").await?;
    sqlx::query("UPDATE agents SET security_changed_at = to_timestamp($1)")
        .bind(1_795_999_000_f64)
        .execute(&pool)
        .await?;
    assert_eq!(post(&app, URL, &admin, &good, true).await?.1.as_deref(), Some("locked"));
    sqlx::query("UPDATE agents SET security_changed_at = to_timestamp(0)").execute(&pool).await?;
    let drafts: i64 = sqlx::query_scalar("SELECT count(*) FROM bot_draft").fetch_one(&pool).await?;
    assert_eq!(drafts, 0);
    // La borne exacte passe.
    sign(&pool, &admin, &exact).await?;
    assert_eq!(post(&app, URL, &admin, &exact, true).await?.0, OK);
    Ok(())
}

/// Une réponse citée sans aucun texte n'est pas créée : l'aperçu se montre quand même et le reste se lit.
#[tokio::test]
async fn ac_p5_t3_import_without_text_keeps_preview() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = who(&pool, "admin").await?;
    let sent = file("X").replace(r#""texts":{"fr":"X"}"#, r#""texts":{}"#);
    sign(&pool, &admin, &sent).await?;
    let (status, _, said) = post(&app, URL, &admin, &sent, true).await?;
    assert_eq!(
        (status, said.as_str()),
        (OK, r#"{"gaps":[["Réponse absente de la bibliothèque","aucun texte dans le fichier"]]}"#)
    );
    let (status, html) = get(&app, "/bot", &admin.cookie).await?;
    assert_eq!(status, OK, "{html}");
    let (status, html) = get(&app, "/bot/preview?flow=1&lang=fr", &admin.cookie).await?;
    assert_eq!(status, OK);
    assert!(html.contains("sans texte. Bloc concerné"), "{html}");
    Ok(())
}

/// Niveau et champs de chaque ligne de journal.
#[derive(Clone, Default)]
struct Journal(Arc<Mutex<Vec<(Level, String)>>>);

struct Fields<'a>(&'a mut String);

impl Visit for Fields<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        let _ = write!(self.0, "{field}={value:?} ");
    }
}

impl Subscriber for Journal {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        let mut line = String::new();
        event.record(&mut Fields(&mut line));
        if let Ok(mut lines) = self.0.lock() {
            lines.push((*event.metadata().level(), line));
        }
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

/// Un refus se note sans alerte, une panne en erreur ; ni l'un ni l'autre ne répète une valeur du fichier.
#[tokio::test]
async fn ac_p5_t3_import_log_without_content() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = who(&pool, "admin").await?;
    let journal = Journal::default();
    let _guard = tracing::subscriber::set_default(journal.clone());
    let import_lines = || -> R<Vec<Level>> {
        let lines = std::mem::take(&mut *journal.0.lock().map_err(|_| "journal")?);
        assert!(lines.iter().all(|(_, line)| !line.contains("inventé") && !line.contains("secret")), "{lines:?}");
        Ok(lines.into_iter().filter(|(_, line)| line.contains("import du bot")).map(|(level, _)| level).collect())
    };
    let sent = file("inventé [secret](https://secret.example.net/x)");
    sign(&pool, &admin, &sent).await?;
    assert_eq!(post(&app, URL, &admin, &sent, true).await?.0, UNREAD);
    assert_eq!(import_lines()?, [Level::WARN]);

    let good = file("Texte inventé.");
    sign(&pool, &admin, &good).await?;
    sqlx::query("ALTER TABLE bot_draft RENAME TO bot_draft_absente").execute(&pool).await?;
    assert_eq!(post(&app, URL, &admin, &good, true).await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(import_lines()?, [Level::ERROR]);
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

#[tokio::test]
async fn ac_p5_t6_locked_account_is_told_before_choosing_a_file() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = who(&pool, "admin").await?;
    assert!(get(&app, "/bot/import", &admin.cookie).await?.1.contains(r#"id="bot-file""#));
    let until = changed_an_hour_ago(&pool).await?;
    says_locked(&get(&app, "/bot/import", &admin.cookie).await?.1, &until);
    Ok(())
}
