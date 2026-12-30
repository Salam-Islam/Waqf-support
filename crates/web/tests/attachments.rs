//! P1-T7c1 : les pièces jointes sous chaque message de la page d'une demande, et la copie reconstruite d'une image,
//! servie à un agent qui traite les demandes (D2), jamais à un observateur (D1 « sans les pièces jointes »).
//! Données inventées, domaines `example.*`, contenus synthétiques.

use std::collections::HashMap;
use std::error::Error;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use domain::ports::{BlobError, BlobStore, RawSha256};
use domain::{AgentId, Timestamp};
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
const DAY_US: i64 = 86_400_000_000;
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR-copie-synthetique";
const CSP: &str = "sandbox; default-src 'none'; frame-ancestors 'none'";

/// Stockage en mémoire : l'empreinte est choisie par le test.
#[derive(Default)]
struct Blobs(Mutex<HashMap<[u8; 32], Vec<u8>>>);

impl Blobs {
    fn with(entries: &[(u8, &[u8])]) -> Arc<Self> {
        let blobs = Self::default();
        if let Ok(mut map) = blobs.0.lock() {
            for (key, content) in entries {
                map.insert([*key; 32], content.to_vec());
            }
        }
        Arc::new(blobs)
    }
}

impl BlobStore for Blobs {
    fn put(&self, _: &[u8]) -> Result<RawSha256, BlobError> {
        Err(BlobError::Unavailable)
    }
    fn get(&self, key: RawSha256) -> Result<Option<Vec<u8>>, BlobError> {
        Ok(self.0.lock().map_err(|_| BlobError::Unavailable)?.get(key.as_bytes()).cloned())
    }
    fn delete(&self, _: RawSha256) -> Result<(), BlobError> {
        Err(BlobError::Unavailable)
    }
}

/// Stockage en panne : toute lecture échoue.
struct Broken;

impl BlobStore for Broken {
    fn put(&self, _: &[u8]) -> Result<RawSha256, BlobError> {
        Err(BlobError::Unavailable)
    }
    fn get(&self, _: RawSha256) -> Result<Option<Vec<u8>>, BlobError> {
        Err(BlobError::Unavailable)
    }
    fn delete(&self, _: RawSha256) -> Result<(), BlobError> {
        Err(BlobError::Unavailable)
    }
}

fn settings() -> R<Settings> {
    Ok(Settings {
        public_origin: PublicOrigin::parse(ORIGIN)?,
        client_ip: ClientIpSource::parse("proxy", &PublicOrigin::parse(ORIGIN)?)?,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: domain::response::AllowedLinks::default(),
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    })
}

fn app(pool: &PgPool, blobs: Option<Arc<Blobs>>) -> R<Router> {
    with_store(pool, blobs.map(|b| -> Arc<dyn BlobStore + Send + Sync> { b }))
}

fn with_store(pool: &PgPool, blobs: Option<Arc<dyn BlobStore + Send + Sync>>) -> R<Router> {
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router_with_blobs(settings()?, pool.clone(), clock, blobs)?)
}

async fn signed_in(pool: &PgPool, email: &str, role: &str) -> R<String> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, 'Aïcha', $2::agent_role) RETURNING id::text",
    )
    .bind(email)
    .bind(role)
    .fetch_one(pool)
    .await?;
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &hash, AgentId::parse(&id)?, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok(format!("__Host-sid={}", token.as_str()))
}

struct Got {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Got {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    fn header(&self, name: &str) -> &str {
        self.headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or_default()
    }
}

async fn get(app: &Router, uri: &str, cookie: Option<&str>) -> R<Got> {
    let mut req = Request::get(uri);
    if let Some(cookie) = cookie {
        req = req.header(header::COOKIE, cookie);
    }
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let (status, headers) = (res.status(), res.headers().clone());
    let body = to_bytes(res.into_body(), 1 << 22).await?.to_vec();
    Ok(Got { status, headers, body })
}

/// Une demande et un message reçu ; renvoie (numéro, identifiant du message).
async fn request(pool: &PgPool) -> R<(i64, String)> {
    let row: (i64, String) = sqlx::query_as(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
              v AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since)
                    SELECT c.id, 'email', 'Horaires', 'open', now() FROM c RETURNING id, number, contact_id),
              m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
                    SELECT v.id, 'inbound', v.contact_id, 'Voici la photo', to_timestamp($1::float8) FROM v RETURNING id)
         SELECT v.number, m.id::text FROM v, m",
    )
    .bind((NOW / 1_000_000 - 60) as f64)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

