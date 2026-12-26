//! P3-T1d : adresses publiques du formulaire de contact (AC-WIDGET-1, AC-WIDGET-5, F-WIDGET-4b et 6), appelées par sa page
//! (P3-T2a), avec la vraie preuve de travail (au plus facile). Une réponse ne dit jamais rien d'une adresse, et rien d'une demande n'est journalisé.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use domain::contact_form::DisposableDomains;
use domain::ports::{BlobError, BlobStore, RawSha256};
use domain::proof_of_work::{ChallengeCrypto, Difficulty};
use domain::{EmailAddress, Timestamp, limits};
use serde_json::{Value, json};
use sqlx::PgPool;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::contact_challenge::ChallengeKey;
use web::{ContactForm, ContactFormError, CsrfKey, IpHashKey, PrivacyUrls, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;

const OWN: &str = "https://support.example.org";
const SITE: &str = "https://www.example.org";
const MAILBOX: &str = "aide@example.org";
const EMAIL: &str = "nadia@example.net";
const MESSAGE: &str = "Bonjour, je ne retrouve pas ma mosquée dans la liste.";
const IDEA: &str = "Un rappel avant la prière.";
const NOW: i64 = 1_796_000_000_000_000;

fn settings() -> R<Settings> {
    Ok(Settings {
        public_origin: PublicOrigin::parse(OWN)?,
        client_ip: ClientIpSource::parse("proxy", &PublicOrigin::parse(OWN)?)?,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: domain::response::AllowedLinks::default(),
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    })
}

fn privacy() -> R<PrivacyUrls> {
    Ok(PrivacyUrls::parse("https://www.example.org/vie-privee", None, None)?)
}

struct Desk {
    app: Router,
    clock: Arc<FakeClock>,
}

/// Un envoi : ce qui change d'un test à l'autre.
#[derive(Clone)]
struct Sending {
    ip: String,
    origin: Option<&'static str>,
    key: Option<String>,
    body: Value,
}

struct Got {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

impl Got {
    fn code(&self) -> Option<&str> {
        self.body.get("error").and_then(Value::as_str)
    }
}

impl Desk {
    fn open(pool: PgPool) -> R<Self> {
        let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
        let disposable = DisposableDomains::parse(&["jetable.example".to_owned()])?;
        let easiest = Difficulty::parse(limits::WIDGET_POW_MIN_BITS).ok_or("difficulté")?;
        let form = ContactForm::new(
            ContactForm::origins(&[SITE.to_owned()])?,
            disposable,
            easiest,
            EmailAddress::parse(MAILBOX)?,
            Some(privacy()?),
        );
        let app = web::router_with_contact_form(settings()?, pool, Arc::clone(&clock) as _, form)?;
        Ok(Self { app, clock })
    }

    /// Avec un stockage de fichiers.
    fn with_blobs(pool: PgPool, blobs: Arc<dyn BlobStore + Send + Sync>) -> R<Self> {
        let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
        let easiest = Difficulty::parse(limits::WIDGET_POW_MIN_BITS).ok_or("difficulté")?;
        let origins = ContactForm::origins(&[SITE.to_owned()])?;
        let form = ContactForm::new(
            origins,
            DisposableDomains::default(),
            easiest,
            EmailAddress::parse(MAILBOX)?,
            Some(privacy()?),
        );
        let options = web::Options { blobs: Some(blobs), contact_form: Some(form), ..web::Options::default() };
        let shared = web::Shared::default();
        let app =
            web::router_with_tasks(settings()?, pool, Arc::clone(&clock) as _, Arc::new(Healthy), shared, options)?;
        Ok(Self { app, clock })
    }

    async fn send(&self, req: Request<Body>) -> R<Got> {
        let (parts, body) = self.app.clone().oneshot(req).await?.into_parts();
        let bytes = to_bytes(body, 1 << 20).await?;
        let body = if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes)? };
        Ok(Got { status: parts.status, headers: parts.headers, body })
    }

    async fn challenge(&self, ip: &str, origin: Option<&str>) -> R<Got> {
        let mut req = Request::get("/w/v1/challenge").header("x-waqf-client-ip", ip);
        if let Some(origin) = origin {
            req = req.header(header::ORIGIN, origin);
        }
        self.send(req.body(Body::empty())?).await
    }

    /// Défi demandé et résolu depuis une IP à part, pour ne compter que les envois.
    async fn solved(&self, n: u32) -> R<(String, String)> {
        let got = self.challenge(&format!("10.30.{}.{}", n / 250, n % 250), Some(OWN)).await?;
        let challenge = got.body.get("challenge").and_then(Value::as_str).ok_or("défi")?.to_owned();
        let key = ChallengeKey::derive(&IpHashKey::from_hex(&"21".repeat(32))?).ok_or("clé")?;
        for solution in 0_u32.. {
            // Le plus facile : un premier octet nul.
            if key.sha256(format!("{challenge}.{solution}").as_bytes()).first() == Some(&0) {
                return Ok((challenge, solution.to_string()));
            }
        }
        Err("aucune solution".into())
    }

    /// Demande `n`, prête à partir : clé et défi neufs, IP `ip`.
    async fn ready(&self, n: u32, ip: &str, email: &str) -> R<Sending> {
        let (challenge, solution) = self.solved(n).await?;
        let body = json!({"email": email, "message": MESSAGE, "locale": "fr", "website": "", "challenge": challenge,
                          "solution": solution});
        Ok(Sending { ip: ip.to_owned(), origin: Some(OWN), key: Some(key(n)), body })
    }

    async fn submit(&self, sending: &Sending) -> R<Got> {
        self.post("/w/v1/conversations", sending).await
    }

    /// Envoi `n` vers une liste (P5-T16b), depuis la version `mark` de `raw_listing`.
    async fn idea(&self, n: u32, ip: &str, mark: &str) -> R<Sending> {
        let (challenge, solution) = self.solved(n).await?;
        let body = json!({"locale": "fr", "from": format!("{mark}.1.4.0.w"), "path": "r.r", "website": "", "challenge": challenge,
            "solution": solution, "answers": [{"question": 2, "value": "Amina"}, {"question": 3, "value": IDEA}]});
        Ok(Sending { ip: ip.to_owned(), origin: Some(OWN), key: Some(key(n)), body })
    }

    async fn list(&self, sending: &Sending) -> R<Got> {
        self.post("/w/v1/entries", sending).await
    }

    async fn post(&self, uri: &str, sending: &Sending) -> R<Got> {
        let mut req = Request::post(uri)
            .header("x-waqf-client-ip", &sending.ip)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT_LANGUAGE, "fr");
        if let Some(origin) = sending.origin {
            req = req.header(header::ORIGIN, origin);
        }
        if let Some(key) = &sending.key {
            req = req.header("idempotency-key", key);
        }
        self.send(req.body(Body::from(sending.body.to_string()))?).await
    }

    /// La demande, un retour à la ligne, puis `content`, en petits morceaux comme sur le réseau.
    async fn submit_with(&self, sending: &Sending, content: &[u8]) -> R<Got> {
        let whole = [sending.body.to_string().as_bytes(), b"\n", content].concat();
        let parts: Vec<_> = whole.chunks(7).map(|part| Ok::<_, std::io::Error>(Bytes::copy_from_slice(part))).collect();
        self.stream(sending, Body::from_stream(futures_util::stream::iter(parts))).await
    }

    async fn stream(&self, sending: &Sending, body: Body) -> R<Got> {
        let req = Request::post("/w/v1/conversations")
            .header("x-waqf-client-ip", &sending.ip)
            .header(header::ACCEPT_LANGUAGE, "fr")
            .header(header::ORIGIN, OWN)
            .header("idempotency-key", sending.key.as_deref().unwrap_or_default());
        self.send(req.body(body)?).await
    }
}

struct Healthy;

impl domain::ports::TaskHealth for Healthy {
    fn stalled(&self, _: Timestamp) -> Vec<&'static str> {
        Vec::new()
    }
}

