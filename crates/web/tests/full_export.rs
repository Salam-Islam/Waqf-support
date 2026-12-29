//! P2-T13d : page `/admin/export` (SPEC F-GDPR-3, D21) : le propriétaire fait préparer une copie de toutes les données avec sa
//! clé, et suit où elle en est. Données inventées.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use data_encoding::BASE64URL_NOPAD;
use domain::Timestamp;
use sqlx::PgPool;
use store::full_copies::{Failure, Order, Removal};
use store::sessions::{ReauthPurpose, ReauthTokenHash};
use testkit::FakeClock;
use tokio::sync::mpsc::{Sender, channel};
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;
const TOKEN: [u8; 32] = [7; 32];
const PAGE: &str = "/admin/export";

fn app(pool: &PgPool, copies: Option<Sender<Order>>) -> R<Router> {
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
    Ok(match copies {
        Some(copies) => web::router_with_copies(settings, pool.clone(), clock, copies)?,
        None => web::router(settings, pool.clone(), clock)?,
    })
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

async fn send(app: &Router, req: Request<Body>) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(req).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

async fn get(app: &Router, path: &str, session: &str) -> R<(StatusCode, String)> {
    send(app, Request::get(path).header(header::COOKIE, session).body(Body::empty())?).await
}

/// Envoi avec CSRF en JSON et, si `token`, le jeton de ré-authentification.
async fn post(app: &Router, path: &str, session: &str, body: &str, token: bool) -> R<(StatusCode, String)> {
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
    send(app, req.body(Body::from(body.to_owned()))?).await
}

/// D21 : ni page, ni geste, ni lien sans le droit. Il faut la clé, pour ce geste ; la demande part à la tâche de fond, une à la fois.
#[tokio::test]
async fn ac_p2_t13_export_screen_needs_the_owner_and_the_key() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (send, mut orders) = channel(1);
    let app = app(&pool, Some(send))?;
    let remove = format!("{PAGE}/remove");
    for (seed, role) in [(1, "agent"), (2, "admin"), (3, "viewer")] {
        let (_, who) = account(&pool, &format!("{role}@example.org"), role, Some(seed)).await?;
        reauthenticated(&pool, &format!("{role}@example.org"), ReauthPurpose::ExportEverything).await?;
        assert_eq!(get(&app, PAGE, &who).await?.0, StatusCode::NOT_FOUND, "{role}");
        assert_eq!(post(&app, PAGE, &who, "{}", true).await?.0, StatusCode::NOT_FOUND, "{role}");
        assert_eq!(post(&app, &remove, &who, "copy=x", true).await?.0, StatusCode::NOT_FOUND, "{role}");
        assert!(!get(&app, "/admin", &who).await?.1.contains(r#"href="/admin/export""#), "{role}");
    }
    let (_, owner) = account(&pool, "o@example.org", "owner", Some(4)).await?;
    assert!(get(&app, "/admin", &owner).await?.1.contains(r#"href="/admin/export""#));
    for (language, title) in
        [("fr", "Copie de toutes les données"), ("en", "Copy of all data"), ("ar", "نسخة من جميع البيانات")]
    {
        let (status, html) = get(&app, PAGE, &format!("{owner}; __Host-waqf-lang={language}")).await?;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains(&format!("<h1>{title}</h1>")) && !html.contains(">whole-"), "{language} : {html}");
        assert!(html.contains(r#"data-purpose="export_everything""#) && html.contains(r#"id="export-everything""#));
    }
    assert_eq!(post(&app, PAGE, &owner, "{}", false).await?.0, StatusCode::UNAUTHORIZED);
    reauthenticated(&pool, "o@example.org", ReauthPurpose::SensitiveSettings).await?;
    assert_eq!(post(&app, PAGE, &owner, "{}", true).await?.0, StatusCode::UNAUTHORIZED, "autre geste");
    assert!(orders.try_recv().is_err());
    reauthenticated(&pool, "o@example.org", ReauthPurpose::ExportEverything).await?;
    assert_eq!(post(&app, PAGE, &owner, "{}", true).await?.0, StatusCode::ACCEPTED);
    let html = get(&app, PAGE, &owner).await?.1;
    assert!(html.contains("En préparation.") && !html.contains("export-everything"), "{html}");
    reauthenticated(&pool, "o@example.org", ReauthPurpose::ExportEverything).await?;
    assert_eq!(post(&app, PAGE, &owner, "{}", true).await?.0, StatusCode::LOCKED, "file pleine");
    assert!(orders.try_recv().is_ok());
    assert_eq!(post(&app, PAGE, &owner, "{}", true).await?.0, StatusCode::LOCKED, "copie en préparation");
    assert!(orders.try_recv().is_err());
    drop(orders);
    assert_eq!(post(&app, PAGE, &owner, "{}", true).await?.0, StatusCode::SERVICE_UNAVAILABLE);
    Ok(())
}

/// La page relue seule attend tant que la copie se prépare, puis montre un lien : l'ouvrir est un geste, la relecture n'en est pas un.
#[tokio::test]
async fn ac_p2_t13_export_screen_follows_the_copy() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, Some(channel(1).0))?;
    let (id, owner) = account(&pool, "o@example.org", "owner", Some(1)).await?;
    let alone = async || {
        let req = Request::get(PAGE).header(header::COOKIE, &owner).header("X-Waqf-Background", "1");
        let res = app.clone().oneshot(req.body(Body::empty())?).await?;
        let html = String::from_utf8(axum::body::to_bytes(res.into_body(), 1 << 20).await?.to_vec())?;
        assert!(html.contains(r#"id="copie-etat""#), "{html}");
        Ok::<_, Box<dyn Error>>(html.contains("La préparation est finie."))
    };
    let set = async |change: &'static str| sqlx::query(change).bind(&id).execute(&pool).await;
    set("INSERT INTO full_exports (requested_by, requested_at) VALUES ($1::uuid, now())").await?;
    assert!(!alone().await?);
    set("UPDATE full_exports SET status = 'ready', finished_at = '2026-12-02T10:00:00Z', files = 12, missing = 3,
                bytes = 1048577, erasures = 0 WHERE requested_by = $1::uuid")
    .await?;
    assert!(alone().await?);
    let copy: String = sqlx::query_scalar("SELECT id::text FROM full_exports").fetch_one(&pool).await?;
    let html = get(&app, PAGE, &owner).await?.1;
    for shown in [
        &*format!("exports/{copy}"),
        "2 Mio",
        "<dd>12</dd>",
        "absents de la copie : 3.",
        "db_ro_password",
        "2026-12-09T10:00:00Z",
    ] {
        assert!(html.contains(shown), "{shown} : {html}");
    }
    assert!(!html.contains("export-everything") && !html.contains("reauth"), "une seule copie : {html}");
    set("UPDATE full_exports SET missing = 0, audit_rows = 1, bytes = 1073741825 WHERE requested_by = $1::uuid")
        .await?;
    let html = get(&app, PAGE, &owner).await?.1;
    assert!(html.contains("2 Gio") && !html.contains("form-error") && !html.contains("db_ro_password"), "{html}");

    set("UPDATE full_exports SET bytes = 1073741824 WHERE requested_by = $1::uuid").await?;
    assert!(get(&app, PAGE, &owner).await?.1.contains("<dd>1 Gio</dd>"), "1024 Mio");

    let remove = format!("{PAGE}/remove");
    assert_eq!(post(&app, &remove, &owner, "copy=autre", false).await?.0, StatusCode::OK);
    assert!(get(&app, PAGE, &owner).await?.1.contains(&copy), "une autre copie que celle montrée");
    assert_eq!(post(&app, &remove, &owner, &format!("copy={copy}"), false).await?.0, StatusCode::OK);
    let html = get(&app, PAGE, &owner).await?.1;
    assert!(html.contains("La copie est supprimée.") && html.contains("export-everything"), "{html}");
    assert!(html.contains("au bout de 7 jours"), "{html}");
    Ok(())
}

/// Chaque issue a sa phrase dans chaque langue. Sans dossier de fichiers, la page le dit et ne propose rien.
#[tokio::test]
async fn ac_p2_t13_export_screen_explains_every_end() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, None)?;
    let (id, owner) = account(&pool, "o@example.org", "owner", Some(1)).await?;
    let html = get(&app, PAGE, &owner).await?.1;
    assert!(html.contains("blob_dir") && !html.contains("export-everything"), "{html}");
    reauthenticated(&pool, "o@example.org", ReauthPurpose::ExportEverything).await?;
    assert_eq!(post(&app, PAGE, &owner, "{}", true).await?.0, StatusCode::SERVICE_UNAVAILABLE);
    let failed = Failure::ALL.map(|why| (why.as_str(), None));
    let removed = Removal::ALL.map(|why| (why.as_str(), Some(0_i64)));
    for (why, counts) in failed.into_iter().chain(removed) {
        sqlx::query("DELETE FROM full_exports").execute(&pool).await?;
        sqlx::query(
            "INSERT INTO full_exports (requested_by, requested_at, finished_at, status, failure, removal, removed_at, files, missing, bytes, erasures)
             VALUES ($1::uuid, now(), now(), CASE WHEN $3::bigint IS NULL THEN 'failed' ELSE 'removed' END, CASE WHEN $3 IS NULL THEN $2 END,
                     CASE WHEN $3 = 0 THEN $2 END, CASE WHEN $3 = 0 THEN now() END, $3, $3, $3, $3)",
        )
        .bind(&id)
        .bind(why)
        .bind(counts)
        .execute(&pool)
        .await?;
        for language in ["fr", "en", "ar"] {
            let (status, html) = get(&app, PAGE, &format!("{owner}; __Host-waqf-lang={language}")).await?;
            assert!(status == StatusCode::OK && !html.contains("whole-"), "{why} {language} : {html}");
        }
    }
    Ok(())
}
