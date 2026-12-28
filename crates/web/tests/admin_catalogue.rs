//! P2-T33b : page `/admin/catalogue`. Données inventées, domaines example.*.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use data_encoding::BASE64URL_NOPAD;
use domain::Timestamp;
use sqlx::PgPool;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;
const FORM: &str = "application/x-www-form-urlencoded";
const PAGE: &str = "/admin/catalogue";

fn app(pool: &PgPool) -> R<Router> {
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
    Ok(web::router(settings, pool.clone(), clock)?)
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

async fn send(app: &Router, req: Request<Body>) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(req).await?;
    let status = res.status();
    // Après une écriture, la réponse n'a pas de corps : la redirection htmx en tient lieu.
    if let Some(to) = res.headers().get("HX-Redirect") {
        return Ok((status, to.to_str()?.to_owned()));
    }
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

async fn get(app: &Router, path: &str, session: &str) -> R<(StatusCode, String)> {
    send(app, Request::get(path).header(header::COOKIE, session).body(Body::empty())?).await
}

/// Envoi avec CSRF.
async fn post(app: &Router, path: &str, session: &str, body: &str) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(Request::get("/login").header(header::COOKIE, session).body(Body::empty())?).await?;
    let cookie = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let csrf = after.split('"').next().ok_or("jeton mal formé")?;
    let req = Request::post(path)
        .header(header::COOKIE, format!("{cookie}; {session}"))
        .header("HX-CSRF", csrf)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, FORM);
    send(app, req.body(Body::from(body.to_owned()))?).await
}

const ITEM: &str = "kind=product&code=tv&fr=T%C3%A9l%C3%A9&ar=x&en=TV&position=1";

/// P1-T22j : l'ordre d'affichage est obligatoire, il est donc rempli d'avance ; une saisie refusée garde le sien, vide
/// compris.
#[tokio::test]
async fn ac_p1_t22_new_catalogue_entry_has_a_place() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, admin) = account(&pool, "a@example.org", "admin", Some(1)).await?;
    let place = |value: &str| format!(r#"max="999" inputmode="numeric" value="{value}""#);
    let html = get(&app, PAGE, &admin).await?.1;
    assert!(html.contains(&place("0")), "{html}");
    for typed in ["7", ""] {
        let refused = post(&app, PAGE, &admin, &format!("kind=product&code=X&position={typed}")).await?;
        assert_eq!(refused.0, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(refused.1.contains(&place(typed)), "{}", refused.1);
    }
    Ok(())
}

#[tokio::test]
async fn ac_p2_t33_catalogue_screen_needs_right_and_edits() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = account(&pool, "g@example.org", "agent", Some(1)).await?;
    assert_eq!(get(&app, PAGE, &agent).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(post(&app, PAGE, &agent, ITEM).await?.0, StatusCode::NOT_FOUND);
    let (_, admin) = account(&pool, "a@example.org", "admin", Some(2)).await?;
    assert!(get(&app, "/admin/settings", &admin).await?.1.contains(r#"href="/admin/catalogue""#));
    assert_eq!(post(&app, PAGE, &admin, ITEM).await?, (StatusCode::OK, PAGE.to_owned()));
    let shown = get(&app, PAGE, &admin).await?.1;
    for title in ["Produits", "Plateformes", "Thèmes"] {
        assert!(shown.contains(&format!(">{title}</h2>")), "{title} : {shown}");
    }
    assert_eq!(post(&app, PAGE, &admin, ITEM).await?.0, StatusCode::CONFLICT);
    assert_eq!(post(&app, PAGE, &admin, "kind=product&code=X").await?.0, StatusCode::UNPROCESSABLE_ENTITY);
    let id: String = sqlx::query_scalar("SELECT id::text FROM catalogue_items").fetch_one(&pool).await?;
    let one = format!("{PAGE}/{id}");
    assert_eq!(post(&app, &one, &agent, "").await?.0, StatusCode::NOT_FOUND);
    assert_eq!(post(&app, &format!("{one}/retire"), &agent, "").await?.0, StatusCode::NOT_FOUND);
    assert_eq!(post(&app, &one, &admin, "version=1&fr=Ecran&ar=y&en=Screen&position=2").await?.0, StatusCode::OK);
    let stale = post(&app, &one, &admin, "version=1&fr=z&ar=z&en=z&position=2").await?;
    assert_eq!(stale.0, StatusCode::CONFLICT);
    let bad = post(&app, &one, &admin, "version=2&fr=Gardé&ar=y&en=Screen&position=x").await?;
    assert!(bad.0 == StatusCode::UNPROCESSABLE_ENTITY && bad.1.contains("Gard"), "{}", bad.1);
    let done = (StatusCode::OK, PAGE.to_owned());
    assert_eq!(post(&app, &format!("{one}/retire"), &admin, "").await?, done);
    let html = get(&app, PAGE, &admin).await?.1;
    assert!(html.contains(r#"value="Ecran""#) && html.contains("/restore\""), "{html}");
    assert_eq!(post(&app, &format!("{one}/restore"), &admin, "").await?, done);
    assert!(!get(&app, PAGE, &admin).await?.1.contains("/restore\""));
    // Une correction refusée ne réécrit que le formulaire de son entrée.
    let other = "kind=theme&code=son&fr=Son&ar=x&en=Sound&position=1";
    assert_eq!(post(&app, PAGE, &admin, other).await?, done);
    let bad = post(&app, &one, &admin, "version=2&fr=Refus%C3%A9&ar=y&en=Screen&position=x").await?.1;
    assert_eq!(bad.matches(r#"value="Refusé""#).count(), 1, "{bad}");
    assert!(bad.contains(r#"value="Son""#), "{bad}");
    for language in ["fr", "en", "ar"] {
        let html = get(&app, PAGE, &format!("{admin}; __Host-waqf-lang={language}")).await?.1;
        assert!(!html.contains(">catalogue-"), "clé non traduite, {language}");
    }
    // Base illisible : une erreur, jamais une page vide qui ferait croire le catalogue vide.
    sqlx::query("ALTER TABLE catalogue_items RENAME TO catalogue_gone").execute(&pool).await?;
    assert_eq!(get(&app, PAGE, &admin).await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}