/// Une pièce jointe telle que les jobs l'auraient laissée ; renvoie son identifiant.
async fn file(pool: &PgPool, message: &str, name: &str, scan: &str, copy: Option<u8>, expires_days: i64) -> R<String> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO attachments (message_id, blob_sha256, filename, sniffed_mime, size_bytes, scan, rendered_sha256, expires_at)
         VALUES ($1::uuid, $2, $3, 'image/png', 2048, $4::scan_status, $5, 'epoch'::timestamptz + $6 * interval '1 microsecond')
         RETURNING id::text",
    )
    .bind(message)
    .bind(vec![9_u8; 32])
    .bind(name)
    .bind(scan)
    .bind(copy.map(|b| vec![b; 32]))
    .bind(NOW + expires_days * DAY_US)
    .fetch_one(pool)
    .await?;
    Ok(id)
}

/// Le message `id` de la page, de son `<article>` à sa fin.
fn article<'a>(page: &'a str, id: &str) -> R<&'a str> {
    let start = page.find(&format!("id=\"msg-{id}\"")).ok_or("message absent")?;
    let rest = page.get(start..).ok_or("découpe")?;
    Ok(rest.get(..rest.find("</article>").ok_or("fin absente")?).ok_or("découpe")?)
}

/// Sous le message : chaque pièce avec son nom et sa taille ; un lien et un aperçu seulement pour une copie visible ;
/// les autres disent pourquoi elles ne s'ouvrent pas.
#[tokio::test]
async fn ac_p1_t7_page_shows_files_under_each_message() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let cookie = signed_in(&pool, "agent@example.org", "agent").await?;
    let (number, m) = request(&pool).await?;
    let ok = file(&pool, &m, "facture-\u{202e}gpj.png", "clean", Some(1), 30).await?;
    let waiting = file(&pool, &m, "attente.png", "pending", None, 30).await?;
    let refused = file(&pool, &m, "programme.png", "rejected", None, 30).await?;
    let old = file(&pool, &m, "ancienne.png", "clean", Some(2), 0).await?;
    let app = app(&pool, Some(Blobs::with(&[(1, PNG)])))?;
    let page = get(&app, &format!("/c/WS-{number}"), Some(&cookie)).await?;
    assert_eq!(page.status, StatusCode::OK);
    let page = page.text();
    let message = article(&page, &m)?;
    let link = format!("href=\"/c/WS-{number}/a/{ok}\"");
    assert!(message.contains(&link), "{message}");
    assert!(message.contains(&format!("src=\"/c/WS-{number}/a/{ok}/thumb\"")), "l'aperçu demande la vignette");
    // Nom neutralisé (aucun caractère d'inversion du sens d'écriture) et isolé dans un `<bdi>`.
    assert!(message.contains("<bdi>facture-gpj.png</bdi>"), "{message}");
    assert!(!message.contains('\u{202e}'));
    assert!(message.contains("2 Ko"), "taille");
    for (id, name, said) in [
        (&waiting, "attente.png", "Aperçu pas encore disponible"),
        (&refused, "programme.png", "Ne peut pas être affichée"),
        (&old, "ancienne.png", "Pièce jointe expirée"),
    ] {
        assert!(message.contains(&format!("<bdi>{name}</bdi>")), "{name}");
        assert!(message.contains(said), "{said}");
        assert!(!message.contains(&format!("/a/{id}")), "{name} sans lien");
    }
    // P1-T7b3 : d'un PDF, seule la première page est montrée, et l'écran le dit.
    assert!(!message.contains("Première page"), "une image est montrée en entier");
    sqlx::query("UPDATE attachments SET sniffed_mime = 'application/pdf' WHERE id = $1::uuid")
        .bind(&ok)
        .execute(&pool)
        .await?;
    let page = get(&app, &format!("/c/WS-{number}"), Some(&cookie)).await?.text();
    let message = article(&page, &m)?;
    assert!(message.contains(&link) && message.contains("Première page seulement, peut-être incomplète"), "{message}");
    // Ordre d'arrivée.
    let at = |s: &str| message.find(s).unwrap_or(usize::MAX);
    assert!(at("facture") < at("attente.png") && at("attente.png") < at("programme.png"));
    Ok(())
}

/// Un message sans pièce jointe n'a pas de liste vide ; la page en arabe traduit les mentions.
#[tokio::test]
async fn ac_p1_t7_files_translated_and_absent_without_files() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let cookie = signed_in(&pool, "agent@example.org", "agent").await?;
    let (number, m) = request(&pool).await?;
    let app = app(&pool, Some(Blobs::with(&[])))?;
    let page = get(&app, &format!("/c/WS-{number}"), Some(&cookie)).await?.text();
    assert!(!article(&page, &m)?.contains("class=\"pj\""));
    file(&pool, &m, "ancienne.png", "clean", None, -3).await?;
    let req = Request::get(format!("/c/WS-{number}"))
        .header(header::COOKIE, &cookie)
        .header(header::ACCEPT_LANGUAGE, "ar")
        .body(Body::empty())?;
    let res = app.clone().oneshot(req).await?;
    let page = String::from_utf8_lossy(&to_bytes(res.into_body(), 1 << 22).await?).into_owned();
    let message = article(&page, &m)?;
    assert!(message.contains("class=\"pj\""));
    assert!(!message.contains("Pièce jointe expirée"));
    assert!(message.contains("انتهت صلاحية المرفق"));
    assert!(message.contains("<bdi>ancienne.png</bdi>"));
    Ok(())
}

