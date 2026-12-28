//! P2-T37a : page `/admin/public`, le centre d'aide réglé à l'écran. Données inventées, domaines
//! example.*.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use data_encoding::BASE64URL_NOPAD;
use domain::Timestamp;
use sqlx::PgPool;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{CsrfKey, HelpCenter, IpHashKey, Options, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
/// 2026-12-01 12:26:40 UTC.
const NOW: i64 = 1_796_128_000_000_000;
const PAGE: &str = "/admin/public";
const HELP: &str = "/admin/public/help";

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

fn clock() -> R<Arc<FakeClock>> {
    Ok(Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?)))
}

/// `file` : la configuration du serveur allume le centre d'aide.
fn app(pool: &PgPool, file: bool) -> R<Router> {
    let options = Options { help: if file { HelpCenter::Preview } else { HelpCenter::Off }, ..Options::default() };
    Ok(web::router_with_options(settings()?, pool.clone(), clock()?, options)?)
}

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

async fn send(app: &Router, request: Request<Body>) -> R<(StatusCode, HeaderMap, String)> {
    let (parts, body) = app.clone().oneshot(request).await?.into_parts();
    Ok((parts.status, parts.headers, String::from_utf8(to_bytes(body, 1 << 20).await?.to_vec())?))
}

async fn get(app: &Router, path: &str, cookie: &str) -> R<(StatusCode, HeaderMap, String)> {
    let request = Request::get(path).header("x-waqf-client-ip", "192.0.2.7").header(header::COOKIE, cookie);
    send(app, request.body(Body::empty())?).await
}

async fn post_form(app: &Router, path: &str, who: &str, fields: &[(&str, &str)]) -> R<(StatusCode, String)> {
    let form = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(fields).finish();
    let (_, headers, html) = get(app, "/login", who).await?;
    let cookie = headers.get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let csrf = after.split('"').next().ok_or("jeton mal formé")?;
    let request = Request::post(path)
        .header("x-waqf-client-ip", "192.0.2.7")
        .header(header::COOKIE, format!("{cookie}; {who}"))
        .header("HX-CSRF", csrf)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(form))?;
    let (status, _, html) = send(app, request).await?;
    // Un refus se dit comme une erreur, un enregistrement comme une bonne nouvelle.
    let refused = [StatusCode::FORBIDDEN, StatusCode::CONFLICT, StatusCode::UNPROCESSABLE_ENTITY].contains(&status);
    if path.starts_with(PAGE) {
        assert_eq!(html.contains(r#"role="alert" id="erreur-"#), refused, "{status} : {html}");
        assert_eq!(html.contains(r#"role="status" class="fait""#), status == StatusCode::OK, "{status} : {html}");
    }
    Ok((status, html))
}

/// Sans article, ses pages répondent 404 dans les deux cas : éteint, sans un mot.
async fn help_is_on(app: &Router) -> R<bool> {
    let (status, _, html) = get(app, "/fr", "").await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    Ok(!html.is_empty())
}

/// Un enregistrement vaut tout de suite pour le public, dans les deux sens, et il est au journal sans aucun texte.
#[tokio::test]
async fn ac_p2_t37_switch_applies_without_restart() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, false)?;
    let owner = account(&pool, "owner", 1).await?;
    assert!(!help_is_on(&app).await?);
    assert!(get(&app, "/robots.txt", "").await?.2.contains("Disallow: /"));
    for (version, mode, on, robots) in
        [("0", "preview", true, "Disallow: /"), ("1", "public", true, "Allow: /"), ("2", "off", false, "Disallow: /")]
    {
        let (saved, html) = post_form(&app, HELP, &owner, &[("help_version", version), ("help", mode)]).await?;
        assert!(saved == StatusCode::OK && html.contains("Réglages enregistrés."), "{mode} : {html}");
        assert_eq!(help_is_on(&app).await?, on, "{mode}");
        assert!(get(&app, "/robots.txt", "").await?.2.contains(robots), "{mode}");
    }

    let journal: Vec<String> = sqlx::query_scalar(
        "SELECT concat_ws(' ', details->>'setting', details->>'from', details->>'to', details - '{setting,from,to}'::text[])
         FROM audit.audit_log WHERE action = 'settings.changed' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(journal, ["help_center off preview {}", "help_center preview public {}", "help_center public off {}"]);
    Ok(())
}

/// Tant que personne n'a enregistré, la configuration du serveur vaut et la page la montre ; ensuite, elle ne compte plus,
/// même après un redémarrage.
#[tokio::test]
async fn ac_p2_t37_file_value_kept_until_first_save() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let owner = account(&pool, "owner", 1).await?;
    let first = app(&pool, true)?;
    assert!(help_is_on(&first).await?);
    let html = get(&first, PAGE, &owner).await?.2;
    assert!(html.contains(r#"name="help" value="preview" checked"#), "{html}");
    assert_eq!(post_form(&first, HELP, &owner, &[("help_version", "0"), ("help", "off")]).await?.0, StatusCode::OK);
    // Une version illisible n'est jamais celle de la base.
    let unread = [("help_version", "illisible"), ("help", "preview")];
    assert_eq!(post_form(&first, HELP, &owner, &unread).await?.0, StatusCode::CONFLICT);
    let (_, html) = post_form(&first, HELP, &owner, &[("help_version", "1"), ("help", "off")]).await?;
    assert!(html.contains("Aucun changement"), "{html}");
    let restarted = app(&pool, true)?;
    // La relecture, faite au démarrage et chaque minute par les tâches ; ici, par la page.
    get(&restarted, PAGE, &owner).await?;
    for app in [&first, &restarted] {
        assert!(!help_is_on(app).await?);
    }
    Ok(())
}

/// Un premier enregistrement compte même à valeur égale : « éteint », choisi à l'écran, le reste si le fichier change ensuite.
#[tokio::test]
async fn ac_p2_t37_first_save_of_the_same_value_is_kept() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let owner = account(&pool, "owner", 1).await?;
    let off = [("help_version", "0"), ("help", "off")];
    let (_, html) = post_form(&app(&pool, false)?, HELP, &owner, &off).await?;
    assert!(html.contains("Réglages enregistrés."), "{html}");
    let changed = app(&pool, true)?;
    assert!(help_is_on(&changed).await?);
    get(&changed, PAGE, &owner).await?;
    assert!(!help_is_on(&changed).await?);
    Ok(())
}

/// Base muette au démarrage : rien ne s'ouvre avant la première lecture, même si le fichier l'allume.
#[tokio::test]
async fn ac_p2_t37_nothing_opens_before_the_first_read() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let live = store::service_settings::Live::new(domain::service_settings::ServiceSettings::default());
    live.hold_public();
    let options = Options { help: HelpCenter::Public, ..Options::default() };
    let shared = web::Shared { service: Some(live.clone()), ..web::Shared::default() };
    let app = web::router_with_tasks(settings()?, pool.clone(), clock()?, Arc::new(Quiet), shared, options)?;
    assert!(!help_is_on(&app).await?);
    live.reload(&pool).await?;
    assert!(help_is_on(&app).await?);
    Ok(())
}

struct Quiet;

impl domain::ports::TaskHealth for Quiet {
    fn stalled(&self, _: Timestamp) -> Vec<&'static str> {
        Vec::new()
    }
}