/// Stockage en mémoire.
#[derive(Default)]
struct Blobs(Mutex<BTreeMap<[u8; 32], Vec<u8>>>);

/// Stockage en panne, ou qui abîme ce qu'il range.
struct Broken(Option<RawSha256>);

impl BlobStore for Broken {
    fn put(&self, _: &[u8]) -> Result<RawSha256, BlobError> {
        self.0.ok_or(BlobError::Unavailable)
    }
    fn get(&self, _: RawSha256) -> Result<Option<Vec<u8>>, BlobError> {
        Err(BlobError::Unavailable)
    }
    fn delete(&self, _: RawSha256) -> Result<(), BlobError> {
        Err(BlobError::Unavailable)
    }
}

impl Blobs {
    fn contents(&self) -> Vec<Vec<u8>> {
        self.0.lock().map(|kept| kept.values().cloned().collect()).unwrap_or_default()
    }
}

impl BlobStore for Blobs {
    fn put(&self, raw: &[u8]) -> Result<RawSha256, BlobError> {
        let key = store::blobs::sha256(raw);
        self.0.lock().map_err(|_| BlobError::Unavailable)?.insert(*key.as_bytes(), raw.to_vec());
        Ok(key)
    }
    fn get(&self, _: RawSha256) -> Result<Option<Vec<u8>>, BlobError> {
        Err(BlobError::Unavailable)
    }
    fn delete(&self, _: RawSha256) -> Result<(), BlobError> {
        Err(BlobError::Unavailable)
    }
}

fn key(n: u32) -> String {
    format!("cle-de-test-inventee-{n:06}")
}

fn with(sending: &Sending, field: &str, value: impl Into<Value>) -> Sending {
    let mut changed = sending.clone();
    if let Some(fields) = changed.body.as_object_mut() {
        fields.insert(field.to_owned(), value.into());
    }
    changed
}

async fn requests(pool: &PgPool) -> R<i64> {
    Ok(sqlx::query_scalar("SELECT count(*) FROM conversations").fetch_one(pool).await?)
}

/// La boîte qui accuse réception, en service.
async fn mailbox(pool: &PgPool) -> R<()> {
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, plus_addressing)
         VALUES ($1, 'reply.example.org', 'imap.example.org', 993, 'smtp.example.org', 587, 'mailbox-a', true)",
    )
    .bind(MAILBOX)
    .execute(pool)
    .await?;
    Ok(())
}

/// Sans base : une route qui l'ouvrirait répondrait 503.
fn no_database() -> R<PgPool> {
    let options = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(50));
    Ok(options.connect_lazy("postgres://inutilisee@127.0.0.1:1/aucune")?)
}

/// Éteint (le réglage par défaut) : les adresses n'existent pas, même pour notre site.
#[tokio::test]
async fn ac_p3_t1d_routes_are_404_unless_enabled() -> R<()> {
    let app = web::router(settings()?, no_database()?, Arc::new(web::SystemClock))?;
    for (method, uri) in [("GET", "/w/v1/challenge"), ("POST", "/w/v1/conversations"), ("POST", "/w/v1/entries")] {
        let req = Request::builder().method(method).uri(uri).header(header::ORIGIN, OWN);
        let res = app.clone().oneshot(req.header("x-waqf-client-ip", "192.0.2.1").body(Body::empty())?).await?;
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{method} {uri}");
        assert!(res.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
    }
    Ok(())
}

/// AC-WIDGET-5 (partie HTTP) : demande créée, et une réponse qui n'en dit rien : ni jeton, ni identifiant, ni numéro, ni
/// cookie. Une relance de même clé donne la même réponse, sans seconde demande.
#[tokio::test]
async fn ac_p3_t1_no_token_in_response() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let desk = Desk::open(pool.clone())?;
    let sending = desk.ready(1, "192.0.2.1", EMAIL).await?;
    let got = desk.submit(&sending).await?;
    assert_eq!(got.status, StatusCode::ACCEPTED);
    let fields: Vec<&String> = got.body.as_object().ok_or("objet")?.keys().collect();
    assert_eq!(fields, ["message", "status"]);
    let message = got.body.get("message").and_then(Value::as_str).unwrap_or_default();
    assert!(message.contains(MAILBOX) && !message.contains(EMAIL), "{message}");
    assert!(got.headers.get(header::SET_COOKIE).is_none() && got.headers.get(header::LOCATION).is_none());
    assert_eq!(got.headers.get(header::CACHE_CONTROL).ok_or("cache")?, "no-store");
    let (channel, unverified): (String, String) = sqlx::query_as(
        "SELECT c.channel::text, k.unverified_email::text FROM conversations c JOIN contacts k ON k.id = c.contact_id",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!((channel.as_str(), unverified.as_str()), ("widget", EMAIL));
    let again = desk.submit(&sending).await?;
    assert_eq!((again.status, &again.body), (got.status, &got.body));
    assert_eq!(requests(&pool).await?, 1);
    Ok(())
}

/// Le produit choisi est rangé avec la demande ; un code inconnu, mal écrit ou d'une autre sorte s'oublie, sans jamais
/// faire refuser la demande.
#[tokio::test]
async fn ac_p3_t3_product_comes_with_the_request() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    sqlx::raw_sql(
        "INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position)
         VALUES ('product', 'tv', 'Télé', 'تلفاز', 'TV', 1), ('theme', 'horaires', 'Horaires', 'أوقات', 'Times', 1)",
    )
    .execute(&pool)
    .await?;
    let desk = Desk::open(pool.clone())?;
    for (n, sent, kept) in [(1, "tv", Some("tv")), (2, "inconnu", None), (3, "Télé <b>", None), (4, "horaires", None)]
    {
        let sending = with(&desk.ready(n, "192.0.2.1", EMAIL).await?, "product", sent);
        assert_eq!(desk.submit(&sending).await?.status, StatusCode::ACCEPTED, "{sent}");
        let product: Option<String> =
            sqlx::query_scalar("SELECT product FROM conversations ORDER BY number DESC LIMIT 1")
                .fetch_one(&pool)
                .await?;
        assert_eq!(product.as_deref(), kept, "{sent}");
    }
    assert_eq!(requests(&pool).await?, 4);
    Ok(())
}

/// BOT §9 : un parcours du bot forgé, périmé ou mal écrit s'écarte ; la demande est créée et la réponse est la même.
#[tokio::test]
async fn ac_p5_t4_stale_or_forged_path_dropped_same_reply() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let mark = testkit::bot::raw_running(&pool).await?;
    let desk = Desk::open(pool.clone())?;
    let plain = desk.submit(&desk.ready(1, "192.0.2.1", EMAIL).await?).await?;
    let sent = [
        (format!("{mark}.1.2.0.d"), Some("1.2.0.d")),
        (format!("{mark}.1.99.0.d"), None),
        ("0123456789abcdef.1.2.0.d".to_owned(), None),
        ("<b>".to_owned(), None),
        (String::new(), None),
    ];
    for (n, (from, kept)) in (2..).zip(sent) {
        let got = desk.submit(&with(&desk.ready(n, "192.0.2.1", EMAIL).await?, "from", from.as_str())).await?;
        assert_eq!((got.status, &got.body), (StatusCode::ACCEPTED, &plain.body), "{from}");
        let row: (Option<i64>, Option<String>) =
            sqlx::query_as("SELECT bot_version, bot_from FROM conversations ORDER BY number DESC LIMIT 1")
                .fetch_one(&pool)
                .await?;
        assert_eq!((row.0, row.1.as_deref()), (kept.map(|_| 1), kept), "{from}");
    }
    // Remplacée depuis plus de 24 h.
    sqlx::raw_sql(
        "INSERT INTO agents (id, email, display_name, role)
         VALUES ('0190a8f0-0000-7000-8000-00000000000a', 'kb@example.org', 'A', 'agent');
         INSERT INTO bot_versions (number, origin, languages, texts, content_digest, record_digest, author_id, created_at)
         SELECT 2, 'publish', languages, texts, content_digest, sha256('deux'), '0190a8f0-0000-7000-8000-00000000000a',
                to_timestamp(0) FROM bot_versions;
         UPDATE bot_live SET version = 2",
    )
    .execute(&pool)
    .await?;
    let stale = with(&desk.ready(7, "192.0.2.1", EMAIL).await?, "from", format!("{mark}.1.2.0.d"));
    let got = desk.submit(&stale).await?;
    assert_eq!((got.status, &got.body), (StatusCode::ACCEPTED, &plain.body), "périmé");
    let kept: i64 =
        sqlx::query_scalar("SELECT count(*) FROM conversations WHERE bot_version IS NOT NULL").fetch_one(&pool).await?;
    assert_eq!((requests(&pool).await?, kept), (7, 1));
    Ok(())
}