/// D1 : l'observateur lit la demande sans ses pièces jointes, ni noms ni liens.
#[tokio::test]
async fn ac_p1_t7_viewer_page_has_no_files() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let cookie = signed_in(&pool, "obs@example.org", "viewer").await?;
    let (number, m) = request(&pool).await?;
    let ok = file(&pool, &m, "photo.png", "clean", Some(1), 30).await?;
    let app = app(&pool, Some(Blobs::with(&[(1, PNG)])))?;
    let page = get(&app, &format!("/c/WS-{number}"), Some(&cookie)).await?;
    assert_eq!(page.status, StatusCode::OK);
    let page = page.text();
    assert!(page.contains("Voici la photo"));
    assert!(!page.contains("photo.png") && !page.contains(&ok) && !page.contains("class=\"pj\""));
    Ok(())
}

/// AC-RBAC-2-2 : un observateur qui demande une pièce jointe reçoit 403.
#[tokio::test]
async fn ac_p5_t14_viewer_attachment_forbidden() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let cookie = signed_in(&pool, "obs@example.org", "viewer").await?;
    let (number, m) = request(&pool).await?;
    let ok = file(&pool, &m, "photo.png", "clean", Some(1), 30).await?;
    let app = app(&pool, Some(Blobs::with(&[(1, PNG)])))?;
    let got = get(&app, &format!("/c/WS-{number}/a/{ok}"), Some(&cookie)).await?;
    assert_eq!(got.status, StatusCode::FORBIDDEN);
    assert!(!got.body.windows(4).any(|w| w == b"\x89PNG"));
    Ok(())
}

/// La copie reconstruite, servie comme une image enfermée : type exact, `nosniff`, CSP `sandbox`, jamais en cache.
#[tokio::test]
async fn ac_p1_t7_copy_served_as_sandboxed_png() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let cookie = signed_in(&pool, "agent@example.org", "agent").await?;
    let (number, m) = request(&pool).await?;
    let ok = file(&pool, &m, "photo.png", "clean", Some(1), 30).await?;
    let app = app(&pool, Some(Blobs::with(&[(1, PNG), (9, b"original jamais servi")])))?;
    let got = get(&app, &format!("/c/WS-{number}/a/{ok}"), Some(&cookie)).await?;
    assert_eq!(got.status, StatusCode::OK);
    assert_eq!(got.body, PNG);
    assert_eq!(got.header("content-type"), "image/png");
    assert_eq!(got.header("x-content-type-options"), "nosniff");
    assert_eq!(got.header("content-security-policy"), CSP);
    assert_eq!(got.header("cache-control"), "no-store");
    assert_eq!(got.header("content-disposition"), "inline");
    assert_eq!(got.header("referrer-policy"), "no-referrer");
    // Les autres en-têtes de sécurité restent posés.
    assert!(got.header("strict-transport-security").starts_with("max-age="));
    assert_eq!(got.header("cross-origin-resource-policy"), "same-site");
    Ok(())
}

const JPEG: &[u8] = b"\xFF\xD8\xFF\xE0-vignette-synthetique";

async fn set_thumbnail(pool: &PgPool, id: &str, content: &[u8]) -> R<()> {
    sqlx::query("UPDATE attachments SET thumbnail = $2 WHERE id = $1::uuid")
        .bind(id)
        .bind(content)
        .execute(pool)
        .await?;
    Ok(())
}

