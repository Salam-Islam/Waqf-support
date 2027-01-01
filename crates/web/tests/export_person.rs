//! P2-T8b6 : page `/c/{numéro}/export` (SPEC F-CONTACT-5, D3) : dire qui et quoi, puis télécharger ses données en une
//! archive, avec la clé de l'administrateur. Données inventées (`testkit::erasure`), domaines example.*.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::response::Response;
use data_encoding::BASE64URL_NOPAD;
use domain::ports::{BlobError, BlobStore, RawSha256};
use domain::{ContactId, Timestamp};
use sqlx::PgPool;
use store::sessions::{ReauthPurpose, ReauthTokenHash};
use testkit::FakeClock;
use testkit::erasure::{KARIM, NADIA, NADIA_CONV};
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;
const TOKEN: [u8; 32] = [7; 32];

/// Stockage de test : chaque contenu fait `size` octets et finit par son empreinte.
struct Blobs {
    size: usize,
}

impl BlobStore for Blobs {
    fn put(&self, _: &[u8]) -> Result<RawSha256, BlobError> {
        Err(BlobError::Unavailable)
    }
    fn get(&self, key: RawSha256) -> Result<Option<Vec<u8>>, BlobError> {
        let mut content = vec![b'.'; self.size];
        content.extend_from_slice(format!("contenu-{:02x}", key.as_bytes()[0]).as_bytes());
        Ok(Some(content))
    }
    fn delete(&self, _: RawSha256) -> Result<(), BlobError> {
        Err(BlobError::Unavailable)
    }
}

fn app(pool: &PgPool, blobs: Option<Blobs>) -> R<Router> {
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
    let blobs = blobs.map(|blobs| Arc::new(blobs) as Arc<dyn BlobStore + Send + Sync>);
    Ok(web::router_with_blobs(settings, pool.clone(), clock, blobs)?)
}

/// Compte `email` de rôle `role` ; avec `session`, une session complète ouverte à NOW (jeton `[seed; 32]`).
async fn account(pool: &PgPool, email: &str, role: &str, session: Option<u8>) -> R<(String, String)> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role, created_at) VALUES ($1, $1, $2::agent_role, '2026-01-01')
         RETURNING id::text",
    )
    .bind(email)
    .bind(role)
    .fetch_one(pool)
    .await?;
    let Some(seed) = session else { return Ok((id, String::new())) };
    sqlx::query(
        "INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, kind)
         VALUES (sha256($1), $2::uuid, to_timestamp($3 / 1000000), to_timestamp($3 / 1000000),
                 to_timestamp($3 / 1000000) + interval '15 minutes', 'full')",
    )
    .bind([seed; 32].as_slice())
    .bind(&id)
    .bind(NOW)
    .execute(pool)
    .await?;
    Ok((id, format!("__Host-sid={}", BASE64URL_NOPAD.encode(&[seed; 32]))))
}

/// État laissé par une ré-authentification réussie à NOW de la session de `email`, pour `purpose`.
async fn reauthenticated(pool: &PgPool, email: &str, purpose: ReauthPurpose) -> R<()> {
    sqlx::query(
        "UPDATE sessions SET reauth_at = to_timestamp($1::bigint / 1000000), reauth_token_hash = $2
         WHERE agent_id = (SELECT id FROM agents WHERE email = $3)",
    )
    .bind(NOW)
    .bind(ReauthTokenHash::of(&TOKEN, purpose).as_bytes().as_slice())
    .bind(email)
    .execute(pool)
    .await?;
    Ok(())
}