/// F-BOT-14 : les réponses jointes par la page sont gardées avec la demande ; forgées ou mal écrites, elles ne la bloquent
/// jamais, et la réponse publique est la même.
#[tokio::test]
async fn ac_p5_t15_answers_never_block_the_request() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let mark = testkit::bot::raw_asking(&pool).await?;
    let desk = Desk::open(pool.clone())?;
    let plain = desk.submit(&desk.ready(1, "192.0.2.1", EMAIL).await?).await?;
    let good = json!([{"question": 2, "value": "Amina"}, {"question": 3, "value": "2026-12-01"}]);
    let sent = [
        (json!("r.r"), good.clone(), vec!["Amina", "2026-12-01"], false),
        (json!("4.1.r.p"), good.clone(), vec![], true),
        (json!({"a": [[]]}), good, vec![], true),
        (json!("r.r"), json!("Amina"), vec![], true),
        (json!("r.r"), json!([{"question": 2, "value": "Amina"}, {"question": "x"}, 3, null]), vec!["Amina"], true),
        (json!("r.r"), json!([{"question": -2, "value": "Amina"}]), vec![], true),
        (json!(null), json!(null), vec![], false),
    ];
    for (n, (path, answers, kept, lost)) in (2..).zip(sent) {
        let ready = with(&desk.ready(n, &format!("192.0.2.{n}"), EMAIL).await?, "from", format!("{mark}.1.4.0.b"));
        let got = desk.submit(&with(&with(&ready, "path", path), "answers", answers)).await?;
        assert_eq!((got.status, &got.body), (StatusCode::ACCEPTED, &plain.body), "{n}");
        let row: (Vec<String>, bool) = sqlx::query_as(
            "SELECT ARRAY(SELECT value FROM bot_answers a WHERE a.conversation_id = c.id ORDER BY rank), bot_answers_lost
             FROM conversations c ORDER BY number DESC LIMIT 1",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(row, (kept.into_iter().map(str::to_owned).collect(), lost), "{n}");
    }
    assert_eq!(requests(&pool).await?, 8);
    // Ce que JSON admet et que la lecture refuse : demi-caractère, nombre immense, imbrication sans fin.
    let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
    for (n, raw) in (20..).zip([r#"[{"question":2,"value":"\ud83d"}]"#, r#"[1e999]"#, deep.as_str()]) {
        let ready = desk.ready(n, &format!("192.0.2.{n}"), EMAIL).await?;
        let body = with(&ready, "answers", "ICI").body.to_string().replace("\"ICI\"", raw);
        let got = desk.stream(&ready, Body::from(body)).await?;
        assert_eq!((got.status, &got.body), (StatusCode::ACCEPTED, &plain.body), "{n}");
        let lost = sqlx::query_scalar("SELECT bot_answers_lost FROM conversations ORDER BY number DESC LIMIT 1");
        assert!(lost.fetch_one(&pool).await?, "{n}");
    }
    assert_eq!(requests(&pool).await?, 11);
    Ok(())
}

async fn entries(pool: &PgPool) -> R<i64> {
    Ok(sqlx::query_scalar("SELECT count(*) FROM bot_list_entries").fetch_one(pool).await?)
}

/// AC-BOT-25 : l'idée est rangée une fois, sans demande ni email, et la réponse n'en dit rien. Aucune boîte n'est nécessaire.
#[tokio::test]
async fn ac_p5_t16_idea_received_without_a_request() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mark = testkit::bot::raw_listing(&pool).await?;
    let desk = Desk::open(pool.clone())?;
    let idea = desk.idea(1, "192.0.2.1", &mark).await?;
    for origin in [None, Some(SITE), Some("null"), Some("https://support.example.org.pirate.example")] {
        let got = desk.list(&Sending { origin, ..idea.clone() }).await?;
        assert_eq!(got.status, StatusCode::FORBIDDEN, "{origin:?}");
        assert!(got.headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
    }
    for _ in 0..2 {
        let got = desk.list(&idea).await?;
        assert_eq!((got.status, &got.body), (StatusCode::ACCEPTED, &json!({"status": "received"})));
        assert!(got.headers.get(header::SET_COOKIE).is_none());
        assert_eq!(got.headers.get(header::CACHE_CONTROL).ok_or("cache")?, "no-store");
    }
    let kept: Vec<String> =
        sqlx::query_scalar("SELECT value FROM bot_list_answers ORDER BY rank").fetch_all(&pool).await?;
    assert_eq!(kept, ["Amina", IDEA]);
    let outbox: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox").fetch_one(&pool).await?;
    assert_eq!((requests(&pool).await?, outbox), (0, 0));
    Ok(())
}

/// Chaque refus a son code, et n'écrit rien ; le même envoi corrigé passe ensuite.
#[tokio::test]
async fn ac_p5_t16_idea_refusals_write_nothing() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mark = testkit::bot::raw_listing(&pool).await?;
    let desk = Desk::open(pool.clone())?;
    let idea = desk.idea(1, "192.0.2.1", &mark).await?;
    let refused = [
        (with(&idea, "website", "https://pirate.example"), 400, "refused"),
        (with(&idea, "list", testkit::bot::LIST), 400, "refused"),
        (with(&idea, "from", "x"), 400, "refused"),
        (with(&idea, "answers", json!([])), 400, "refused"),
        (Sending { key: None, ..idea.clone() }, 400, "refused"),
        (Sending { key: Some("court".to_owned()), ..idea.clone() }, 400, "refused"),
        (Sending { body: json!("texte"), ..idea.clone() }, 400, "refused"),
        (with(&idea, "solution", "x"), 400, "challenge"),
        (with(&idea, "path", "p.r"), 409, "unlisted"),
        (with(&idea, "path", json!({"a": 1})), 409, "unlisted"),
        (with(&idea, "answers", json!([{"question": 2, "value": "Amina"}, null])), 409, "unlisted"),
        (with(&idea, "from", format!("{mark}.1.3.0.w")), 409, "unlisted"),
    ];
    for (n, (sending, status, code)) in (0..).zip(refused) {
        // Une IP par essai : les refus comptent aussi.
        let got = desk.list(&Sending { ip: format!("192.0.2.{}", 10 + n), ..sending }).await?;
        assert_eq!((got.status.as_u16(), got.code()), (status, Some(code)), "{n}");
        assert!(!got.body.to_string().contains("Amina"));
    }
    // Des octets après l'envoi : ce n'est pas la page.
    let raw = [idea.body.to_string().as_bytes(), b"\nfichier"].concat();
    let req = Request::post("/w/v1/entries").header("x-waqf-client-ip", "192.0.2.90").header(header::ORIGIN, OWN);
    let got = desk.send(req.header("idempotency-key", key(1)).body(Body::from(raw))?).await?;
    assert_eq!(got.status, StatusCode::BAD_REQUEST);
    assert_eq!(entries(&pool).await?, 0);
    let got = desk.list(&with(&idea, "from", "0123456789abcdef.1.4.0.w")).await?;
    let message = got.body.get("message").and_then(Value::as_str).unwrap_or_default();
    assert!(message.contains(MAILBOX) && message.contains("Écrire à l’équipe"), "{message}");
    assert_eq!(desk.list(&idea).await?.status, StatusCode::ACCEPTED);
    // Le défi a servi : un autre envoi en demande un neuf, ici comme au formulaire.
    let other = Sending { key: Some(key(2)), ..idea.clone() };
    assert_eq!(desk.list(&other).await?.code(), Some("challenge"));
    assert_eq!(entries(&pool).await?, 1);
    // Pleine : un message à elle, qui n'invite pas à réessayer.
    sqlx::query(
        "INSERT INTO bot_list_entries (list_id, bot_version, bot_at, locale, created_at, status_since)
         SELECT $1::uuid, 1, '1.4.0', 'fr', now(), now() FROM generate_series(1, $2)",
    )
    .bind(testkit::bot::LIST)
    .bind(i32::try_from(limits::BOT_LIST_ENTRIES_MAX)? - 1)
    .execute(&pool)
    .await?;
    let got = desk.list(&desk.idea(3, "192.0.2.91", &mark).await?).await?;
    let message = got.body.get("message").and_then(Value::as_str).unwrap_or_default();
    assert_eq!((got.status, got.code()), (StatusCode::CONFLICT, Some("list_full")));
    assert!(message.contains(MAILBOX) && !message.contains("Réessayez"), "{message}");
    Ok(())
}