/// Audit du 22 déc. 2026 (R3) : l'aperçu envoie la vignette JPEG, enfermée comme la copie, sans lire le stockage. Sans
/// vignette (image copiée avant), ou si elle n'est pas un JPEG, il envoie la copie.
#[tokio::test]
async fn ac_p1_t7_preview_serves_the_thumbnail() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let cookie = signed_in(&pool, "agent@example.org", "agent").await?;
    let (number, m) = request(&pool).await?;
    let ok = file(&pool, &m, "photo.png", "clean", Some(1), 30).await?;
    let uri = format!("/c/WS-{number}/a/{ok}/thumb");
    let app = app(&pool, Some(Blobs::with(&[(1, PNG)])))?;
    let before = get(&app, &uri, Some(&cookie)).await?;
    assert_eq!(
        (before.status, before.header("content-type"), before.body.as_slice()),
        (StatusCode::OK, "image/png", PNG)
    );
    set_thumbnail(&pool, &ok, b"<script>alert(1)</script>").await?;
    let wrong = get(&app, &uri, Some(&cookie)).await?;
    assert_eq!((wrong.header("content-type"), wrong.body.as_slice()), ("image/png", PNG));
    set_thumbnail(&pool, &ok, JPEG).await?;
    let broken = with_store(&pool, Some(Arc::new(Broken)))?;
    for app in [&app, &broken] {
        let got = get(app, &uri, Some(&cookie)).await?;
        assert_eq!((got.status, got.body.as_slice()), (StatusCode::OK, JPEG));
        assert_eq!(got.header("content-type"), "image/jpeg");
        assert_eq!(got.header("x-content-type-options"), "nosniff");
        assert_eq!(got.header("content-security-policy"), CSP);
        assert_eq!(got.header("cache-control"), "no-store");
        assert_eq!(got.header("content-disposition"), "inline");
        assert_eq!(got.header("referrer-policy"), "no-referrer");
    }
    // Le lien, lui, ouvre toujours la copie entière.
    assert_eq!(get(&app, &format!("/c/WS-{number}/a/{ok}"), Some(&cookie)).await?.body, PNG);
    Ok(())
}

/// Mêmes refus que la copie : observateur 403, sans session la connexion, autre demande, expirée ou illisible 404.
#[tokio::test]
async fn ac_p1_t7_preview_refused_like_the_copy() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let cookie = signed_in(&pool, "agent@example.org", "agent").await?;
    let viewer = signed_in(&pool, "obs@example.org", "viewer").await?;
    let (number, m) = request(&pool).await?;
    let (other, _) = request(&pool).await?;
    let ok = file(&pool, &m, "photo.png", "clean", Some(1), 30).await?;
    let old = file(&pool, &m, "ancienne.png", "clean", Some(1), 0).await?;
    let unreadable = file(&pool, &m, "illisible.png", "error", Some(1), 30).await?;
    for id in [&ok, &old, &unreadable] {
        set_thumbnail(&pool, id, JPEG).await?;
    }
    let app = app(&pool, Some(Blobs::with(&[(1, PNG)])))?;
    let uri = format!("/c/WS-{number}/a/{ok}/thumb");
    assert_eq!(get(&app, &uri, Some(&viewer)).await?.status, StatusCode::FORBIDDEN);
    assert_eq!(get(&app, &uri, None).await?.status, StatusCode::SEE_OTHER);
    for uri in [
        format!("/c/WS-{other}/a/{ok}/thumb"),
        format!("/c/WS-{number}/a/{old}/thumb"),
        format!("/c/WS-{number}/a/{unreadable}/thumb"),
        format!("/c/WS-{number}/a/pas-un-identifiant/thumb"),
        format!("/c/XX-{number}/a/{ok}/thumb"),
    ] {
        assert_eq!(get(&app, &uri, Some(&cookie)).await?.status, StatusCode::NOT_FOUND, "{uri}");
    }
    Ok(())
}

/// Tout autre cas : connexion exigée, sinon 404 sans rien dire (pièce d'une autre demande, pas encore saine, sans copie,
/// expirée, identifiant illisible, contenu absent ou qui n'est pas un PNG, stockage non branché).
#[tokio::test]
async fn ac_p1_t7_copy_refused_otherwise() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let cookie = signed_in(&pool, "agent@example.org", "agent").await?;
    let (number, m) = request(&pool).await?;
    let (other, _) = request(&pool).await?;
    let ok = file(&pool, &m, "photo.png", "clean", Some(1), 30).await?;
    let pending = file(&pool, &m, "attente.png", "pending", None, 30).await?;
    let old = file(&pool, &m, "ancienne.png", "clean", Some(1), 0).await?;
    let missing = file(&pool, &m, "perdue.png", "clean", Some(3), 30).await?;
    let fake = file(&pool, &m, "fausse.png", "clean", Some(4), 30).await?;
    let blobs = Blobs::with(&[(1, PNG), (4, b"<script>alert(1)</script>")]);
    let served = app(&pool, Some(blobs.clone()))?;
    let anonymous = get(&served, &format!("/c/WS-{number}/a/{ok}"), None).await?;
    assert_eq!(
        (anonymous.status, anonymous.header("location")),
        (StatusCode::SEE_OTHER, format!("/login?next=%2Fc%2FWS-{number}%2Fa%2F{ok}").as_str())
    );
    for uri in [
        format!("/c/WS-{other}/a/{ok}"),
        format!("/c/WS-{number}/a/{pending}"),
        format!("/c/WS-{number}/a/{old}"),
        format!("/c/WS-{number}/a/{missing}"),
        format!("/c/WS-{number}/a/{fake}"),
        format!("/c/WS-{number}/a/pas-un-identifiant"),
        format!("/c/XX-{number}/a/{ok}"),
    ] {
        let got = get(&served, &uri, Some(&cookie)).await?;
        assert_eq!(got.status, StatusCode::NOT_FOUND, "{uri}");
        assert!(!got.text().contains("script"), "{uri}");
    }
    let unplugged = app(&pool, None)?;
    assert_eq!(get(&unplugged, &format!("/c/WS-{number}/a/{ok}"), Some(&cookie)).await?.status, StatusCode::NOT_FOUND);
    // Sans stockage branché, la page liste la pièce sans lien mort.
    let page = get(&unplugged, &format!("/c/WS-{number}"), Some(&cookie)).await?.text();
    let message = article(&page, &m)?;
    assert!(message.contains("<bdi>photo.png</bdi>") && message.contains("Aperçu pas encore disponible"));
    assert!(!message.contains(&format!("/a/{ok}")));
    // Stockage en panne : erreur du serveur, pas « introuvable ».
    let broken = with_store(&pool, Some(Arc::new(Broken)))?;
    let got = get(&broken, &format!("/c/WS-{number}/a/{ok}"), Some(&cookie)).await?;
    assert_eq!(got.status, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}

