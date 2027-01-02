//! P1-T21f6 : captures d'écran d'une réponse type : envoyées et attachées depuis sa page, puis jointes à la réponse d'un agent
//! quand il l'insère dans une demande. Données et images inventées, domaines example.*.

use std::collections::HashMap;
use std::error::Error;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::Timestamp;
use domain::limits;
use domain::ports::{BlobError, BlobStore, RawSha256};
use futures_util::StreamExt as _;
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
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR-synthetique";
const FORM: &str = "application/x-www-form-urlencoded";

/// Stockage en mémoire, rangé par empreinte SHA-256 comme le vrai.
#[derive(Default)]
struct Blobs(Mutex<HashMap<[u8; 32], Vec<u8>>>);

impl BlobStore for Blobs {
    fn put(&self, raw: &[u8]) -> Result<RawSha256, BlobError> {
        let key = store::blobs::sha256(raw);
        self.0.lock().map_err(|_| BlobError::Unavailable)?.insert(*key.as_bytes(), raw.to_vec());
        Ok(key)
    }
    fn get(&self, key: RawSha256) -> Result<Option<Vec<u8>>, BlobError> {
        Ok(self.0.lock().map_err(|_| BlobError::Unavailable)?.get(key.as_bytes()).cloned())
    }
    fn delete(&self, key: RawSha256) -> Result<(), BlobError> {
        self.0.lock().map_err(|_| BlobError::Unavailable)?.remove(key.as_bytes());
        Ok(())
    }
}

fn app(pool: &PgPool, blobs: Option<Arc<Blobs>>) -> R<Router> {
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
    let blobs = blobs.map(|b| -> Arc<dyn BlobStore + Send + Sync> { b });
    Ok(web::router_with_blobs(settings, pool.clone(), clock, blobs)?)
}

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

/// Code, en-tête `HX-Redirect` et corps.
async fn post(
    app: &Router,
    uri: &str,
    who: &Agent,
    kind: &str,
    body: Vec<u8>,
) -> R<(StatusCode, Option<String>, String)> {
    let req = Request::post(uri)
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header("HX-CSRF", &who.token)
        .header(header::CONTENT_TYPE, kind);
    let res = app.clone().oneshot(req.body(Body::from(body))?).await?;
    let (status, to) =
        (res.status(), res.headers().get("HX-Redirect").and_then(|v| v.to_str().ok()).map(str::to_owned));
    Ok((status, to, String::from_utf8_lossy(&to_bytes(res.into_body(), 1 << 22).await?).into_owned()))
}

async fn send(app: &Router, id: &str, who: &Agent, content: &[u8]) -> R<(StatusCode, String)> {
    let (status, _, said) =
        post(app, &format!("/responses/{id}/images/new"), who, "application/octet-stream", content.to_vec()).await?;
    Ok((status, said))
}

async fn manage(app: &Router, id: &str, who: &Agent, pairs: &[(&str, &str)]) -> R<(StatusCode, String)> {
    let form = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(pairs).finish();
    let (status, _, html) = post(app, &format!("/responses/{id}/manage"), who, FORM, form.into_bytes()).await?;
    Ok((status, html))
}

/// Une réponse de portée `scope`, créée par `who` ; rend son identifiant.
async fn response(app: &Router, pool: &PgPool, who: &Agent, title: &str, scope: &str) -> R<String> {
    let form = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs([("title", title), ("scope", scope), ("body", "Ouvrez les réglages.")])
        .finish();
    assert_eq!(post(app, "/responses", who, FORM, form.into_bytes()).await?.0, StatusCode::OK);
    Ok(sqlx::query_scalar("SELECT id::text FROM responses WHERE title = $1").bind(title).fetch_one(pool).await?)
}

/// La copie que ferait le service `render`.
async fn settle(pool: &PgPool, png: &[u8]) -> R<()> {
    sqlx::query("UPDATE article_images SET state = 'ready', source = NULL, png = $1, width = 3, height = 2, settled_at = now() WHERE state = 'pending'")
        .bind(png)
        .execute(pool)
        .await?;
    Ok(())
}

/// Une capture envoyée, copiée en `png` et attachée sous le nom `name`.
async fn attached(app: &Router, pool: &PgPool, id: &str, who: &Agent, (name, png): (&str, &[u8])) -> R<String> {
    let (status, image) = send(app, id, who, b"GIF89a").await?;
    assert_eq!(status, StatusCode::CREATED);
    settle(pool, png).await?;
    let (status, html) = manage(app, id, who, &[("action", "image"), ("image", &image), ("name", name)]).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    Ok(image)
}

fn png(byte: u8) -> Vec<u8> {
    [PNG, &[byte]].concat()
}