/// Une vague d'idées ne ferme jamais le formulaire, ni l'inverse : essais par IP, puis envois gardés par réseau, comptés à part.
#[tokio::test]
async fn ac_p5_t16_ideas_and_requests_counted_apart() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let mark = testkit::bot::raw_listing(&pool).await?;
    let desk = Desk::open(pool.clone())?;
    for n in 0..=limits::WIDGET_RATE_PER_IP {
        let got = desk.list(&Sending { body: json!({}), ..desk.idea(1, "192.0.2.1", &mark).await? }).await?;
        let full = n == limits::WIDGET_RATE_PER_IP;
        assert_eq!(got.code(), Some(if full { "too_many" } else { "refused" }), "essai {n}");
    }
    assert_eq!(desk.submit(&desk.ready(2, "192.0.2.1", EMAIL).await?).await?.status, StatusCode::ACCEPTED);
    // Un réseau qui a rempli son heure d'idées peut encore écrire à l'équipe.
    let most = limits::WIDGET_RATE_ADMITTED_PER_NETWORK;
    for n in 0..=most {
        let got = desk.list(&desk.idea(100 + n, &format!("198.51.100.{n}"), &mark).await?).await?;
        let wanted = if n < most { StatusCode::ACCEPTED } else { StatusCode::TOO_MANY_REQUESTS };
        assert_eq!(got.status, wanted, "idée {n}");
    }
    let got = desk.submit(&desk.ready(3, "198.51.100.200", EMAIL).await?).await?;
    assert_eq!(got.status, StatusCode::ACCEPTED);
    assert_eq!(entries(&pool).await?, i64::from(most));
    // Et l'inverse.
    for n in 0..most {
        let sending = desk.ready(200 + n, &format!("203.0.113.{n}"), &format!("p{n}@example.net")).await?;
        assert_eq!(desk.submit(&sending).await?.status, StatusCode::ACCEPTED, "demande {n}");
    }
    let got = desk.submit(&desk.ready(300, "203.0.113.200", EMAIL).await?).await?;
    assert_eq!(got.status, StatusCode::TOO_MANY_REQUESTS);
    let got = desk.list(&desk.idea(301, "203.0.113.200", &mark).await?).await?;
    assert_eq!(got.status, StatusCode::ACCEPTED);
    Ok(())
}

/// Seule notre page envoie (ADR 0024) : un site qui la montre dans un cadre ne peut ni envoyer lui-même, ni lire une réponse,
/// et aucune réponse n'ouvre l'accès à un autre site (CORS).
#[tokio::test]
async fn ac_p3_t1d_only_our_page_can_send() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let desk = Desk::open(pool.clone())?;
    let sending = desk.ready(1, "192.0.2.1", EMAIL).await?;
    for origin in [
        None,
        Some(SITE),
        Some("https://pirate.example"),
        Some("null"),
        Some("https://support.example.org.pirate.example"),
    ] {
        let got = desk.submit(&Sending { origin, ..sending.clone() }).await?;
        assert_eq!(got.status, StatusCode::FORBIDDEN, "{origin:?}");
        assert!(got.headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
    }
    assert_eq!(requests(&pool).await?, 0);
    let got = desk.submit(&sending).await?;
    assert_eq!((got.status, got.headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN)), (StatusCode::ACCEPTED, None));
    // Le défi : donné à notre page, avec ou sans `Origin` ; refusé à un autre site.
    let got = desk.challenge("192.0.2.9", None).await?;
    assert_eq!((got.status, got.headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN)), (StatusCode::OK, None));
    assert_eq!(got.body.get("bits"), Some(&json!(limits::WIDGET_POW_MIN_BITS)));
    assert_eq!(desk.challenge("192.0.2.9", Some(OWN)).await?.status, StatusCode::OK);
    for origin in [SITE, "https://pirate.example"] {
        assert_eq!(desk.challenge("192.0.2.9", Some(origin)).await?.status, StatusCode::FORBIDDEN);
    }
    // Un site qui tait son origine (image, lien) est trahi par `Sec-Fetch-Site` ; il n'use pas les défis de la personne.
    for (from, status) in [("cross-site", 403), ("same-site", 403), ("none", 403), ("same-origin", 200)] {
        for _ in 0..=limits::WIDGET_RATE_CHALLENGES_PER_IP * u32::from(status == 403) {
            let req = Request::get("/w/v1/challenge").header("x-waqf-client-ip", "192.0.2.8");
            let got = desk.send(req.header("sec-fetch-site", from).body(Body::empty())?).await?;
            assert_eq!(got.status, status, "{from}");
        }
    }
    Ok(())
}

/// AC-WIDGET-1 : 100 envois en une minute depuis une IP, chacun valable : au-delà de la limite, tous refusés (429) et rien
/// de créé. Une autre IP n'est pas gênée, et la première repasse après la fenêtre.
#[tokio::test]
async fn ac_p3_t1_rate_limit_429() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let desk = Desk::open(pool.clone())?;
    for n in 0..100 {
        let got = desk.submit(&desk.ready(n, "192.0.2.1", &format!("p{n}@example.net")).await?).await?;
        if n < limits::WIDGET_RATE_PER_IP {
            assert_eq!(got.status, StatusCode::ACCEPTED, "envoi {n}");
        } else {
            assert_eq!((got.status, got.code()), (StatusCode::TOO_MANY_REQUESTS, Some("too_many")), "envoi {n}");
        }
    }
    assert_eq!(requests(&pool).await?, i64::from(limits::WIDGET_RATE_PER_IP));
    let other = desk.ready(200, "203.0.113.1", "autre@example.net").await?;
    assert_eq!(desk.submit(&other).await?.status, StatusCode::ACCEPTED);
    desk.clock.advance(limits::WIDGET_RATE_WINDOW)?;
    let later = desk.ready(201, "192.0.2.1", "tard@example.net").await?;
    assert_eq!(desk.submit(&later).await?.status, StatusCode::ACCEPTED);
    Ok(())
}

/// Tout un réseau est borné, même en changeant d'IP. Sans base : la limite passe avant toute transaction.
#[tokio::test]
async fn ac_p3_t1d_rate_limited_by_network_and_for_challenges() -> R<()> {
    let desk = Desk::open(no_database()?)?;
    let empty = Sending { ip: String::new(), origin: Some(OWN), key: None, body: json!({}) };
    for n in 0..limits::WIDGET_RATE_PER_NETWORK {
        let got = desk.submit(&Sending { ip: format!("192.0.2.{n}"), ..empty.clone() }).await?;
        assert_eq!(got.status, StatusCode::BAD_REQUEST);
    }
    let got = desk.submit(&Sending { ip: "192.0.2.250".to_owned(), ..empty.clone() }).await?;
    assert_eq!(got.status, StatusCode::TOO_MANY_REQUESTS);
    // Les défis se comptent à part.
    for n in 0..limits::WIDGET_RATE_CHALLENGES_PER_IP {
        assert_eq!(desk.challenge("192.0.2.250", None).await?.status, StatusCode::OK, "défi {n}");
    }
    assert_eq!(desk.challenge("192.0.2.250", None).await?.status, StatusCode::TOO_MANY_REQUESTS);
    let left = limits::WIDGET_RATE_CHALLENGES_PER_NETWORK - limits::WIDGET_RATE_CHALLENGES_PER_IP;
    for n in 0..left {
        assert_eq!(desk.challenge(&format!("192.0.2.{}", n % 100), None).await?.status, StatusCode::OK, "défi {n}");
    }
    assert_eq!(desk.challenge("192.0.2.200", None).await?.status, StatusCode::TOO_MANY_REQUESTS);
    // Sans IP sûre, rien n'est servi.
    assert_eq!(desk.challenge("pas une IP", None).await?.status, StatusCode::BAD_REQUEST);
    Ok(())
}