/// Trop de pièces pour une page : la page le dit.
#[tokio::test]
async fn ac_p1_t7_page_says_when_files_are_cut() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let cookie = signed_in(&pool, "agent@example.org", "agent").await?;
    let (number, m) = request(&pool).await?;
    let app = app(&pool, Some(Blobs::with(&[])))?;
    let said = "Trop de pièces jointes : celles des messages les plus anciens ne sont pas listées.";
    assert!(!get(&app, &format!("/c/WS-{number}"), Some(&cookie)).await?.text().contains(said));
    sqlx::query(
        "INSERT INTO attachments (message_id, blob_sha256, filename, sniffed_mime, size_bytes, scan, expires_at)
         SELECT $1::uuid, decode(repeat('07', 32), 'hex'), 'f' || g || '.png', 'image/png', 1, 'pending', now() + interval '1 day'
         FROM generate_series(1, $2) g",
    )
    .bind(&m)
    .bind(i32::try_from(domain::limits::ATTACHMENTS_SHOWN_MAX + 1)?)
    .execute(&pool)
    .await?;
    assert!(get(&app, &format!("/c/WS-{number}"), Some(&cookie)).await?.text().contains(said));
    Ok(())
}

/// P1-T7d3 : une réponse envoyée par l'agent `agent` sur la demande du message `of`, avec un fichier joint parti avec
/// elle (nom `name`, 4 Kio) ; renvoie (identifiant de la réponse, identifiant du fichier).
async fn sent_reply(pool: &PgPool, of: &str, name: &str) -> R<(String, String)> {
    let row: (String, String) = sqlx::query_as(
        "WITH a AS (INSERT INTO agents (email, display_name, role)
                    VALUES ('auteur-' || gen_random_uuid() || '@example.org', 'Yusuf', 'agent') RETURNING id),
              r AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery, created_at)
                    SELECT m.conversation_id, 'public_reply', a.id, 'Voici le plan', 'sent', to_timestamp($3::float8)
                      FROM messages m, a WHERE m.id = $1::uuid RETURNING id, conversation_id, author_agent_id),
              f AS (INSERT INTO reply_files (conversation_id, agent_id, message_id, blob_sha256, filename, sniffed_mime,
                                             size_bytes, created_at)
                    SELECT conversation_id, author_agent_id, id, decode(repeat('0a', 32), 'hex'), $2, 'application/pdf',
                           4096, now() FROM r RETURNING id)
         SELECT r.id::text, f.id::text FROM r, f",
    )
    .bind(of)
    .bind(name)
    .bind((NOW / 1_000_000 - 30) as f64)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

