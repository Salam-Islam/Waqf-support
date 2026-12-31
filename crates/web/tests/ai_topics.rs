//! P6-T10 : page `/admin/ai/topics`, les sujets que l'IA laisse à une personne.
//! Données inventées, domaines `example.*`.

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
use web::{CsrfKey, IpHashKey, Options, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
/// 30 novembre 2026.
const NOW: i64 = 1_796_000_000_000_000;
const PAGE: &str = "/admin/ai/topics";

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

fn app(pool: &PgPool) -> R<Router> {
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router_with_options(settings()?, pool.clone(), clock, Options::default())?)
}

/// Session complète d'un compte de ce rôle, ouverte à NOW.
async fn account(pool: &PgPool, role: &str, seed: u8) -> R<String> {
    sqlx::query(
        "WITH a AS (INSERT INTO agents (email, display_name, role, created_at)
                    VALUES ($3 || '@example.org', $3, $3::agent_role, '2026-01-01') RETURNING id)
         INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, kind)
         SELECT sha256($1), id, t, t, t + interval '15 minutes', 'full' FROM a, to_timestamp($2 / 1000000) AS t",
    )
    .bind([seed; 32].as_slice())
    .bind(NOW)
    .bind(role)
    .execute(pool)
    .await?;
    Ok(format!("__Host-sid={}", BASE64URL_NOPAD.encode(&[seed; 32])))
}

async fn get(app: &Router, path: &str, who: &str) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(Request::get(path).header(header::COOKIE, who).body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

async fn save(app: &Router, who: &str, topics: &str, version: Option<&str>) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(Request::get("/login").header(header::COOKIE, who).body(Body::empty())?).await?;
    let cookie = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    form.append_pair("topics", topics);
    if let Some(version) = version {
        form.append_pair("version", version);
    }
    let req = Request::post(PAGE)
        .header(header::COOKIE, format!("{cookie}; {who}"))
        .header("HX-CSRF", after.split('"').next().ok_or("jeton mal formé")?)
        .header("Sec-Fetch-Site", "same-origin")
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    let res = app.clone().oneshot(req.body(Body::from(form.finish()))?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Ouverte depuis la page de l'IA, même sans modèle ; un agent ne la voit pas. Les sujets de l'application n'ont aucun bouton.
#[tokio::test]
async fn ac_p6_t10_page_for_administrators() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = account(&pool, "agent", 2).await?;
    assert_eq!(get(&app, PAGE, &agent).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(save(&app, &agent, "don", Some("0")).await?.0, StatusCode::NOT_FOUND);
    let admin = account(&pool, "admin", 1).await?;
    assert!(get(&app, "/admin/ai", &admin).await?.1.contains(&format!(r#"href="{PAGE}""#)));
    let (status, html) = get(&app, PAGE, &admin).await?;
    assert_eq!(status, StatusCode::OK);
    for said in
        ["Les horaires de prière", "Les avis religieux", "propriété d’une mosquée", r#"name="version" value="0""#]
    {
        assert!(html.contains(said), "{said} : {html}");
    }
    let main = html.split("<main").nth(1).ok_or("pas de page")?;
    assert!(!main.contains(r#"type="checkbox""#), "{main}");
    Ok(())
}

/// Enregistrée, inchangée, refusée avec sa ligne et la saisie gardée, ou périmée avec la liste en vigueur.
#[tokio::test]
async fn ac_p6_t10_page_saves_and_explains() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = account(&pool, "admin", 1).await?;
    let (status, html) = save(&app, &admin, "Dons : don,remboursement <b>", Some("0")).await?;
    assert_eq!(status, StatusCode::OK);
    for said in ["Dons : don, remboursement &#60;b&#62;</textarea>", r#"name="version" value="1""#, r#"class="fait""#] {
        assert!(html.contains(said), "{said} : {html}");
    }
    // Un mot par case : une ligne mal coupée se voit.
    for said in ["<bdi>Dons</bdi></th>", "<li><bdi>don</bdi></li>\n<li><bdi>remboursement &#60;b&#62;</bdi></li>"] {
        assert!(html.split("sujets-lus").nth(1).is_some_and(|table| table.contains(said)), "{said} : {html}");
    }
    let (_, html) = save(&app, &admin, "Dons : don, remboursement <b>", Some("1")).await?;
    assert!(html.contains(r#"class="fait""#) && html.contains(r#"name="version" value="1""#), "{html}");
    for (typed, said) in [
        ("don\nxx", "Ligne 2"),
        ("the", "presque toutes"),
        ("do\u{200B}n", "signe invisible"),
        (&"a".repeat(61), "trop longue"),
    ] {
        let (status, html) = save(&app, &admin, typed, Some("1")).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{typed}");
        let kept = typed.lines().last().ok_or("vide")?;
        assert!(html.contains(said) && html.contains("reglage-erreur") && html.contains(kept), "{typed} : {html}");
        assert!(html.contains("<li><bdi>don</bdi></li>"), "la liste en vigueur reste : {html}");
    }
    let (status, html) =
        save(&app, &admin, &(0..21).map(|n| format!("mot{n}\n")).collect::<String>(), Some("1")).await?;
    assert!(status == StatusCode::UNPROCESSABLE_ENTITY && html.contains("20 au plus"), "{html}");
    for version in [Some("0"), Some("x"), None] {
        let (status, html) = save(&app, &admin, "abonnement", version).await?;
        assert_eq!(status, StatusCode::CONFLICT, "{version:?}");
        assert!(html.contains("Dons : don") && html.contains("readonly>\nabonnement</textarea>"), "{html}");
    }
    let (_, html) = save(&app, &admin, "", Some("1")).await?;
    assert!(html.contains(r#"name="version" value="2""#) && html.contains("\n</textarea>"), "vidée : {html}");
    assert!(!html.contains("sujets-lus"), "vidée : {html}");
    // Une liste que le code n'accepte plus se lit et se remplace.
    sqlx::query("UPDATE service_settings SET ai_topics = '{Dons : x}'").execute(&pool).await?;
    let (status, html) = get(&app, PAGE, &admin).await?;
    assert!(status == StatusCode::OK && html.contains("Dons : x") && html.contains("Ligne 1"), "{html}");
    assert!(!html.contains("sujets-lus"), "illisible : {html}");
    let (status, html) = save(&app, &admin, "Dons : don", Some("2")).await?;
    assert!(status == StatusCode::OK && html.contains(r#"class="fait""#), "{html}");
    for lang in ["en", "ar"] {
        let (_, html) = get(&app, PAGE, &format!("{admin}; __Host-waqf-lang={lang}")).await?;
        assert!(!html.contains("ai-topics-"), "{lang} : {html}");
    }
    Ok(())
}