/// Remplir le formulaire avec l'adresse d'une autre personne ne la fait pas taire : ses demandes s'ouvrent toujours. Elle ne
/// reçoit qu'un accusé, et aucune réponse ne change.
#[tokio::test]
async fn ac_p3_t1d_nobody_can_silence_an_address() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let desk = Desk::open(pool.clone())?;
    let mut answers = BTreeSet::new();
    for n in 0..20 {
        let sending = desk.ready(n, &format!("10.20.{n}.1"), &format!("Nadia+{n}@example.net")).await?;
        let got = desk.submit(&sending).await?;
        answers.insert(format!("{} {:?} {}", got.status, got.headers, got.body));
    }
    let got = desk.submit(&desk.ready(20, "192.0.2.1", EMAIL).await?).await?;
    answers.insert(format!("{} {:?} {}", got.status, got.headers, got.body));
    assert_eq!((answers.len(), got.status), (1, StatusCode::ACCEPTED), "{answers:?}");
    assert_eq!(requests(&pool).await?, 21);
    let acks: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox").fetch_one(&pool).await?;
    assert_eq!(acks, 1);
    Ok(())
}

/// Boîte coupée ou en marche parallèle, même après le démarrage : refus clair, rien d'écrit, et la même demande passe quand
/// elle revient en service.
#[tokio::test]
async fn ac_p3_t1d_closed_without_a_live_mailbox() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let desk = Desk::open(pool.clone())?;
    let sending = desk.ready(1, "192.0.2.1", EMAIL).await?;
    assert_eq!(desk.submit(&sending).await?.code(), Some("unavailable"), "aucune boîte");
    mailbox(&pool).await?;
    sqlx::query("UPDATE mailboxes SET send_mode = 'parallel'").execute(&pool).await?;
    assert_eq!(desk.submit(&sending).await?.code(), Some("unavailable"), "marche parallèle");
    assert_eq!(requests(&pool).await?, 0);
    sqlx::query("UPDATE mailboxes SET send_mode = 'live'").execute(&pool).await?;
    assert_eq!(desk.submit(&sending).await?.status, StatusCode::ACCEPTED);
    Ok(())
}

/// Même réponse, mot pour mot, que l'adresse soit celle d'une fiche, d'un membre de l'équipe, de notre boîte, d'une adresse
/// que personne ne lit, ou inconnue.
#[tokio::test]
async fn ac_p3_t1d_same_answer_for_known_or_unknown_address() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query("INSERT INTO agents (email, display_name, role) VALUES ('agent@example.org', 'Aïcha', 'agent')")
        .execute(&pool)
        .await?;
    sqlx::query(
        "WITH k AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id)
         INSERT INTO contact_emails (email, contact_id) SELECT 'nadia@example.net', id FROM k",
    )
    .execute(&pool)
    .await?;
    mailbox(&pool).await?;
    let desk = Desk::open(pool.clone())?;
    let mut answers = BTreeSet::new();
    for (n, email) in (0_u32..).zip([EMAIL, "agent@example.org", MAILBOX, "noreply@example.net", "neuve@example.net"]) {
        let got = desk.submit(&desk.ready(n, "192.0.2.1", email).await?).await?;
        answers.insert(format!("{} {:?} {}", got.status, got.headers, got.body));
    }
    assert_eq!(answers.len(), 1, "{answers:?}");
    let acks: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox WHERE kind = 'ack_email'").fetch_one(&pool).await?;
    assert_eq!(acks, 2, "un accusé pour la fiche connue et pour l'adresse neuve seulement");
    Ok(())
}

/// Chaque refus a son code et son texte, sans répéter ce qui a été reçu ; le champ piège n'est jamais nommé. Aucun n'ouvre
/// la base (injoignable ici).
#[tokio::test]
async fn ac_p3_t1d_refusals_are_explained_without_echo() -> R<()> {
    let desk = Desk::open(no_database()?)?;
    let good = desk.ready(1, "192.0.2.1", EMAIL).await?;
    let long = "a".repeat(limits::WIDGET_MAX_MESSAGE_CHARS + 1);
    let huge = "a".repeat(limits::WIDGET_BODY_MAX_BYTES + 1);
    let cases = [
        (with(&good, "website", "https://spam.example"), StatusCode::BAD_REQUEST, "refused"),
        (with(&good, "inconnu", "x"), StatusCode::BAD_REQUEST, "refused"),
        (Sending { key: None, ..good.clone() }, StatusCode::BAD_REQUEST, "refused"),
        (Sending { key: Some("court".to_owned()), ..good.clone() }, StatusCode::BAD_REQUEST, "refused"),
        (with(&good, "solution", "x"), StatusCode::BAD_REQUEST, "challenge"),
        (with(&good, "email", "pas une adresse"), StatusCode::UNPROCESSABLE_ENTITY, "email"),
        (with(&good, "email", "x@a.jetable.example"), StatusCode::UNPROCESSABLE_ENTITY, "email_disposable"),
        (with(&good, "message", " \n "), StatusCode::UNPROCESSABLE_ENTITY, "message_empty"),
        (with(&good, "message", long), StatusCode::UNPROCESSABLE_ENTITY, "message_too_long"),
        (with(&good, "message", huge), StatusCode::UNPROCESSABLE_ENTITY, "message_too_long"),
        (good.clone(), StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
    ];
    let mut texts = BTreeSet::new();
    for (n, (sending, status, code)) in cases.into_iter().enumerate() {
        let got = desk.submit(&Sending { ip: format!("10.20.{n}.1"), ..sending }).await?;
        assert_eq!((got.status, got.code()), (status, Some(code)), "cas {n}");
        let text = got.body.get("message").and_then(Value::as_str).ok_or("texte")?.to_owned();
        assert!(!text.contains("contact-form") && !text.contains("website") && !text.contains(EMAIL), "{text}");
        texts.insert(text);
    }
    assert_eq!(texts.len(), 7, "un texte par code : {texts:?}");
    Ok(())
}

/// Une preuve ne compte qu'une fois : rejouée 200 fois sous d'autres clés, elle ne ferme le formulaire ni à un réseau, ni à
/// tous. La limite globale protège l'équipe et la base, et aucun réseau ne peut l'épuiser seul.
#[tokio::test]
async fn ac_p3_t1d_global_limit_counts_only_admitted_requests() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let desk = Desk::open(pool.clone())?;
    let first = desk.ready(0, "10.60.0.1", EMAIL).await?;
    assert_eq!(desk.submit(&first).await?.status, StatusCode::ACCEPTED);
    for n in 1..=200 {
        let unsolved = Sending { ip: format!("10.{n}.0.1"), ..with(&first, "solution", "x") };
        assert_eq!(desk.submit(&unsolved).await?.code(), Some("challenge"));
        let replayed = Sending { ip: format!("10.{n}.1.1"), key: Some(key(1000 + n)), ..first.clone() };
        assert_eq!(desk.submit(&replayed).await?.code(), Some("challenge"));
    }
    let mut opened = 1;
    // La même adresse passe encore ; puis un seul réseau, jusqu'à sa limite.
    for n in 1..5 {
        assert_eq!(desk.submit(&desk.ready(n, "10.60.1.1", EMAIL).await?).await?.status, StatusCode::ACCEPTED);
        opened += 1;
    }
    assert_eq!(requests(&pool).await?, i64::from(opened));
    for n in 0..=limits::WIDGET_RATE_ADMITTED_PER_NETWORK {
        let ip = format!("10.60.2.{}", n / limits::WIDGET_RATE_PER_IP);
        let got = desk.submit(&desk.ready(100 + n, &ip, &format!("r{n}@example.net")).await?).await?;
        let over = n == limits::WIDGET_RATE_ADMITTED_PER_NETWORK;
        assert_eq!(got.status, if over { StatusCode::TOO_MANY_REQUESTS } else { StatusCode::ACCEPTED }, "réseau, {n}");
    }
    opened += limits::WIDGET_RATE_ADMITTED_PER_NETWORK;
    for n in opened..=limits::WIDGET_RATE_GLOBAL {
        let got =
            desk.submit(&desk.ready(200 + n, &format!("10.70.{n}.1"), &format!("g{n}@example.net")).await?).await?;
        let over = n == limits::WIDGET_RATE_GLOBAL;
        assert_eq!(got.status, if over { StatusCode::TOO_MANY_REQUESTS } else { StatusCode::ACCEPTED }, "en tout, {n}");
    }
    assert_eq!(requests(&pool).await?, i64::from(limits::WIDGET_RATE_GLOBAL));
    // Une saturation générale ne compte pas contre un réseau : rouvert, il a encore toute sa place.
    let half = limits::WIDGET_RATE_ADMITTED_WINDOW / 2;
    desk.clock.advance(half)?;
    for n in 0..5 {
        let ip = format!("10.80.0.{n}");
        assert_eq!(desk.submit(&desk.ready(400 + n, &ip, EMAIL).await?).await?.status, StatusCode::TOO_MANY_REQUESTS);
    }
    desk.clock.advance(half)?;
    for n in 0..limits::WIDGET_RATE_ADMITTED_PER_NETWORK {
        let ip = format!("10.80.0.{}", 10 + n / limits::WIDGET_RATE_PER_IP);
        assert_eq!(desk.submit(&desk.ready(500 + n, &ip, EMAIL).await?).await?.status, StatusCode::ACCEPTED, "{n}");
    }
    Ok(())
}