/// P1-T7d3 : sous la réponse envoyée, chaque fichier parti avec elle en pastille (nom neutralisé dans un `<bdi>`,
/// taille), sans aperçu ni lien ni mention d'état : nos propres fichiers ne se téléchargent pas (pas d'antivirus,
/// F-MAIL-IN-8). En arabe aussi.
#[tokio::test]
async fn ac_p1_t7_sent_files_shown_under_reply() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let cookie = signed_in(&pool, "agent@example.org", "agent").await?;
    let (number, m) = request(&pool).await?;
    let (answer, sent) = sent_reply(&pool, &m, "plan-\u{202e}fdp.pdf").await?;
    let app = app(&pool, Some(Blobs::with(&[(10, b"%PDF-1.7 synthetique")])))?;
    let page = get(&app, &format!("/c/WS-{number}"), Some(&cookie)).await?;
    assert_eq!(page.status, StatusCode::OK);
    let page = page.text();
    assert!(!article(&page, &m)?.contains("class=\"pj\""), "rien sous le message reçu");
    // Aucun téléchargement d'un fichier envoyé (pas d'antivirus, F-MAIL-IN-8), même avec son contenu rangé.
    let served = get(&app, &format!("/c/WS-{number}/a/{sent}"), Some(&cookie)).await?;
    assert_eq!(served.status, StatusCode::NOT_FOUND);
    let reply = article(&page, &answer)?;
    let start = reply.find("<ul class=\"pj\"").ok_or("pastilles absentes")?;
    let reply = reply.get(start..).ok_or("découpe")?;
    let reply = reply.get(..reply.find("</ul>").ok_or("fin absente")?).ok_or("découpe")?;
    assert!(reply.contains(&format!("<li id=\"pj-{sent}\"><bdi>plan-fdp.pdf</bdi>")), "{reply}");
    assert!(!reply.contains('\u{202e}'));
    assert!(reply.contains("4 Ko"), "taille : {reply}");
    assert!(!reply.contains("/a/") && !reply.contains("<img") && !reply.contains("<a "), "ni lien ni aperçu : {reply}");
    assert!(!reply.contains("pj-etat"), "aucune mention d'état : {reply}");
    let req = Request::get(format!("/c/WS-{number}"))
        .header(header::COOKIE, &cookie)
        .header(header::ACCEPT_LANGUAGE, "ar")
        .body(Body::empty())?;
    let res = app.clone().oneshot(req).await?;
    let page = String::from_utf8_lossy(&to_bytes(res.into_body(), 1 << 22).await?).into_owned();
    let reply = article(&page, &answer)?;
    assert!(reply.contains("<bdi>plan-fdp.pdf</bdi>") && reply.contains("4 ك.ب"), "{reply}");
    Ok(())
}

/// P1-T7d3, règle de T7c1 (D1) : l'observateur ne voit pas non plus les fichiers envoyés, ni noms ni pastilles.
#[tokio::test]
async fn ac_p1_t7_viewer_page_has_no_sent_files() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let cookie = signed_in(&pool, "obs@example.org", "viewer").await?;
    let (number, m) = request(&pool).await?;
    let (answer, sent) = sent_reply(&pool, &m, "plan.pdf").await?;
    let app = app(&pool, Some(Blobs::with(&[])))?;
    let page = get(&app, &format!("/c/WS-{number}"), Some(&cookie)).await?;
    assert_eq!(page.status, StatusCode::OK);
    let page = page.text();
    assert!(article(&page, &answer)?.contains("Voici le plan"));
    assert!(!page.contains("plan.pdf") && !page.contains(&sent) && !page.contains("class=\"pj\""));
    Ok(())
}

/// P1-T23 : l'image montrée sous le message remplace la marque que Gmail écrit dans le texte ; un message fait d'une seule
/// image n'a pas de bulle vide. Un observateur, qui ne voit aucun fichier, garde la marque.
#[tokio::test]
async fn ac_p1_t23_shown_image_replaces_its_mark() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let agent = signed_in(&pool, "agent@example.org", "agent").await?;
    let viewer = signed_in(&pool, "obs@example.org", "viewer").await?;
    let (number, m) = request(&pool).await?;
    let write = |text: &'static str| {
        sqlx::query("UPDATE messages SET body_text = $2 WHERE id = $1::uuid").bind(m.clone()).bind(text).execute(&pool)
    };
    write("Voici [image: photo.png]\n[image: logo.png]").await?;
    file(&pool, &m, "photo.png", "clean", Some(1), 30).await?;
    let app = app(&pool, Some(Blobs::with(&[(1, PNG)])))?;
    let uri = format!("/c/WS-{number}");
    let page = get(&app, &uri, Some(&agent)).await?.text();
    let message = article(&page, &m)?;
    assert!(!message.contains("[image: photo.png]") && message.contains("[image: logo.png]"), "{message}");
    // La liste à côté nomme l'image, sans la marque.
    assert!(page.contains("Voici photo.png logo.png"), "{page}");
    write("[image: photo.png]").await?;
    let page = get(&app, &uri, Some(&agent)).await?.text();
    let message = article(&page, &m)?;
    assert!(!message.contains("class=\"bubble\"") && message.contains("<bdi>photo.png</bdi>"), "{message}");
    let page = get(&app, &uri, Some(&viewer)).await?.text();
    assert!(article(&page, &m)?.contains("[image: photo.png]"));
    // Un email sans texte le dit, même avec un fichier : son contenu est dans la version HTML.
    write(" ").await?;
    let page = get(&app, &uri, Some(&agent)).await?.text();
    assert!(article(&page, &m)?.contains("class=\"bubble\""));
    // Ce qu'un agent a écrit reste tel quel.
    write("Le code [image: photo.png]").await?;
    sqlx::query(
        "UPDATE messages SET kind = 'internal_note', author_contact_id = NULL, author_agent_id = (SELECT id FROM agents LIMIT 1)
         WHERE id = $1::uuid",
    )
    .bind(&m)
    .execute(&pool)
    .await?;
    let page = get(&app, &uri, Some(&agent)).await?.text();
    assert!(article(&page, &m)?.contains("Le code [image: photo.png]"));
    Ok(())
}