async fn get(app: &Router, path: &str, session: &str) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(Request::get(path).header(header::COOKIE, session).body(Body::empty())?).await?;
    Ok((res.status(), String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Envoi avec CSRF en JSON et, si `token`, le jeton de ré-authentification.
async fn post(app: &Router, path: &str, session: &str, body: &str, token: bool) -> R<Response> {
    let res = app.clone().oneshot(Request::get("/login").header(header::COOKIE, session).body(Body::empty())?).await?;
    let cookie = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let csrf = after.split('"').next().ok_or("jeton mal formé")?;
    let mut req = Request::post(path)
        .header(header::COOKIE, format!("{cookie}; {session}"))
        .header("HX-CSRF", csrf)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json");
    if token {
        req = req.header("X-Waqf-Reauth", BASE64URL_NOPAD.encode(&TOKEN));
    }
    Ok(app.clone().oneshot(req.body(Body::from(body.to_owned()))?).await?)
}

/// La page d'export de la demande de Nadia, et le nom du fichier.
async fn nadia(pool: &PgPool) -> R<(String, String)> {
    let number: i64 = sqlx::query_scalar("SELECT number FROM conversations WHERE id = $1::uuid")
        .bind(NADIA_CONV)
        .fetch_one(pool)
        .await?;
    Ok((format!("/c/WS-{number}/export"), format!("export-WS-{number}.zip")))
}

fn body(contact: &str) -> String {
    format!(r#"{{"contact":"{contact}"}}"#)
}

fn key(contact: &str) -> R<ReauthPurpose> {
    Ok(ReauthPurpose::ExportPerson(ContactId::parse(contact)?))
}

fn has(zip: &[u8], text: &str) -> bool {
    zip.windows(text.len()).any(|part| part == text.as_bytes())
}

fn text<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or_default()
}

/// D3 : ni page ni geste sans le droit ; le lien n'est montré qu'à qui peut. Il faut la clé, pour ce geste et cette
/// personne, une fois. Le fichier ne se garde pas en cache et son nom ne dit rien de la personne.
#[tokio::test]
async fn ac_p2_t8b_export_screen_needs_the_right_and_the_key() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    let app = app(&pool, Some(Blobs { size: 0 }))?;
    let (page, file) = nadia(&pool).await?;
    let request = page.trim_end_matches("/export").to_owned();
    let link = format!(r#"href="{page}""#);
    let (_, agent) = account(&pool, "g@example.org", "agent", Some(1)).await?;
    assert_eq!(get(&app, &page, &agent).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(post(&app, &page, &agent, &body(NADIA), true).await?.status(), StatusCode::NOT_FOUND);
    assert!(!get(&app, &request, &agent).await?.1.contains(&link));
    let (id, admin) = account(&pool, "a@example.org", "admin", Some(2)).await?;
    assert!(get(&app, &request, &admin).await?.1.contains(&link));
    for missing in ["/c/WS-999999/export", "/c/abc/export"] {
        reauthenticated(&pool, "a@example.org", key(NADIA)?).await?;
        assert_eq!(get(&app, missing, &admin).await?.0, StatusCode::NOT_FOUND);
        assert_eq!(post(&app, missing, &admin, &body(NADIA), true).await?.status(), StatusCode::NOT_FOUND);
    }
    for (language, title) in [
        ("fr", "Exporter les données d&#39;une personne"),
        ("en", "Export a person&#39;s data"),
        ("ar", "تصدير بيانات شخص"),
    ] {
        let (status, html) = get(&app, &page, &format!("{admin}; __Host-waqf-lang={language}")).await?;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains(&format!("<h1>{title}</h1>")), "{language} : {html}");
        assert!(!html.contains(">person-export-") && !html.contains("'person-export-"), "{language} : {html}");
        for shown in ["nadia-nom", "nadia-perso@example.net", "<dd>1</dd>", "<dd>3</dd>", "<dd>4</dd>", &file] {
            assert!(html.contains(shown), "{shown} : {html}");
        }
    }
    let export = async |contact: &str, token| {
        Ok::<_, Box<dyn Error>>(post(&app, &page, &admin, &body(contact), token).await?.status())
    };
    assert_eq!(export(NADIA, false).await?, StatusCode::UNAUTHORIZED);
    for other in [ReauthPurpose::ErasePerson(ContactId::parse(NADIA)?), key(KARIM)?] {
        reauthenticated(&pool, "a@example.org", other).await?;
        assert_eq!(export(NADIA, true).await?, StatusCode::UNAUTHORIZED, "{other:?}");
    }
    assert_eq!(export(KARIM, true).await?, StatusCode::CONFLICT, "la page montrait une autre personne");
    assert_eq!(export("x", true).await?, StatusCode::UNPROCESSABLE_ENTITY);
    reauthenticated(&pool, "a@example.org", key(NADIA)?).await?;
    let res = post(&app, &page, &admin, &body(NADIA), true).await?;
    assert_eq!(res.status(), StatusCode::OK);
    let headers = res.headers().clone();
    assert_eq!(text(&headers, "content-type"), "application/zip");
    assert_eq!(text(&headers, "content-disposition"), format!("attachment; filename=\"{file}\""));
    assert_eq!(text(&headers, "cache-control"), "no-store");
    assert_eq!(text(&headers, "x-content-type-options"), "nosniff");
    let zip = to_bytes(res.into_body(), 1 << 22).await?.to_vec();
    assert!(zip.starts_with(b"PK\x03\x04"));
    for shown in ["export.json", "nadia-nom", "contenu-a1", "contenu-f1"] {
        assert!(has(&zip, shown), "{shown}");
    }
    assert!(!has(&zip, "karim-texte") && !has(&zip, "nadia-note"), "message d'un autre ou note interne");
    assert_eq!(export(NADIA, true).await?, StatusCode::UNAUTHORIZED, "la clé ne sert qu'une fois");
    let audited: Vec<String> = sqlx::query_scalar(
        "SELECT concat_ws('|', actor_id, target) FROM audit.audit_log WHERE action = 'contact.exported'",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(audited, [format!("{id}|contact:{NADIA}")]);
    Ok(())
}

/// Un seul export à la fois, téléchargement compris ; trop gros pour la page : elle le dit et rien ne sort ; une personne
/// effacée n'a plus rien à exporter ; une panne n'est jamais un fichier vide.
#[tokio::test]
async fn ac_p2_t8b_export_screen_says_what_stands_in_the_way() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    let (page, _) = nadia(&pool).await?;
    let (_, admin) = account(&pool, "a@example.org", "admin", Some(1)).await?;
    let export = async |app: &Router| {
        reauthenticated(&pool, "a@example.org", key(NADIA)?).await?;
        post(app, &page, &admin, &body(NADIA), true).await
    };
    let small = app(&pool, Some(Blobs { size: 0 }))?;
    let first = export(&small).await?;
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(export(&small).await?.status(), StatusCode::LOCKED, "le premier n'est pas encore téléchargé");
    drop(first);
    assert_eq!(export(&small).await?.status(), StatusCode::OK, "téléchargement coupé : la place est rendue");
    let large = app(&pool, Some(Blobs { size: 65 * 1024 * 1024 }))?;
    for _ in 0..2 {
        assert_eq!(export(&large).await?.status(), StatusCode::PAYLOAD_TOO_LARGE, "la place est rendue après un refus");
    }
    assert_eq!(export(&app(&pool, None)?).await?.status(), StatusCode::INTERNAL_SERVER_ERROR, "sans stockage");
    // Plus de demandes que la borne de l'écran : dit dès la page, sans bouton.
    sqlx::query(
        "INSERT INTO conversations (contact_id, channel, status, status_since)
         SELECT $1::uuid, 'email', 'open', now() FROM generate_series(1, $2)",
    )
    .bind(NADIA)
    .bind(i32::try_from(domain::limits::CONTACT_EXPORT_SCREEN_MESSAGES_MAX)?)
    .execute(&pool)
    .await?;
    let (status, html) = get(&small, &page, &admin).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("app contact-export") && !html.contains("export-person"), "{html}");
    sqlx::query("SELECT erase_contact($1::uuid, now())").bind(NADIA).execute(&pool).await?;
    let html = get(&small, &page, &admin).await?.1;
    assert!(html.contains("Cette personne est effacée.") && !html.contains("export-person"), "{html}");
    assert_eq!(export(&small).await?.status(), StatusCode::CONFLICT);
    sqlx::raw_sql("ALTER TABLE reply_files RENAME TO absente").execute(&pool).await?;
    let karim: i64 =
        sqlx::query_scalar("SELECT number FROM conversations WHERE subject = 'karim-sujet'").fetch_one(&pool).await?;
    let (status, _) = get(&small, &format!("/c/WS-{karim}/export"), &admin).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "jamais une page vide");
    Ok(())
}