/// Le texte suit `Accept-Language`, jamais le cookie de langue d'un agent : ces adresses ne lisent aucun cookie.
#[tokio::test]
async fn ac_p3_t1d_no_cookie_is_read() -> R<()> {
    let desk = Desk::open(no_database()?)?;
    let ask = |cookie: Option<&'static str>| {
        let mut req = Request::post("/w/v1/conversations").header("x-waqf-client-ip", "192.0.2.1");
        req = req.header(header::ORIGIN, OWN).header(header::ACCEPT_LANGUAGE, "ar");
        if let Some(cookie) = cookie {
            req = req.header(header::COOKIE, cookie);
        }
        req.body(Body::from("{}"))
    };
    let plain = desk.send(ask(None)?).await?;
    assert_eq!(desk.send(ask(Some("__Host-waqf-lang=en"))?).await?.body, plain.body);
    Ok(())
}

/// Un corps envoyé goutte à goutte ne tient pas une requête ouverte : abandon à `WIDGET_REQUEST_TIMEOUT`.
#[tokio::test(start_paused = true)]
async fn ac_p3_t1d_slow_request_is_dropped() -> R<()> {
    let desk = Desk::open(no_database()?)?;
    let never = futures_util::stream::pending::<Result<Bytes, std::io::Error>>();
    let req = Request::post("/w/v1/conversations")
        .header("x-waqf-client-ip", "192.0.2.1")
        .header(header::ORIGIN, OWN)
        .body(Body::from_stream(never))?;
    let start = tokio::time::Instant::now();
    assert_eq!(desk.send(req).await?.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(start.elapsed(), limits::WIDGET_REQUEST_TIMEOUT);
    Ok(())
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nune image\navec des lignes";
const PDF: &[u8] = b"%PDF-1.7 un papier";

fn announcing(sending: &Sending, files: &[(&str, usize)]) -> Sending {
    let files: Vec<Value> = files.iter().map(|(name, size)| json!({"name": name, "size": size})).collect();
    with(sending, "files", files)
}

/// P3-T3d : les fichiers suivent la demande, bout à bout, et entrent avec elle ; une relance ne les range pas deux fois.
#[tokio::test]
async fn ac_p3_t3_files_come_with_the_request() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let blobs = Arc::new(Blobs::default());
    let desk = Desk::with_blobs(pool.clone(), Arc::clone(&blobs) as _)?;
    let sending = announcing(&desk.ready(1, "192.0.2.1", EMAIL).await?, &[("a.png", PNG.len()), ("b.pdf", PDF.len())]);
    let both = [PNG, PDF].concat();
    for _ in 0..2 {
        let got = desk.submit_with(&sending, &both).await?;
        assert_eq!(got.status, StatusCode::ACCEPTED, "{}", got.body);
        assert_eq!(got.body.as_object().ok_or("objet")?.len(), 2);
    }
    let names: Vec<String> =
        sqlx::query_scalar("SELECT filename FROM attachments ORDER BY id").fetch_all(&pool).await?;
    assert_eq!((requests(&pool).await?, names), (1, vec!["a.png".to_owned(), "b.pdf".to_owned()]));
    let mut kept = blobs.contents();
    kept.sort();
    assert_eq!(kept, [PDF.to_vec(), PNG.to_vec()]);
    Ok(())
}

/// Refus d'un fichier : expliqué, sans rien créer ni ranger. Le nombre, le poids et la preuve se jugent avant de lire un octet.
#[tokio::test]
async fn ac_p3_t3_refused_files_are_explained() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let blobs = Arc::new(Blobs::default());
    let desk = Desk::with_blobs(pool.clone(), Arc::clone(&blobs) as _)?;
    let good = desk.ready(1, "192.0.2.1", EMAIL).await?;
    let from = |n: usize, sending: Sending| Sending { ip: format!("192.0.2.{n}"), ..sending };
    let size = PNG.len();
    let one = [("a.png", size)];
    let max = limits::WIDGET_MAX_ATTACHMENTS_BYTES;
    // Jugés sur l'annonce : le contenu, absent, donnerait un autre refus.
    let early = [
        (announcing(&good, &[("a", 1); 4]), StatusCode::UNPROCESSABLE_ENTITY, "files_limit"),
        (announcing(&good, &[("a", max), ("b", 1)]), StatusCode::UNPROCESSABLE_ENTITY, "files_limit"),
        (announcing(&good, &[("a", 0)]), StatusCode::UNPROCESSABLE_ENTITY, "file"),
        (with(&announcing(&good, &one), "solution", "x"), StatusCode::BAD_REQUEST, "challenge"),
    ];
    for (n, (sending, status, code)) in early.into_iter().enumerate() {
        let got = desk.submit_with(&from(10 + n, sending), b"").await?;
        assert_eq!((got.status, got.code()), (status, Some(code)));
    }
    let long = [PNG, b"x"].concat();
    let cases: [(Sending, &[u8], StatusCode, &str); 5] = [
        (announcing(&good, &[("a.png", 3)]), b"MZ!", StatusCode::UNPROCESSABLE_ENTITY, "file"),
        (announcing(&good, &one), &PNG[1..], StatusCode::BAD_REQUEST, "refused"),
        (announcing(&good, &one), &long, StatusCode::BAD_REQUEST, "refused"),
        (good.clone(), PNG, StatusCode::BAD_REQUEST, "refused"),
        (with(&good, "files", json!([{"name": "a", "size": -1}])), PNG, StatusCode::BAD_REQUEST, "refused"),
    ];
    for (n, (sending, content, status, code)) in cases.into_iter().enumerate() {
        let got = desk.submit_with(&from(20 + n, sending), content).await?;
        assert_eq!((got.status, got.code()), (status, Some(code)), "{n}");
    }
    assert_eq!((requests(&pool).await?, blobs.contents().len()), (0, 0));
    // Sans stockage, ou stockage en panne : la personne n'est jamais laissée croire que ses fichiers sont partis.
    let damaging = Broken(Some(store::blobs::sha256(b"autre chose")));
    for without in [
        Desk::open(pool.clone())?,
        Desk::with_blobs(pool.clone(), Arc::new(Broken(None)))?,
        Desk::with_blobs(pool.clone(), Arc::new(damaging))?,
    ] {
        let got = without.submit_with(&announcing(&good, &one), PNG).await?;
        assert_eq!((got.status, requests(&pool).await?), (StatusCode::SERVICE_UNAVAILABLE, 0));
    }
    // Le même défi sert encore : aucun refus ne l'a consommé.
    let got = desk.submit_with(&announcing(&good, &one), PNG).await?;
    assert_eq!((got.status, requests(&pool).await?), (StatusCode::ACCEPTED, 1), "{}", got.body);
    Ok(())
}