fn with_antivirus(pool: &PgPool, blobs: Option<Arc<dyn BlobStore + Send + Sync>>) -> R<Router> {
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    let options = web::Options { blobs, antivirus: web::Installed::Yes, ..web::Options::default() };
    Ok(web::router_with_options(settings()?, pool.clone(), clock, options)?)
}

async fn judged(pool: &PgPool, id: &str, status: &str) -> R<()> {
    let sql = "UPDATE attachments SET antivirus = $2::antivirus_status WHERE id = $1::uuid";
    sqlx::query(sql).bind(id).bind(status).execute(pool).await?;
    Ok(())
}

async fn downloads(pool: &PgPool) -> R<Vec<(Option<String>, Option<String>, String)>> {
    let sql =
        "SELECT actor_id::text, target, details::text FROM audit.audit_log WHERE action = 'attachment.downloaded'";
    Ok(sqlx::query_as(sql).fetch_all(pool).await?)
}

/// P1-T7c2 : sous chaque pièce, l'original se télécharge s'il est sain, sinon la page dit où en est le contrôle. Un virus
/// ferme tout. Sans antivirus installé, rien de tout cela n'apparaît.
#[tokio::test]
async fn ac_p1_t7_page_offers_the_original_when_clean() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let cookie = signed_in(&pool, "agent@example.org", "agent").await?;
    let (number, m) = request(&pool).await?;
    let mut ids = Vec::new();
    for (name, scan, copy, status) in [
        ("saine.png", "clean", Some(1), Some("clean")),
        ("attente.pdf", "pending", None, None),
        ("virus.png", "clean", Some(1), Some("infected")),
        ("illisible.png", "clean", Some(1), Some("error")),
        ("programme.exe", "rejected", None, None),
    ] {
        let id = file(&pool, &m, name, scan, copy, 30).await?;
        if let Some(status) = status {
            judged(&pool, &id, status).await?;
        }
        ids.push(id);
    }
    let blobs = Blobs::with(&[(1, PNG)]);
    let guarded = with_antivirus(&pool, Some(blobs.clone()))?;
    let uri = format!("/c/WS-{number}");
    let page = get(&guarded, &uri, Some(&cookie)).await?.text();
    let chips: Vec<&str> = ids
        .iter()
        .map(|id| {
            let from = page.find(&format!("id=\"pj-{id}\"")).and_then(|at| page.get(at..)).unwrap_or_default();
            from.split("</li>").next().unwrap_or_default()
        })
        .collect();
    let [clean, waiting, infected, failed, refused] = chips.as_slice() else { return Err("cinq pièces".into()) };
    let link = |id: &str| format!("href=\"/c/WS-{number}/a/{id}/original\" download>Télécharger l'original");
    assert!(clean.contains(&link(&ids[0]).replace('\'', "&#39;")) || clean.contains(&link(&ids[0])), "{clean}");
    assert!(clean.contains("<span class=\"visually-hidden\"> <bdi>saine.png</bdi></span>"), "{clean}");
    assert!(waiting.contains("Contrôle antivirus en cours") && !waiting.contains("/original"), "{waiting}");
    assert!(infected.contains("Bloquée par l") && !infected.contains("/a/"), "{infected}");
    assert!(!infected.contains("Contrôle") && !infected.contains("Non contrôlée"), "{infected}");
    assert!(failed.contains("Non contrôlée") && failed.contains("/thumb") && !failed.contains("/original"), "{failed}");
    assert!(refused.contains("Ne peut pas être affichée") && !refused.contains("Contrôle"), "{refused}");
    // Ni antivirus, ni stockage : aucune mention, aucun lien ; le virus déjà trouvé reste fermé.
    for app in [app(&pool, Some(blobs))?, with_antivirus(&pool, None)?] {
        let page = get(&app, &uri, Some(&cookie)).await?.text();
        assert!(!page.contains("/original") && !page.contains("Contrôle antivirus") && !page.contains("Non contrôlée"));
        assert!(page.contains("Bloquée par l"));
    }
    Ok(())
}