/// AC-MACRO-12 : la page suit la copie, montre la capture attachée à qui lit la réponse, et la retire.
#[tokio::test]
async fn ac_p1_t21_capture_added_from_the_response_page() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, None)?;
    let aisha = signed_in(&app, &pool, "aisha@example.org", "agent").await?;
    let bilal = signed_in(&app, &pool, "bilal@example.org", "agent").await?;
    let id = response(&app, &pool, &aisha, "Réglages", "agents").await?;
    let page = format!("/responses/{id}");
    let html = get(&app, &page, &aisha).await?.1;
    assert!(html.contains("Ajouter une capture") && html.contains("/static/waqf-image.js"), "{html}");
    let theirs = get(&app, &page, &bilal).await?.1;
    assert!(!theirs.contains("captures-titre") && !theirs.contains("waqf-image.js"), "rien à voir, rien à ajouter");

    let (status, image) = send(&app, &id, &aisha, b"GIF89a").await?;
    assert_eq!(status, StatusCode::CREATED);
    let at = format!("{page}/images/{image}");
    assert_eq!(get(&app, &at, &aisha).await?.0, StatusCode::ACCEPTED);
    assert_eq!(get(&app, &at, &bilal).await?.0, StatusCode::NOT_FOUND, "l'envoi d'une autre personne");
    let attach = [("action", "image"), ("image", image.as_str()), ("name", "Écran réglages.jpg")];
    let (status, html) = manage(&app, &id, &aisha, &attach).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(html.contains("L&#39;envoi n&#39;a pas abouti") || html.contains("L'envoi n'a pas abouti"), "{html}");
    let copy = "UPDATE article_images SET state = 'refused', source = NULL, refusal = 'too_heavy', settled_at = now()";
    sqlx::query(copy).execute(&pool).await?;
    let refused = get(&app, &at, &aisha).await?;
    assert_eq!(refused, (StatusCode::UNPROCESSABLE_ENTITY, "too_heavy".to_owned()));

    let (_, image) = send(&app, &id, &aisha, b"GIF89a").await?;
    settle(&pool, PNG).await?;
    let at = format!("{page}/images/{image}");
    assert_eq!(get(&app, &at, &aisha).await?, (StatusCode::OK, String::new()), "prête, pas encore attachée");
    let attach = [("action", "image"), ("image", image.as_str()), ("name", "Écran réglages.jpg")];
    assert_eq!(manage(&app, &id, &aisha, &attach).await?.0, StatusCode::OK);
    for who in [&aisha, &bilal] {
        let html = get(&app, &page, who).await?.1;
        assert!(html.contains(&format!(r#"<img src="{at}""#)) && html.contains("Écran réglages.png"), "{html}");
        let req = Request::get(&at).header(header::COOKIE, &who.cookies).body(Body::empty())?;
        let res = app.clone().oneshot(req).await?;
        assert_eq!(res.headers().get(header::CONTENT_TYPE).ok_or("type")?, "image/png");
        assert_eq!(res.headers().get(header::CACHE_CONTROL).ok_or("cache")?, "no-store");
        // Morceau par morceau, comme le réseau : la fin n'est dite que quand ils sont partis (`help_media::picture`).
        let mut chunks = res.into_body().into_data_stream();
        let mut body = Vec::new();
        while let Some(chunk) = chunks.next().await {
            body.extend_from_slice(&chunk?);
        }
        assert_eq!(body, PNG);
    }
    let remove = [("action", "image-remove"), ("image", image.as_str())];
    assert_eq!(manage(&app, &id, &bilal, &remove).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(manage(&app, &id, &aisha, &remove).await?.0, StatusCode::OK);
    assert!(!get(&app, &page, &aisha).await?.1.contains("Écran réglages"));
    Ok(())
}

#[tokio::test]
async fn ac_p1_t21_capture_refused() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, None)?;
    let aisha = signed_in(&app, &pool, "aisha@example.org", "agent").await?;
    let bilal = signed_in(&app, &pool, "bilal@example.org", "agent").await?;
    let viewer = signed_in(&app, &pool, "vue@example.org", "viewer").await?;
    let id = response(&app, &pool, &aisha, "Réglages", "agents").await?;
    let unknown = "0190a8f0-0000-7000-8000-0000000000ff";
    for (to, who, content, expected) in [
        (id.as_str(), &bilal, &b"GIF89a"[..], StatusCode::FORBIDDEN),
        (&id, &viewer, b"GIF89a", StatusCode::NOT_FOUND),
        (unknown, &aisha, b"GIF89a", StatusCode::NOT_FOUND),
        ("x", &aisha, b"GIF89a", StatusCode::NOT_FOUND),
        (&id, &aisha, b"%PDF-1.7", StatusCode::UNSUPPORTED_MEDIA_TYPE),
        (&id, &aisha, &[0; limits::ARTICLE_IMAGE_MAX_BYTES + 1], StatusCode::PAYLOAD_TOO_LARGE),
    ] {
        assert_eq!(send(&app, to, who, content).await?.0, expected, "{to}");
    }
    for bad in ["x", unknown] {
        assert_eq!(get(&app, &format!("/responses/{id}/images/{bad}"), &aisha).await?.0, StatusCode::NOT_FOUND);
    }
    assert_eq!(manage(&app, &id, &aisha, &[("action", "image"), ("image", "x")]).await?.0, StatusCode::BAD_REQUEST);

    let half = [PNG, &vec![0; limits::REPLY_FILES_TOTAL_MAX_BYTES / 2]].concat();
    let first = attached(&app, &pool, &id, &aisha, ("1.png", &half)).await?;
    let (_, image) = send(&app, &id, &aisha, b"GIF89a").await?;
    settle(&pool, &half).await?;
    let (status, html) = manage(&app, &id, &aisha, &[("action", "image"), ("image", &image)]).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(html.contains("15 Mo en tout"), "{html}");
    let at = format!("/responses/{id}/images/{first}");
    assert_eq!(get(&app, &at, &viewer).await?.0, StatusCode::NOT_FOUND, "attachée, mais sans droit de lire la réponse");
    manage(&app, &id, &aisha, &[("action", "image-remove"), ("image", &first)]).await?;

    for n in 1..=3 {
        attached(&app, &pool, &id, &aisha, ("x.png", &png(n))).await?;
    }
    assert!(!get(&app, &format!("/responses/{id}"), &aisha).await?.1.contains("Ajouter une capture"));
    assert_eq!(send(&app, &id, &aisha, b"GIF89a").await?, (StatusCode::CONFLICT, "many".to_owned()));
    // P2-T58 : assez d'images pour cette personne ; l'écran a la phrase.
    let other = response(&app, &pool, &aisha, "Autre", "agents").await?;
    sqlx::query("UPDATE service_settings SET person_images = 10").execute(&pool).await?;
    sqlx::query(
        "INSERT INTO article_images (state, refusal, author_id, created_at, settled_at)
         SELECT 'refused', 'unreadable', (SELECT id FROM agents WHERE email = 'aisha@example.org'), now(), now()
         FROM generate_series(1, 10)",
    )
    .execute(&pool)
    .await?;
    assert_eq!(send(&app, &other, &aisha, b"GIF89a").await?, (StatusCode::CONFLICT, "person".to_owned()));
    assert!(get(&app, &format!("/responses/{other}"), &aisha).await?.1.contains("data-person='Vous avez atteint"));
    let (status, html) = manage(&app, &id, &aisha, &[("action", "image"), ("image", &image)]).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(html.contains("3 captures au plus"), "{html}");
    manage(&app, &id, &aisha, &[("action", "archive")]).await?;
    assert_eq!(send(&app, &id, &aisha, b"GIF89a").await?, (StatusCode::CONFLICT, "archived".to_owned()));
    Ok(())
}

/// AC-MACRO-13 : l'insertion annonce les captures ; chacune se joint une fois à la réponse de l'agent, qui la voit et la retire.
#[tokio::test]
async fn ac_p1_t21_capture_joined_to_the_reply() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, Some(Arc::new(Blobs::default())))?;
    let aisha = signed_in(&app, &pool, "aisha@example.org", "agent").await?;
    let bilal = signed_in(&app, &pool, "bilal@example.org", "agent").await?;
    let id = response(&app, &pool, &aisha, "Réglages", "agents").await?;
    let n = conversation(&pool).await?;
    let inserted = format!("/c/WS-{n}/responses/{id}");
    let read = async |who| {
        Ok::<_, Box<dyn Error>>(serde_json::from_str::<serde_json::Value>(&get(&app, &inserted, who).await?.1)?)
    };
    assert_eq!(read(&bilal).await?["images"], serde_json::json!([]));
    let image = attached(&app, &pool, &id, &aisha, ("écran.png", PNG)).await?;
    assert_eq!(read(&bilal).await?["images"], serde_json::json!([{ "id": image, "name": "écran.png" }]));

    let join = format!("{inserted}/images/{image}");
    let (status, _, file) = post(&app, &join, &bilal, FORM, Vec::new()).await?;
    assert_eq!(status, StatusCode::CREATED);
    let again = post(&app, &join, &bilal, FORM, Vec::new()).await?;
    assert_eq!((again.0, again.2.as_str()), (StatusCode::NO_CONTENT, ""), "déjà jointe");
    let list = format!("/c/WS-{n}/files");
    let html = get(&app, &list, &bilal).await?.1;
    assert!(html.contains(&format!("reply-file-{file}")) && html.contains("écran.png"), "{html}");
    assert!(!get(&app, &list, &aisha).await?.1.contains("écran.png"), "privée à qui répond");
    let kind: String = sqlx::query_scalar("SELECT sniffed_mime FROM reply_files").fetch_one(&pool).await?;
    assert_eq!(kind, "image/png");

    // Demandée par deux onglets au même moment : une seule fois quand même.
    assert_eq!(post(&app, &format!("{list}/{file}/remove"), &bilal, FORM, Vec::new()).await?.0, StatusCode::OK);
    let (one, two) =
        tokio::join!(post(&app, &join, &bilal, FORM, Vec::new()), post(&app, &join, &bilal, FORM, Vec::new()));
    let (one, two) = (one?, two?);
    let both = [one.0, two.0];
    assert!(both.contains(&StatusCode::CREATED) && both.contains(&StatusCode::NO_CONTENT), "{both:?}");
    let file = if one.0 == StatusCode::CREATED { one.2 } else { two.2 };

    // Retirée de la réponse type : ce qui est déjà joint reste.
    manage(&app, &id, &aisha, &[("action", "image-remove"), ("image", &image)]).await?;
    assert_eq!(post(&app, &join, &bilal, FORM, Vec::new()).await?.0, StatusCode::NOT_FOUND);
    assert!(get(&app, &list, &bilal).await?.1.contains("écran.png"));
    assert_eq!(post(&app, &format!("{list}/{file}/remove"), &bilal, FORM, Vec::new()).await?.0, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t21_capture_not_joined() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let without = app(&pool, None)?;
    let app = app(&pool, Some(Arc::new(Blobs::default())))?;
    let aisha = signed_in(&app, &pool, "aisha@example.org", "agent").await?;
    let viewer = signed_in(&app, &pool, "vue@example.org", "viewer").await?;
    let id = response(&app, &pool, &aisha, "Réglages", "agents").await?;
    let other = response(&app, &pool, &aisha, "Autre", "agents").await?;
    let n = conversation(&pool).await?;
    let image = attached(&app, &pool, &id, &aisha, ("écran.png", PNG)).await?;
    let join = format!("/c/WS-{n}/responses/{id}/images/{image}");
    for bad in [
        format!("/c/WS-{n}/responses/{other}/images/{image}"),
        format!("/c/WS-{n}/responses/{image}/images/{image}"),
        format!("/c/WS-{n}/responses/x/images/{image}"),
        format!("/c/WS-{n}/responses/{id}/images/x"),
        format!("/c/WS-999999/responses/{id}/images/{image}"),
    ] {
        assert_eq!(post(&app, &bad, &aisha, FORM, Vec::new()).await?.0, StatusCode::NOT_FOUND, "{bad}");
    }
    assert_eq!(post(&app, &join, &viewer, FORM, Vec::new()).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(post(&without, &join, &aisha, FORM, Vec::new()).await?.0, StatusCode::SERVICE_UNAVAILABLE);
    sqlx::query(
        "INSERT INTO reply_files (conversation_id, agent_id, blob_sha256, filename, sniffed_mime, size_bytes, created_at)
         SELECT c.id, a.id, sha256(i::text::bytea), 'x.png', 'image/png', 1, now()
         FROM conversations c, agents a, generate_series(1, 5) i WHERE a.email = 'aisha@example.org'",
    )
    .execute(&pool)
    .await?;
    assert_eq!(post(&app, &join, &aisha, FORM, Vec::new()).await?.0, StatusCode::CONFLICT, "déjà cinq fichiers");
    sqlx::query("DELETE FROM reply_files WHERE blob_sha256 NOT IN (sha256('1'), sha256('2'))").execute(&pool).await?;
    let room = i64::try_from(limits::REPLY_FILES_TOTAL_MAX_BYTES - PNG.len())? - 1;
    for (held, expected) in [(room + 1, StatusCode::CONFLICT), (room, StatusCode::CREATED)] {
        sqlx::query("UPDATE reply_files SET size_bytes = CASE blob_sha256 WHEN sha256('1') THEN 1 + $1 / 2 ELSE $1 - $1 / 2 END").bind(held).execute(&pool).await?;
        assert_eq!(post(&app, &join, &aisha, FORM, Vec::new()).await?.0, expected, "15 Mio en tout");
    }
    sqlx::query("DELETE FROM reply_files").execute(&pool).await?;
    manage(&app, &id, &aisha, &[("action", "archive")]).await?;
    assert_eq!(post(&app, &join, &aisha, FORM, Vec::new()).await?.0, StatusCode::NOT_FOUND, "archivée");
    Ok(())
}