/// Ouvrir au public est au propriétaire ; un administrateur ferme et montre l'aperçu. Un état inconnu ou une page périmée ne
/// change rien.
#[tokio::test]
async fn ac_p2_t37_only_the_owner_opens_to_the_public() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, false)?;
    for (seed, role) in [(1, "agent"), (2, "viewer")] {
        let who = account(&pool, role, seed).await?;
        assert_eq!(get(&app, PAGE, &who).await?.0, StatusCode::NOT_FOUND, "{role}");
        assert_eq!(post_form(&app, HELP, &who, &[]).await?.0, StatusCode::NOT_FOUND, "{role}");
    }
    let (owner, admin) = (account(&pool, "owner", 3).await?, account(&pool, "admin", 4).await?);
    let html = get(&app, PAGE, &admin).await?.2;
    assert!(html.contains(r#"value="public" disabled"#), "{html}");
    let help = |version, mode| [("help_version", version), ("help", mode)];
    let (status, html) = post_form(&app, HELP, &admin, &help("0", "public")).await?;
    assert!(status == StatusCode::FORBIDDEN && html.contains("Seul un propriétaire peut ouvrir au public."), "{html}");
    assert_eq!(post_form(&app, HELP, &admin, &help("0", "preview")).await?.0, StatusCode::OK);
    assert_eq!(post_form(&app, HELP, &owner, &help("1", "public")).await?.0, StatusCode::OK);
    assert_eq!(post_form(&app, HELP, &owner, &help("2", "ouvert")).await?.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(post_form(&app, HELP, &owner, &help("7", "off")).await?.0, StatusCode::CONFLICT);
    assert!(help_is_on(&app).await?);
    assert_eq!(post_form(&app, HELP, &admin, &help("2", "off")).await?.0, StatusCode::OK);
    Ok(())
}
