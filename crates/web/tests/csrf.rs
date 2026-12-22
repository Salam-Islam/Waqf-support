//! P0-T8b4b : jeton CSRF lié à la session (SECURITY §5) et rotation de la clé CSRF sans casser les formulaires ouverts.
//! Aucune route testée ici ne touche la base (pages et `/ping` ne lisent pas la session).

use std::error::Error;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const SID_A: &str = "__Host-sid=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const SID_B: &str = "__Host-sid=BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA";

fn app(current: &str, previous: Option<&str>) -> R<Router> {
    let options = sqlx::postgres::PgPoolOptions::new().acquire_timeout(domain::limits::DB_ACQUIRE_TIMEOUT);
    let settings = Settings {
        public_origin: PublicOrigin::parse(ORIGIN)?,
        client_ip: ClientIpSource::parse("proxy", &PublicOrigin::parse(ORIGIN)?)?,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&current.repeat(32))?,
        csrf_key_previous: previous.map(|p| CsrfKey::from_hex(&p.repeat(32))).transpose()?,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: domain::response::AllowedLinks::default(),
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    };
    let pool = options.connect_lazy("postgres://inutilisee@127.0.0.1:1/aucune")?;
    Ok(web::router(settings, pool, std::sync::Arc::new(web::SystemClock))?)
}

/// Page de connexion ouverte avec ces cookies : cookie CSRF (`nom=valeur`) et jeton de la page.
async fn form(app: &Router, cookies: &str) -> R<(String, String)> {
    let mut req = Request::get("/login");
    if !cookies.is_empty() {
        req = req.header(header::COOKIE, cookies);
    }
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let cookie = match res.headers().get(header::SET_COOKIE) {
        Some(set) => set.to_str()?.split(';').next().ok_or("cookie vide")?.to_owned(),
        None => cookies.split("; ").next().ok_or("pas de cookie CSRF")?.to_owned(),
    };
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 20).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    Ok((cookie, after.split('"').next().ok_or("jeton mal formé")?.to_owned()))
}

async fn ping(app: &Router, cookies: &str, token: &str) -> R<StatusCode> {
    let req = Request::post("/ping")
        .header(header::COOKIE, cookies)
        .header("HX-CSRF", token)
        .header(header::ORIGIN, ORIGIN)
        .body(Body::empty())?;
    Ok(app.clone().oneshot(req).await?.status())
}

#[tokio::test]
async fn ac_p0_t8b_csrf_token_bound_to_session() -> R<()> {
    let app = app("11", None)?;
    let (csrf, anonymous) = form(&app, "").await?;
    let (_, bound) = form(&app, &format!("{csrf}; {SID_A}")).await?;
    assert_ne!(anonymous, bound, "un jeton par session");
    assert_eq!(ping(&app, &format!("{csrf}; {SID_A}"), &bound).await?, StatusCode::OK);
    assert_eq!(ping(&app, &csrf, &anonymous).await?, StatusCode::OK, "visiteur sans session");
    // Le jeton d'une session ne sert ni pour une autre session, ni sans session, ni l'inverse.
    assert_eq!(ping(&app, &format!("{csrf}; {SID_B}"), &bound).await?, StatusCode::FORBIDDEN);
    assert_eq!(ping(&app, &csrf, &bound).await?, StatusCode::FORBIDDEN);
    assert_eq!(ping(&app, &format!("{csrf}; {SID_A}"), &anonymous).await?, StatusCode::FORBIDDEN);
    Ok(())
}

#[tokio::test]
async fn ac_p0_t8b_csrf_key_rotation_keeps_open_forms() -> R<()> {
    let old = app("11", None)?;
    let cookies = |csrf: &str| format!("{csrf}; {SID_A}");
    let (csrf, _) = form(&old, "").await?;
    let (_, open_form) = form(&old, &cookies(&csrf)).await?;

    // Nouvelle clé, l'ancienne gardée comme « précédente » : le formulaire déjà ouvert passe, les nouveaux pages
    // reçoivent un jeton de la nouvelle clé.
    let rotated = app("22", Some("11"))?;
    assert_eq!(ping(&rotated, &cookies(&csrf), &open_form).await?, StatusCode::OK);
    let (_, fresh) = form(&rotated, &cookies(&csrf)).await?;
    assert_ne!(fresh, open_form);
    assert_eq!(ping(&rotated, &cookies(&csrf), &fresh).await?, StatusCode::OK);

    // Une fois la clé précédente retirée, l'ancien jeton est refusé ; jamais une clé inconnue.
    assert_eq!(ping(&app("22", None)?, &cookies(&csrf), &open_form).await?, StatusCode::FORBIDDEN);
    assert_eq!(ping(&app("33", Some("44"))?, &cookies(&csrf), &open_form).await?, StatusCode::FORBIDDEN);
    Ok(())
}

/// Demande de l'architecte (relecture de #49) : la clé précédente ne peut pas être la clé courante, même écrite autrement
/// (casse de l'hexadécimal) : le serveur refuse de démarrer.
#[tokio::test]
async fn ac_p0_t8b_csrf_previous_key_must_differ() -> R<()> {
    assert!(app("2a", Some("2A")).is_err(), "même clé, autre casse");
    assert!(app("2a", Some("2a")).is_err());
    assert!(app("2a", Some("2b")).is_ok());
    Ok(())
}

#[tokio::test]
async fn ac_p2_t21_csrf_refusal_is_named() -> R<()> {
    // Un 403 de jeton périmé (nouvelle connexion dans un autre onglet) se distingue d'un droit refusé : la page dit de recharger.
    let app = app("11", None)?;
    let req = Request::post("/ping").header("hx-csrf", "perime").body(Body::empty())?;
    let res = app.oneshot(req).await?;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(res.headers().get("x-waqf-refused").and_then(|v| v.to_str().ok()), Some("csrf"));
    Ok(())
}