/// P1-T7c2, SECURITY §6 : l'original part tel quel, toujours enregistré et jamais affiché, sous son nom ; le geste est au
/// journal d'audit, sans le nom du fichier.
#[tokio::test]
async fn ac_p1_t7_original_downloaded_and_audited() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let cookie = signed_in(&pool, "agent@example.org", "agent").await?;
    let (number, m) = request(&pool).await?;
    let id = file(&pool, &m, "écran (1).html", "error", None, 30).await?;
    judged(&pool, &id, "clean").await?;
    let page = b"<script>alert(1)</script>";
    let app = with_antivirus(&pool, Some(Blobs::with(&[(9, page)])))?;
    let got = get(&app, &format!("/c/WS-{number}/a/{id}/original"), Some(&cookie)).await?;
    assert_eq!((got.status, got.body.as_slice()), (StatusCode::OK, &page[..]));
    assert_eq!(got.header("content-type"), "application/octet-stream");
    let name = "attachment; filename=\"_cran__1_.html\"; filename*=UTF-8''%C3%A9cran%20%281%29.html";
    assert_eq!(got.header("content-disposition"), name);
    assert_eq!(got.header("content-security-policy"), CSP);
    assert_eq!(got.header("x-content-type-options"), "nosniff");
    assert_eq!(got.header("cache-control"), "no-store");
    assert_eq!(got.header("referrer-policy"), "no-referrer");
    let agent: String = sqlx::query_scalar("SELECT id::text FROM agents").fetch_one(&pool).await?;
    assert_eq!(downloads(&pool).await?, [(Some(agent), Some(format!("attachment:{id}")), "{}".to_owned())]);
    Ok(())
}

/// P1-T7c2 : tout le reste est refusé, sans ligne d'audit : pas d'antivirus installé, avis absent, virus, autre demande,
/// observateur, personne. Sans ligne d'audit possible, rien ne part.
#[tokio::test]
async fn ac_p1_t7_original_refused_otherwise() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let cookie = signed_in(&pool, "agent@example.org", "agent").await?;
    let viewer = signed_in(&pool, "viewer@example.org", "viewer").await?;
    let (number, m) = request(&pool).await?;
    let (other, _) = request(&pool).await?;
    let clean = file(&pool, &m, "a.png", "clean", Some(1), 30).await?;
    judged(&pool, &clean, "clean").await?;
    let waiting = file(&pool, &m, "b.png", "clean", Some(1), 30).await?;
    let infected = file(&pool, &m, "c.png", "clean", Some(1), 30).await?;
    judged(&pool, &infected, "infected").await?;
    let blobs = Blobs::with(&[(1, PNG), (9, PNG)]);
    let guarded = with_antivirus(&pool, Some(blobs.clone()))?;
    let uri = |number: i64, id: &str| format!("/c/WS-{number}/a/{id}/original");
    let status = async |app: &Router, uri: String, cookie: Option<&str>| {
        Ok::<_, Box<dyn Error>>(get(app, &uri, cookie).await?.status)
    };
    for refused in [
        uri(number, &waiting),
        uri(number, &infected),
        uri(other, &clean),
        uri(number, "x"),
        format!("/c/WS-{number}/a/{infected}"),
    ] {
        assert_eq!(status(&guarded, refused.clone(), Some(&cookie)).await?, StatusCode::NOT_FOUND, "{refused}");
    }
    assert_eq!(status(&app(&pool, Some(blobs))?, uri(number, &clean), Some(&cookie)).await?, StatusCode::NOT_FOUND);
    assert_eq!(status(&with_antivirus(&pool, None)?, uri(number, &clean), Some(&cookie)).await?, StatusCode::NOT_FOUND);
    let gone = with_antivirus(&pool, Some(Blobs::with(&[])))?;
    assert_eq!(status(&gone, uri(number, &clean), Some(&cookie)).await?, StatusCode::NOT_FOUND);
    let broken = with_antivirus(&pool, Some(Arc::new(Broken)))?;
    assert_eq!(status(&broken, uri(number, &clean), Some(&cookie)).await?, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(status(&guarded, uri(number, &clean), Some(&viewer)).await?, StatusCode::FORBIDDEN);
    let anonymous = status(&guarded, uri(number, &clean), None).await?;
    assert!(anonymous != StatusCode::OK, "{anonymous}");
    assert!(downloads(&pool).await?.is_empty());
    sqlx::query("ALTER FUNCTION audit.audit_append RENAME TO audit_append_absente").execute(&pool).await?;
    let unwritten = get(&guarded, &uri(number, &clean), Some(&cookie)).await?;
    assert_eq!((unwritten.status, unwritten.body.is_empty()), (StatusCode::INTERNAL_SERVER_ERROR, true));
    Ok(())
}