/// Un envoi figé rend sa place ; un réseau n'en tient que `WIDGET_UPLOADS_PER_NETWORK`, et une demande sans fichier passe
/// toujours.
#[tokio::test]
async fn ac_p3_t3_stalled_uploads_are_bounded() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let desk = Arc::new(Desk::with_blobs(pool.clone(), Arc::new(Blobs::default()))?);
    let mut stuck = Vec::new();
    let one = [("a.png", PNG.len())];
    for n in 0..u32::try_from(limits::WIDGET_UPLOADS_PER_NETWORK)? {
        let sending = announcing(&desk.ready(n, "192.0.2.1", EMAIL).await?, &one);
        let mut line = Some(Bytes::from(format!("{}\n", sending.body)));
        let (started, start) = tokio::sync::oneshot::channel();
        let mut started = Some(started);
        // Le second morceau est demandé quand la lecture des fichiers a commencé, donc la place prise.
        let body = futures_util::stream::poll_fn(move |_| {
            let Some(line) = line.take() else {
                let _ = started.take().map(|started| started.send(()));
                return std::task::Poll::Pending;
            };
            std::task::Poll::Ready(Some(Ok::<_, std::io::Error>(line)))
        });
        let desk = Arc::clone(&desk);
        stuck.push(tokio::spawn(async move {
            desk.stream(&sending, Body::from_stream(body)).await.map(|got| got.status).map_err(|e| e.to_string())
        }));
        start.await?;
    }
    let late = announcing(&desk.ready(7, "192.0.2.2", EMAIL).await?, &one);
    let got = desk.submit_with(&late, PNG).await?;
    assert_eq!((got.status, got.code()), (StatusCode::TOO_MANY_REQUESTS, Some("files_busy")));
    let elsewhere = announcing(&desk.ready(8, "203.0.113.1", EMAIL).await?, &one);
    assert_eq!(desk.submit_with(&elsewhere, PNG).await?.status, StatusCode::ACCEPTED);
    assert_eq!(desk.submit(&desk.ready(9, "192.0.2.2", EMAIL).await?).await?.status, StatusCode::ACCEPTED);
    tokio::time::pause();
    let start = tokio::time::Instant::now();
    for stuck in stuck {
        assert_eq!(stuck.await??, StatusCode::SERVICE_UNAVAILABLE);
    }
    assert!(start.elapsed() <= limits::WIDGET_UPLOAD_STALL_MAX + Duration::from_secs(1), "{:?}", start.elapsed());
    tokio::time::resume();
    assert_eq!(desk.submit_with(&late, PNG).await?.status, StatusCode::ACCEPTED, "place rendue");
    Ok(())
}

/// Le volume du jour d'un réseau se compte aux demandes créées : au-delà, plus de fichiers, mais toujours des messages.
#[tokio::test]
async fn ac_p3_t3_daily_volume_refuses_files_only() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let desk = Desk::with_blobs(pool.clone(), Arc::new(Blobs::default()))?;
    let mut heavy = PDF.to_vec();
    heavy.resize(limits::WIDGET_MAX_ATTACHMENTS_BYTES, b' ');
    let mut last = None;
    for n in 0..=limits::WIDGET_FILES_MIB_PER_NETWORK / 10 {
        let sending = announcing(&desk.ready(n, "192.0.2.1", EMAIL).await?, &[("a.pdf", heavy.len())]);
        let whole = [sending.body.to_string().as_bytes(), b"\n", &heavy].concat();
        let got = desk.stream(&sending, Body::from(whole)).await?;
        last = Some((n, got.status, got.code().map(ToOwned::to_owned)));
        if got.status != StatusCode::ACCEPTED {
            break;
        }
    }
    let full = limits::WIDGET_FILES_MIB_PER_NETWORK / 10;
    assert_eq!(last, Some((full, StatusCode::TOO_MANY_REQUESTS, Some("files_busy".to_owned()))));
    assert_eq!(desk.submit(&desk.ready(20, "192.0.2.1", EMAIL).await?).await?.status, StatusCode::ACCEPTED);
    Ok(())
}

/// Un défi déjà utilisé ne fait pas recevoir de fichier : refusé avant (leur contenu, faux ici, donnerait un autre refus). Un
/// long envoi ne périme pas un défi admis à temps.
#[tokio::test]
async fn ac_p3_t3_proof_judged_before_the_files() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let desk = Desk::with_blobs(pool.clone(), Arc::new(Blobs::default()))?;
    let one = [("a.png", PNG.len())];
    let used = desk.ready(1, "192.0.2.1", EMAIL).await?;
    assert_eq!(desk.submit(&used).await?.status, StatusCode::ACCEPTED);
    let again = announcing(&Sending { key: Some(key(2)), ..used }, &one);
    let got = desk.submit_with(&again, b"faux").await?;
    assert_eq!((got.status, got.code()), (StatusCode::BAD_REQUEST, Some("challenge")));

    let slow = announcing(&desk.ready(3, "192.0.2.1", EMAIL).await?, &one);
    let mut parts = vec![Bytes::from(format!("{}\n", slow.body)), Bytes::from_static(PNG)].into_iter();
    let clock = Arc::clone(&desk.clock);
    // Le temps passe entre la demande et ses fichiers.
    let body = futures_util::stream::poll_fn(move |_| {
        let part = parts.next();
        if part.as_ref().is_some_and(|part| part == PNG) {
            let _ = clock.advance(limits::WIDGET_POW_VALIDITY);
        }
        std::task::Poll::Ready(part.map(Ok::<_, std::io::Error>))
    });
    assert_eq!(desk.stream(&slow, Body::from_stream(body)).await?.status, StatusCode::ACCEPTED);
    Ok(())
}

/// La demande tient sur une ligne d'au plus `WIDGET_BODY_MAX_BYTES`, borne comprise.
#[tokio::test]
async fn ac_p3_t3_request_line_is_bounded() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let desk = Desk::open(pool)?;
    let sending = desk.ready(1, "192.0.2.1", EMAIL).await?;
    let mut line = sending.body.to_string();
    line.push_str(&" ".repeat(limits::WIDGET_BODY_MAX_BYTES - line.len()));
    assert_eq!(desk.stream(&sending, Body::from(line)).await?.status, StatusCode::ACCEPTED);
    let long = "{".repeat(limits::WIDGET_BODY_MAX_BYTES + 1);
    assert_eq!(desk.stream(&sending, Body::from(long)).await?.code(), Some("message_too_long"));
    Ok(())
}

/// Après un refus, la suite de l'envoi est lue jusqu'au bout, pour que le navigateur reçoive la réponse ; mais ni sans fin, ni
/// au-delà du poids d'une demande.
#[tokio::test(start_paused = true)]
async fn ac_p3_t3_refused_upload_is_drained() -> R<()> {
    let desk = Desk::open(no_database()?)?;
    let bad = with(&desk.ready(1, "192.0.2.1", EMAIL).await?, "solution", "x");
    let piece = Bytes::from(vec![b'x'; 1 << 20]);
    let most = limits::WIDGET_MAX_ATTACHMENTS_BYTES / piece.len();
    for (sent, read) in [(3, 3), (100, most + 1)] {
        let left = Arc::new(Mutex::new(0_usize));
        let count = Arc::clone(&left);
        let line = Bytes::from(format!("{}\n", bad.body));
        let rest = std::iter::repeat_n(piece.clone(), sent).inspect(move |_| {
            if let Ok(mut count) = count.lock() {
                *count += 1;
            }
        });
        let body = futures_util::stream::iter(std::iter::once(line).chain(rest).map(Ok::<_, std::io::Error>));
        assert_eq!(desk.stream(&bad, Body::from_stream(body)).await?.code(), Some("challenge"));
        assert_eq!(left.lock().map(|count| *count).unwrap_or_default(), read);
    }
    let line = futures_util::stream::iter([Ok::<_, std::io::Error>(Bytes::from(format!("{}\n", bad.body)))]);
    let endless = futures_util::StreamExt::chain(line, futures_util::stream::pending());
    let start = tokio::time::Instant::now();
    assert_eq!(desk.stream(&bad, Body::from_stream(endless)).await?.code(), Some("challenge"));
    assert_eq!(start.elapsed(), limits::WIDGET_DRAIN_MAX);
    Ok(())
}

/// Un envoi goutte à goutte, jamais figé, s'arrête à `WIDGET_UPLOAD_MAX`.
#[tokio::test]
async fn ac_p3_t3_endless_upload_is_dropped() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let desk = Desk::with_blobs(pool.clone(), Arc::new(Blobs::default()))?;
    let max = limits::WIDGET_MAX_ATTACHMENTS_BYTES;
    let sending = announcing(&desk.ready(1, "192.0.2.1", EMAIL).await?, &[("a.png", max)]);
    let line = Bytes::from(format!("{}\n", sending.body));
    let drops = futures_util::stream::unfold((Some(line), false), |(line, paused)| async move {
        match line {
            Some(line) => Some((Ok::<_, std::io::Error>(line), (None, false))),
            None => {
                // Le temps s'accélère une fois la base interrogée.
                if !paused {
                    tokio::time::pause();
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
                Some((Ok(Bytes::from_static(b"x")), (None, true)))
            }
        }
    });
    let start = tokio::time::Instant::now();
    assert_eq!(desk.stream(&sending, Body::from_stream(drops)).await?.status, StatusCode::SERVICE_UNAVAILABLE);
    let spent = start.elapsed();
    tokio::time::resume();
    assert!(
        (limits::WIDGET_UPLOAD_MAX..limits::WIDGET_UPLOAD_MAX + Duration::from_secs(5)).contains(&spent),
        "{spent:?}"
    );
    assert_eq!(requests(&pool).await?, 0);
    Ok(())
}

/// Réglages : origines entières seulement, en nombre borné. Elles vont dans une CSP : ni joker, ni séparateur, que `Url` admet
/// dans un nom d'hôte.
#[test]
fn ac_p3_t1d_bad_origin_refused_at_startup() -> R<()> {
    let new = |origins: Vec<String>| ContactForm::origins(&origins);
    assert!(new(vec![]).is_ok());
    for bad in [
        "*",
        "www.example.org",
        "http://www.example.org",
        "https://www.example.org/page",
        "https://*.example.org",
        "https://a.example.org;script-src",
        "https://a,b",
    ] {
        let refused = new(vec![SITE.to_owned(), bad.to_owned()]).err().ok_or("admise")?;
        assert_eq!(refused, ContactFormError::Origin(2), "{bad}");
    }
    assert!(new(vec![SITE.to_owned(); limits::WIDGET_ORIGINS_MAX]).is_ok());
    let refused = new(vec![SITE.to_owned(); limits::WIDGET_ORIGINS_MAX + 1]).err().ok_or("admise")?;
    assert_eq!(refused, ContactFormError::TooManyOrigins);
    Ok(())
}

#[derive(Clone, Default)]
struct Journal(Arc<Mutex<String>>);

struct Text<'a>(&'a mut String);

impl tracing::field::Visit for Text<'_> {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        let _ = write!(self.0, "{}={value:?} ", field.name());
    }
}

impl tracing::Subscriber for Journal {
    fn enabled(&self, meta: &tracing::Metadata<'_>) -> bool {
        meta.target() == "sqlx::query" || *meta.level() <= tracing::Level::INFO
    }
    fn new_span(&self, span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        if let Ok(mut text) = self.0.lock() {
            span.record(&mut Text(&mut text));
        }
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        // Comme le journal de production : chaque requête SQL finie est comptée dans la ligne de la requête web.
        if event.metadata().target() == "sqlx::query" {
            store::tally::note_query(Duration::ZERO);
            return;
        }
        if let Ok(mut text) = self.0.lock() {
            event.record(&mut Text(&mut text));
            text.push('\n');
        }
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// Rien d'une demande au journal, acceptée ou en panne ; et rien n'y distingue une adresse déjà servie d'une neuve, pas même
/// le nombre de requêtes SQL.
#[tokio::test]
async fn ac_p3_t1d_nothing_of_the_request_is_logged() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let desk = Desk::open(pool)?;
    let journal = Journal::default();
    let _guard = tracing::subscriber::set_default(journal.clone());
    let mut lines = Vec::new();
    for n in 0..4 {
        let sending = desk.ready(n, "192.0.2.1", EMAIL).await?;
        journal.0.lock().map_err(|_| "verrou")?.clear();
        assert_eq!(desk.submit(&sending).await?.status, StatusCode::ACCEPTED);
        let text = journal.0.lock().map_err(|_| "verrou")?.clone();
        for secret in ["nadia", "mosquée", "192.0.2.1", key(n).as_str()] {
            assert!(!text.contains(secret), "{secret} dans : {text}");
        }
        assert!(text.contains("/w/v1/conversations"), "la ligne de la requête, par sa route");
        let line = text.lines().find(|line| line.contains("requete")).ok_or("ligne de la requête")?;
        let kept = line.split(' ').filter(|field| !field.starts_with("duration_ms=") && !field.starts_with("db_ms="));
        let line = kept.collect::<Vec<_>>().join(" ");
        assert!(line.contains("queries=") && !line.contains("queries=0"), "{line}");
        lines.push((text.lines().count(), line));
    }
    lines.dedup();
    assert_eq!(lines.len(), 1, "avec ou sans accusé, la même ligne : {lines:?}");
    let down = Desk::open(no_database()?)?;
    let sending = down.ready(0, "192.0.2.1", EMAIL).await?;
    assert_eq!(down.submit(&sending).await?.status, StatusCode::SERVICE_UNAVAILABLE);
    let text = journal.0.lock().map_err(|_| "verrou")?.clone();
    assert!(text.contains("envoi public non enregistré") && !text.contains("nadia"), "{text}");
    Ok(())
}

/// Une idée ne laisse au journal que la ligne de sa requête ; une panne se dit sans rien de l'envoi.
#[tokio::test]
async fn ac_p5_t16_nothing_of_an_idea_is_logged() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mark = testkit::bot::raw_listing(&pool).await?;
    let desk = Desk::open(pool)?;
    let journal = Journal::default();
    let _guard = tracing::subscriber::set_default(journal.clone());
    let down = Desk::open(no_database()?)?;
    for (n, desk, status) in [(1, &desk, StatusCode::ACCEPTED), (2, &down, StatusCode::SERVICE_UNAVAILABLE)] {
        let idea = desk.idea(n, "192.0.2.1", &mark).await?;
        journal.0.lock().map_err(|_| "verrou")?.clear();
        assert_eq!(desk.list(&idea).await?.status, status);
        let text = journal.0.lock().map_err(|_| "verrou")?.clone();
        for secret in ["Amina", "rappel", "192.0.2.1", key(n).as_str(), &mark] {
            assert!(!text.contains(secret), "{secret} dans : {text}");
        }
        assert!(text.contains("/w/v1/entries"), "{text}");
        assert_eq!(text.contains("envoi public non enregistré"), n == 2, "{text}");
    }
    Ok(())
}
