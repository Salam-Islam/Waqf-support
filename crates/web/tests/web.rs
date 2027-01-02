//! P0-T7 : squelette web sécurisé (santé, en-têtes, CSRF, limite de corps, langue et sens d'écriture, htmx servi localement avec SRI).

use std::error::Error;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use data_encoding::BASE64;
use sha2::{Digest, Sha256, Sha384};
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;
type Reply = (StatusCode, HeaderMap, String);

const ORIGIN: &str = "https://support.example.org";

fn app() -> R<Router> {
    // Aucune route testée ici ne touche la base : pool paresseux, jamais connecté (port 1 fermé).
    let options = sqlx::postgres::PgPoolOptions::new().acquire_timeout(domain::limits::DB_ACQUIRE_TIMEOUT);
    app_with(options.connect_lazy("postgres://inutilisee@127.0.0.1:1/aucune")?)
}

fn app_with(pool: sqlx::PgPool) -> R<Router> {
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
    Ok(web::router(settings, pool, std::sync::Arc::new(web::SystemClock))?)
}

async fn send(req: Request<Body>) -> R<Reply> {
    let res = app()?.oneshot(req).await?;
    let (parts, body) = res.into_parts();
    let body = to_bytes(body, 1 << 20).await?;
    Ok((parts.status, parts.headers, String::from_utf8_lossy(&body).into_owned()))
}

async fn get(uri: &str, accept_language: Option<&str>) -> R<Reply> {
    let mut req = Request::get(uri);
    if let Some(lang) = accept_language {
        req = req.header(header::ACCEPT_LANGUAGE, lang);
    }
    send(req.body(Body::empty())?).await
}

/// Ouvre la page d'accueil : renvoie le cookie CSRF (`nom=valeur`) et le jeton placé dans la page.
async fn csrf_pair() -> R<(String, String)> {
    let (_, headers, html) = get("/", None).await?;
    let set_cookie = headers.get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = set_cookie.split(';').next().ok_or("cookie vide")?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let token = after.split('"').next().ok_or("jeton mal formé")?;
    Ok((cookie.to_string(), token.to_string()))
}

fn post_ping(cookie: &str, token: Option<&str>, origin: Option<&str>) -> R<Request<Body>> {
    let mut req = Request::post("/ping").header(header::COOKIE, cookie);
    if let Some(token) = token {
        req = req.header("HX-CSRF", token);
    }
    if let Some(origin) = origin {
        req = req.header(header::ORIGIN, origin);
    }
    Ok(req.body(Body::empty())?)
}

const SECURITY_HEADERS: [&str; 7] = [
    "content-security-policy",
    "strict-transport-security",
    "x-content-type-options",
    "referrer-policy",
    "permissions-policy",
    "cross-origin-opener-policy",
    "cross-origin-resource-policy",
];

#[tokio::test]
async fn ac_p0_t7_security_headers_present() -> R<()> {
    let (status, headers, _) = get("/", None).await?;
    assert_eq!(status, StatusCode::OK);
    let snapshot: Vec<String> =
        SECURITY_HEADERS.iter().map(|h| format!("{h}: {}", headers[*h].to_str().unwrap())).collect();
    insta::assert_snapshot!(snapshot.join("\n"));
    let cookie = headers[header::SET_COOKIE].to_str().unwrap();
    assert!(cookie.starts_with("__Host-csrf="), "{cookie}");
    assert!(cookie.ends_with("; Path=/; Secure; HttpOnly; SameSite=Strict"), "{cookie}");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store", "une page qui porte un jeton ne va jamais dans un cache");

    // Mêmes en-têtes sur toutes les réponses : santé, fichier statique, page absente, méthode refusée, CSRF refusé.
    let refused = send(post_ping("__Host-csrf=x", None, Some(ORIGIN))?).await?;
    let (cookie, token) = csrf_pair().await?;
    let mut put = post_ping(&cookie, Some(&token), Some(ORIGIN))?;
    *put.method_mut() = Method::PUT;
    let wrong_method = send(put).await?;
    assert_eq!(wrong_method.0, StatusCode::METHOD_NOT_ALLOWED, "PUT avec CSRF valide sur une route POST");
    let others = [
        get("/healthz", None).await?,
        get("/static/waqf-htmx.js", None).await?,
        get("/absente", None).await?,
        wrong_method,
        refused,
    ];
    for (status, other, _) in others {
        for name in SECURITY_HEADERS {
            assert_eq!(other.get(name), headers.get(name), "{name} différent sur une réponse {status}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn ac_p0_t7_csrf_rejects_missing_token() -> R<()> {
    let (cookie, _) = csrf_pair().await?;
    let (status, _, _) = send(post_ping(&cookie, None, Some(ORIGIN))?).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = send(post_ping(&cookie, Some(""), Some(ORIGIN))?).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    Ok(())
}

#[tokio::test]
async fn ac_p0_t7_csrf_accepts_valid_token() -> R<()> {
    let (cookie, token) = csrf_pair().await?;
    let (status, _, body) = send(post_ping(&cookie, Some(&token), Some(ORIGIN))?).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("pong"), "{body}");
    Ok(())
}

#[tokio::test]
async fn ac_p0_t7_csrf_rejects_foreign_or_missing_origin() -> R<()> {
    let (cookie, token) = csrf_pair().await?;
    for origin in [Some("https://evil.example"), Some("http://support.example.org"), Some("null"), None] {
        let (status, _, _) = send(post_ping(&cookie, Some(&token), origin)?).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "origine {origin:?}");
    }
    let mut cross_site = post_ping(&cookie, Some(&token), Some(ORIGIN))?;
    cross_site.headers_mut().insert("sec-fetch-site", "cross-site".parse().unwrap());
    assert_eq!(send(cross_site).await?.0, StatusCode::FORBIDDEN);
    Ok(())
}

#[tokio::test]
async fn ac_p0_t7_csrf_rejects_token_of_another_cookie() -> R<()> {
    let (cookie_a, _) = csrf_pair().await?;
    let (cookie_b, token_b) = csrf_pair().await?;
    assert_ne!(cookie_a, cookie_b, "chaque visiteur reçoit un cookie différent");
    let (status, _, _) = send(post_ping(&cookie_a, Some(&token_b), Some(ORIGIN))?).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = send(post_ping("", Some(&token_b), Some(ORIGIN))?).await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "jeton sans cookie");
    Ok(())
}

/// Le garde CSRF ne protège que les routes déclarées avant lui (`Router::layer`) : ce test casse si une route lui échappe.
#[tokio::test]
async fn ac_p0_t7_csrf_covers_every_route() -> R<()> {
    let (cookie, _) = csrf_pair().await?;
    // Relecture de sécurité de P0 (B1) : la liste vient du routeur lui-même (`src/lib.rs`), jamais d'une liste figée.
    let source = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs"))?;
    let (routes, after) =
        source.split_once(".layer(from_fn_with_state(state.clone(), csrf::guard))").ok_or("couche CSRF")?;
    let after = after.split("\n}").next().unwrap_or_default();
    // Seules exceptions, sans cookie ni session et qui vérifient elles-mêmes l'origine : l'avis sur un article (P4-T2c,
    // `ac_p4_t2c_same_origin_required`) et le formulaire public (P3-T1d, `ac_p3_t1d_only_our_page_can_send`)
    // avec sa page de suivi (P3-T3b, `ac_p3_t3_gestures_only_from_our_page`) la page qui le montre (P3-T2), l'accueil du cadre (P3-T5) et le parcours du bot (P5-T4), en lecture seule.
    let exempt: Vec<&str> = after.split(".route(").skip(1).filter_map(|r| r.trim_start().split('"').nth(1)).collect();
    assert_eq!(
        exempt,
        [
            "/{lang}/{collection}/{slug}/avis",
            "/w/v1/home",
            "/demo",
            "/w/v1/form",
            "/w/v1/bot",
            "/w/v1/bot/events",
            "/w/v1/button.js",
            "/w/v1/challenge",
            "/w/v1/conversations",
            "/w/v1/entries",
            "/w/v1/track/{token}"
        ],
        "routes hors de la couche CSRF"
    );
    assert_eq!(after.matches(".route(").count(), exempt.len(), "une route n'a pas été lue");
    for mounted in [".merge(", ".nest(", ".fallback", ".route_service("] {
        assert!(!after.contains(mounted), "{mounted} après la couche CSRF : non protégé");
    }
    // Une route peut tenir sur plusieurs lignes (`.route(` puis le chemin à la ligne suivante) : aucune n'est sautée.
    let paths: Vec<String> = routes
        .split(".route(")
        .skip(1)
        .filter_map(|r| r.trim_start().strip_prefix('"')?.split('"').next())
        .map(|p| p.replace("{token}", "x"))
        .collect();
    assert_eq!(paths.len(), routes.matches(".route(").count(), "une route n'a pas été lue : {paths:?}");
    assert!(paths.len() >= 20, "routes introuvables : {paths:?}");
    for uri in paths.iter().map(String::as_str).chain(["/absente"]) {
        for method in [Method::POST, Method::PUT, Method::DELETE, Method::PATCH] {
            let mut req = post_ping(&cookie, None, Some(ORIGIN))?;
            (*req.method_mut(), *req.uri_mut()) = (method.clone(), uri.parse()?);
            assert_eq!(send(req).await?.0, StatusCode::FORBIDDEN, "{method} {uri} sans jeton");
        }
    }
    let others = std::fs::read_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"))?;
    for file in others {
        let path = file?.path();
        if path.file_name().is_some_and(|name| name != "lib.rs") {
            let text = std::fs::read_to_string(&path)?;
            assert!(!text.contains(".route(") && !text.contains(".nest("), "route hors de lib.rs : {}", path.display());
        }
    }
    Ok(())
}

/// Tout le HTML passe par l'échappement d'askama : la politique Trusted Types « htmx » laisse passer le HTML reçu tel quel.
#[test]
fn ac_p0_t7_templates_never_use_safe_filter() -> R<()> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("templates");
    let mut seen = 0;
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let compact: String = std::fs::read_to_string(&path)?.split_whitespace().collect();
        for forbidden in ["|safe", r#"|escape("none")"#, r#"|e("none")"#] {
            assert!(!compact.contains(forbidden), "{} contient {forbidden}", path.display());
        }
        seen += 1;
    }
    assert!(seen >= 3, "gabarits introuvables");
    Ok(())
}

#[tokio::test]
async fn ac_p0_t7_rtl_when_ar() -> R<()> {
    let (_, _, html) = get("/", Some("ar-MA,ar;q=0.9,fr;q=0.8")).await?;
    assert!(html.contains(r#"<html lang="ar" dir="rtl">"#), "{html}");
    assert!(html.contains("دعم"), "texte arabe attendu : {html}");
    let (cookie, token) = csrf_pair().await?;
    let mut ping = post_ping(&cookie, Some(&token), Some(ORIGIN))?;
    ping.headers_mut().insert(header::ACCEPT_LANGUAGE, "ar".parse()?);
    let (_, _, fragment) = send(ping).await?;
    assert!(fragment.contains("الخادم"), "fragment htmx en arabe attendu : {fragment}");
    Ok(())
}

#[tokio::test]
async fn ac_p0_t7_ltr_for_fr_en_and_default() -> R<()> {
    for (accept, lang) in
        [(Some("en-GB,en;q=0.9"), "en"), (Some("de-DE, fr;q=0.5"), "fr"), (Some("zz"), "fr"), (None, "fr")]
    {
        let (_, _, html) = get("/", accept).await?;
        assert!(html.contains(&format!(r#"<html lang="{lang}" dir="ltr">"#)), "{accept:?} : {html}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p0_t7_htmx_served_with_sri() -> R<()> {
    let (_, _, html) = get("/", None).await?;
    for path in [
        "/static/htmx-4.0.2.min.js",
        "/static/waqf-htmx.js",
        "/static/waqf-keys.js",
        "/static/waqf-palette.js",
        "/static/waqf-compose.js",
        "/static/waqf-time.js",
        "/static/waqf-passkey.js",
        "/static/waqf-login.js",
        "/static/waqf-search.js",
        "/static/waqf-nouvelles.js",
    ] {
        let (status, headers, body) = get(path, None).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CONTENT_TYPE], "text/javascript; charset=utf-8");
        let integrity = format!("sha384-{}", BASE64.encode(&Sha384::digest(body.as_bytes())));
        let tag = format!(r#"<script src="{path}" integrity="{integrity}"></script>"#);
        assert!(html.contains(&tag), "balise attendue : {tag}");
    }
    assert_eq!(get("/static/inconnu.js", None).await?.0, StatusCode::NOT_FOUND);
    assert!(
        html.contains(r#"<meta name="htmx-config" content='{"includeIndicatorCSS":false,"extensions":"waqf-htmx"}'>"#)
    );
    Ok(())
}

#[tokio::test]
async fn ac_p0_t7_health_endpoints() -> R<()> {
    let (status, _, text) = get("/healthz", None).await?;
    assert_eq!((status, text.as_str()), (StatusCode::OK, "ok"));
    assert_eq!(get("/absente", None).await?.0, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn ac_p0_t7_body_over_limit_rejected() -> R<()> {
    let (cookie, token) = csrf_pair().await?;
    let mut req = post_ping(&cookie, Some(&token), Some(ORIGIN))?;
    let size = domain::limits::HTTP_BODY_MAX_BYTES + 1;
    req.headers_mut().insert(header::CONTENT_LENGTH, size.into());
    *req.body_mut() = Body::from(vec![b'a'; size]);
    assert_eq!(send(req).await?.0, StatusCode::PAYLOAD_TOO_LARGE);
    Ok(())
}

#[test]
fn ac_p0_t7_settings_reject_bad_values() {
    for bad in [
        "support.example.org",
        "ftp://support.example.org",
        "https://support.example.org/inbox",
        "https://u:p@support.example.org",
    ] {
        assert!(PublicOrigin::parse(bad).is_err(), "{bad}");
    }
    for bad in ["", "11", &"zz".repeat(32), &"11".repeat(31)] {
        assert!(CsrfKey::from_hex(bad).is_err(), "clé de {} caractères acceptée", bad.len());
    }
    assert!(
        !format!("{:?}", CsrfKey::from_hex(&"ab".repeat(32)).unwrap()).contains("abab"),
        "Debug ne montre pas la clé"
    );
}

/// `/readyz` dit si la base répond ; `/healthz` reste sans dépendance (le processus vit).
#[tokio::test]
async fn ac_p0_t9b_readyz_fails_without_database() -> R<()> {
    assert_eq!(get("/readyz", None).await?.0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(get("/healthz", None).await?.0, StatusCode::OK);
    Ok(())
}

async fn readyz(pool: sqlx::PgPool) -> R<(StatusCode, Vec<u8>)> {
    let res = app_with(pool)?.oneshot(Request::get("/readyz").body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, to_bytes(res.into_body(), 1 << 10).await?.to_vec()))
}

/// Prêt seulement si la base répond **et** que le rôle connecté n'est ni superutilisateur ni propriétaire (ARCHITECTE §8).
#[tokio::test]
async fn ac_p0_t9b_readyz_ok_only_for_app_role() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let options = pool.connect_options().as_ref().clone();
    let app_rw = store::setup::app_pool_options().connect_lazy_with(options.clone().options([("role", "app_rw")]));
    assert_eq!(readyz(app_rw).await?, (StatusCode::OK, b"ready".to_vec()));
    // Superutilisateur : refusé par le pool de l'application comme par la vérification de `/readyz` elle-même.
    assert_eq!(
        readyz(store::setup::app_pool_options().connect_lazy_with(options)).await?.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(readyz(pool).await?.0, StatusCode::SERVICE_UNAVAILABLE, "superutilisateur refusé");
    Ok(())
}

/// `http://` seulement pour la machine locale (développement, tests) ; partout ailleurs, `https://` (ARCHITECTE §8).
#[test]
fn ac_p0_t9b_public_origin_https_outside_localhost() {
    for bad in
        ["http://support.example.org", "http://10.0.0.5:8080", "http://localhost.example.org", "http://127.0.0.2"]
    {
        assert!(PublicOrigin::parse(bad).is_err(), "{bad}");
    }
    for good in ["https://support.example.org", "http://localhost:8080", "http://127.0.0.1:8080", "http://[::1]:8080"] {
        assert!(PublicOrigin::parse(good).is_ok(), "{good}");
    }
}

/// Caddy (staging, P0-T9b2) ajoute les en-têtes de sécurité seulement s'ils manquent (`?`), par exemple sur ses propres
/// pages d'erreur : mêmes valeurs que l'application, qui reste maîtresse de ses réponses (CSP propre d'une route).
#[tokio::test]
async fn ac_p0_t9b_caddy_fallback_headers_match_app() -> R<()> {
    let caddyfile = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../deploy/stack/Caddyfile"))?;
    let (_, headers, _) = get("/healthz", None).await?;
    for name in SECURITY_HEADERS {
        let value = headers.get(name).ok_or(format!("{name} absent"))?.to_str()?;
        let quoted = format!("\"{value}\"");
        let found = caddyfile
            .lines()
            .filter_map(|l| l.trim().strip_prefix('?')?.split_once(' '))
            .any(|(n, v)| n.eq_ignore_ascii_case(name) && v == quoted);
        assert!(found, "Caddyfile : ?{name} {quoted}");
    }
    assert!(caddyfile.lines().any(|l| l.trim() == "-Server"), "Caddy ne s'annonce pas");
    Ok(())
}

/// Feuille de style servie par l'application, avec son empreinte SRI figée dans le lien de la page.
#[tokio::test]
async fn ac_p1_t8d_stylesheet_served_with_sri() -> R<()> {
    let (_, _, html) = get("/", None).await?;
    let (status, headers, css) = get("/static/waqf.css", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "text/css; charset=utf-8");
    let integrity = format!("sha384-{}", BASE64.encode(&Sha384::digest(css.as_bytes())));
    let tag = format!(r#"<link rel="stylesheet" href="/static/waqf.css" integrity="{integrity}">"#);
    assert!(html.contains(&tag), "balise attendue : {tag}");
    Ok(())
}

/// Propriétés logiques seulement (la page arabe se retourne sans règle spéciale), aucune ressource externe.
#[tokio::test]
async fn ac_p1_t8d_stylesheet_has_no_physical_sides() -> R<()> {
    let (_, _, css) = get("/static/waqf.css", None).await?;
    assert!(css.len() > 1000, "feuille de style attendue");
    let lower = css.to_lowercase();
    for forbidden in ["left", "right", "!important", "url(", "@import", "http:", "https:"] {
        assert!(!lower.contains(forbidden), "{forbidden} interdit dans waqf.css");
    }
    for required in
        ["prefers-color-scheme: dark", "margin-inline", "text-align: start", ":focus-visible", "max-width: 37.5rem"]
    {
        assert!(css.contains(required), "{required} attendu");
    }
    Ok(())
}

/// Polices de l'interface (P1-T21a) : Readex Pro (toute l'interface) et IBM Plex Mono (les touches
/// du clavier), servies par l'application elle-même. Fichiers des paquets npm officiels de Fontsource, non modifiés : l'empreinte
/// de chaque fichier est figée ici, un fichier remplacé sans que ce test change le fait échouer. Les anciennes polices ne
/// sont plus servies, et la licence nomme chaque famille servie.
#[tokio::test]
async fn ac_p1_t21_fonts_served_with_fixed_hash() -> R<()> {
    let fonts = [
        ("readex-pro-latin.woff2", "7074eeb987a25349069ed5c784e204904b928f4c878e9c3c88d636c01081ae52"),
        ("readex-pro-latin-ext.woff2", "51456344445b98029b9be92e7cbfbb0232054308b30d8ca771f9671fa861606b"),
        ("readex-pro-arabic.woff2", "b5815b71c48e513b5e65eb281dd53e5d6a556d6dac511a5d2cd00d628850d5c4"),
        ("plex-mono-400.woff2", "7ced53420784c93cecccb7c27237594f0e41e5a7990581565f0aef8eda9e9d2f"),
    ];
    for (name, expected) in fonts {
        let response = app()?.oneshot(Request::get(format!("/static/{name}")).body(Body::empty())?).await?;
        assert_eq!(response.status(), StatusCode::OK, "{name}");
        assert_eq!(response.headers()[header::CONTENT_TYPE], "font/woff2", "{name}");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "public, max-age=31536000, immutable", "{name}");
        let bytes = to_bytes(response.into_body(), 1 << 20).await?;
        assert_eq!(bytes.get(..4), Some(b"wOF2".as_slice()), "{name} : signature woff2");
        assert_eq!(data_encoding::HEXLOWER.encode(&Sha256::digest(&bytes)), expected, "{name}");
    }
    for gone in ["plex-sans-400.woff2", "plex-sans-arabic-600.woff2", "markazi-text-latin.woff2"] {
        let (status, _, _) = get(&format!("/static/{gone}"), None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{gone} n'est plus servie");
    }
    let (status, headers, licence) = get("/static/OFL.txt", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "text/plain; charset=utf-8");
    assert!(licence.contains("SIL OPEN FONT LICENSE Version 1.1"), "licence des polices servie avec elles");
    for family in ["The Readex Pro Project Authors", "IBM Corp."] {
        assert!(licence.contains(family), "droits de {family} cités");
    }
    Ok(())
}

/// Icônes de l'interface (P1-T8e) : un seul fichier SVG servi par l'application, sans script, sans style et sans
/// adresse externe. Chaque icône nommée dans un gabarit existe dans le fichier, et chaque vue a la sienne.
#[tokio::test]
async fn ac_p1_t8e_icon_sprite_served_and_complete() -> R<()> {
    let (status, headers, sprite) = get("/static/waqf-icons.svg", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "image/svg+xml");
    for forbidden in ["<script", "style", "href", "https:", "<foreignObject", " on", "<!"] {
        assert!(!sprite.contains(forbidden), "{forbidden} interdit dans waqf-icons.svg");
    }
    assert_eq!(sprite.matches("http").count(), 1, "seule adresse : l'espace de noms SVG de la racine");
    // Noms calculés par un gabarit (une icône par vue, par marque de la liste, reporter ou réveiller) : listés ici.
    let views = ["mine", "unassigned", "mentions", "open"].map(|v| format!("view-{v}"));
    let mut wanted: Vec<String> = views
        .into_iter()
        .chain(["snooze", "wake", "mark-late", "mark-soon", "mark-warn", "mark-mention"].map(String::from))
        .collect();
    let templates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("templates");
    for entry in std::fs::read_dir(templates)? {
        let text = std::fs::read_to_string(entry?.path())?;
        for part in text.split("waqf-icons.svg#").skip(1) {
            let id: String = part.chars().take_while(|c| c.is_ascii_lowercase() || *c == '-').collect();
            if !id.is_empty() && !id.ends_with('-') {
                wanted.push(id);
            }
        }
    }
    assert!(wanted.len() > 9, "les gabarits utilisent des icônes : {wanted:?}");
    for id in wanted {
        assert!(sprite.contains(&format!(r#"<symbol id="{id}" viewBox="0 0 16 16">"#)), "icône absente : {id}");
    }
    Ok(())
}

/// Audit du 22 déc. 2026 (E5) : tout élément qui écrit (`hx-post`) porte `hx-sync` et laisse tomber un second envoi
/// pendant le premier ; par défaut, htmx 4 le met en attente et l'envoie ensuite. Remplacent : le battement de présence,
/// et l'aperçu d'un fichier de réglages, qui n'enregistre rien (le dernier fichier choisi compte).
#[test]
fn ac_p1_t10_every_writing_form_drops_a_second_submit() -> R<()> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("templates");
    let (mut seen, mut missing) = (0, Vec::new());
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let text = std::fs::read_to_string(&path)?;
        for (at, _) in text.match_indices("hx-post=") {
            let start = text.get(..at).and_then(|before| before.rfind('<')).ok_or("balise sans début")?;
            let tag = text.get(start..).and_then(|tag| tag.lines().next()).unwrap_or_default();
            let latest = [r#"id="presence""#, r#"hx-post="/admin/settings-file/review""#];
            let sync = if latest.iter().any(|mark| tag.contains(mark)) { "this:replace" } else { "this:drop" };
            // Attribut cherché avant l'élément suivant de la même ligne.
            let own = tag.get(1..).and_then(|rest| rest.split('<').next()).unwrap_or_default();
            if !own.contains(&format!(r#"hx-sync="{sync}""#)) {
                missing.push(format!("{} : {}", path.display(), own.chars().take(90).collect::<String>()));
            }
            seen += 1;
        }
    }
    assert!(seen >= 30, "gabarits introuvables : {seen}");
    assert!(missing.is_empty(), "sans hx-sync : {missing:#?}");
    Ok(())
}

/// La feuille des polices (P1-T21a) est servie avec son empreinte SRI et ne nomme que des fichiers de l'application :
/// chaque `url(` pointe vers `/static/`, aucune adresse externe, et `waqf.css` reste sans `url(`. Chaque famille est
/// découpée par écriture (un jeu n'est téléchargé que s'il sert) et l'interface prend Readex Pro, puis le système.
#[tokio::test]
async fn ac_p1_t21_fonts_stylesheet_only_local_urls() -> R<()> {
    let (_, _, html) = get("/", None).await?;
    let (status, headers, css) = get("/static/waqf-fonts.css", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "text/css; charset=utf-8");
    let integrity = format!("sha384-{}", BASE64.encode(&Sha384::digest(css.as_bytes())));
    let tag = format!(r#"<link rel="stylesheet" href="/static/waqf-fonts.css" integrity="{integrity}">"#);
    assert!(html.contains(&tag), "balise attendue : {tag}");
    assert_eq!(css.matches("@font-face").count(), 4, "Readex Pro en trois jeux, Plex Mono en un");
    assert_eq!(css.matches("url(").count(), css.matches("url(\"/static/").count(), "url locales seulement");
    assert_eq!(css.matches("font-display: swap").count(), 4);
    assert_eq!(css.matches("unicode-range:").count(), 4, "chaque jeu limité à son écriture");
    for family in [r#"font-family: "Readex Pro""#, r#"font-family: "Plex Mono""#] {
        assert!(css.contains(family), "{family} déclarée");
    }
    for forbidden in ["http:", "https:", "//", "@import", "data:", "Plex Sans"] {
        assert!(!css.contains(forbidden), "{forbidden} interdit dans waqf-fonts.css");
    }
    let (_, _, main) = get("/static/waqf.css", None).await?;
    assert!(
        main.contains(r#"--outil: "Readex Pro", "Segoe UI", system-ui, sans-serif;"#),
        "police puis repli sur le système"
    );
    assert!(main.contains("font-family: var(--outil);"), "le corps de page prend la police de l'outil");
    assert!(!main.contains("IBM Plex Sans"), "l'ancienne police n'est plus nommée");
    Ok(())
}

/// Jetons de design (P1-T21a) : les couleurs, caractères, mesures et durées de `waqf.css` sont exactement ceux de la
/// référence `docs/design/jetons.json`, en clair (`:root`) et en sombre (`prefers-color-scheme: dark`). Un jeton changé
/// d'un seul côté fait échouer ce test : le dossier de design et l'application ne divergent pas.
#[tokio::test]
async fn ac_p1_t21_tokens_match_design_reference() -> R<()> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/design/jetons.json");
    let reference: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    let (_, _, css) = get("/static/waqf.css", None).await?;
    let css = without_comments(&css);
    let light = css.split_once(":root {").and_then(|(_, rest)| rest.split_once('}')).map(|(block, _)| block);
    let dark = css
        .split_once("@media (prefers-color-scheme: dark) {")
        .and_then(|(_, rest)| rest.split_once(":root {"))
        .and_then(|(_, rest)| rest.split_once('}'))
        .map(|(block, _)| block);
    for (theme, block) in [("clair", light), ("sombre", dark)] {
        let block = block.ok_or(format!("bloc de jetons {theme} absent de waqf.css"))?;
        let declared: std::collections::HashMap<String, String> = block
            .split(';')
            .filter_map(|line| line.trim().split_once(':'))
            .filter(|(name, _)| name.trim_start().starts_with("--"))
            .map(|(name, value)| (name.trim().to_owned(), squeeze(value)))
            .collect();
        let tokens = reference.get(theme).and_then(|v| v.as_object()).ok_or(format!("jetons {theme} absents"))?;
        assert!(tokens.len() > 20, "{theme} : référence trop courte");
        for (name, value) in tokens {
            let value = value.as_str().ok_or(format!("{name} : valeur texte attendue"))?;
            assert_eq!(declared.get(&format!("--{name}")), Some(&squeeze(value)), "{theme} : jeton --{name}");
        }
        if theme == "clair" {
            // Pas de jeton du côté de la feuille seulement : le bloc des jetons ne déclare que ceux de la référence.
            for name in declared.keys() {
                assert!(tokens.contains_key(name.trim_start_matches('-')), "{name} absent de jetons.json");
            }
        }
    }
    // Un jeton n'est déclaré qu'à sa place (une fois, deux s'il a une valeur sombre, et les deux durées une fois de plus à 0 ms
    // pour « réduire les animations ») : aucune règle plus loin ne le remplace.
    let light = reference.get("clair").and_then(|v| v.as_object()).ok_or("jetons clairs absents")?;
    let dark = reference.get("sombre").and_then(|v| v.as_object()).ok_or("jetons sombres absents")?;
    for name in light.keys() {
        let expected =
            usize::from(dark.contains_key(name)) + usize::from(["vite", "pose"].contains(&name.as_str())) + 1;
        assert_eq!(css.matches(&format!("--{name}:")).count(), expected, "--{name} déclaré ailleurs dans waqf.css");
    }
    Ok(())
}

/// Contrastes de la direction (P1-T22a, DIRECTION §3) : chaque couple texte et fond utilisé atteint 4,5:1 (WCAG 2.2 AA), et
/// le trait d'un champ 3:1, en clair comme en sombre. Une couleur trop pâle échoue ici, avant le navigateur.
#[test]
fn ac_p1_t22_token_contrasts_pass_aa() -> R<()> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/design/jetons.json");
    let reference: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    let text = [
        ("encre", ["papier", "lettre", "cote", "action-fond", "prudence-fond", "fait-fond", "alerte-fond"].as_slice()),
        ("encre-2", ["papier", "lettre", "cote", "action-fond"].as_slice()),
        ("encre-3", ["papier", "lettre", "cote"].as_slice()),
        ("action", ["papier", "lettre", "cote", "action-fond"].as_slice()),
        ("sur-action", ["action", "action-fort"].as_slice()),
        ("alerte", ["papier", "lettre", "cote", "alerte-fond"].as_slice()),
        ("prudence", ["papier", "prudence-fond"].as_slice()),
        ("ia", ["papier", "ia-fond"].as_slice()),
        ("fait", ["papier", "lettre", "fait-fond"].as_slice()),
        ("sur-nuit", ["nuit", "nuit-2"].as_slice()),
        ("sur-nuit-2", ["nuit", "nuit-2"].as_slice()),
    ];
    for theme in ["clair", "sombre"] {
        let tokens = reference.get(theme).ok_or("thème absent")?;
        let light = |name: &str| -> R<f64> {
            let hex = tokens.get(name).and_then(|v| v.as_str()).ok_or(format!("{theme} : {name} absent"))?;
            luminance(hex.trim_start_matches('#'))
        };
        let ratio = |a: &str, b: &str| -> R<f64> {
            let (a, b) = (light(a)?, light(b)?);
            Ok((a.max(b) + 0.05) / (a.min(b) + 0.05))
        };
        for (ink, grounds) in text {
            for ground in grounds {
                let r = ratio(ink, ground)?;
                assert!(r >= 4.5, "{theme} : {ink} sur {ground} = {r:.2}");
            }
        }
        for line in ["trait", "action"] {
            let r = ratio(line, "papier")?;
            assert!(r >= 3.0, "{theme} : {line} sur papier = {r:.2}");
        }
    }
    Ok(())
}

/// Luminance relative d'une couleur `RRGGBB` (WCAG 2.2).
fn luminance(hex: &str) -> R<f64> {
    let channel = |at: usize| -> R<f64> {
        let value = u8::from_str_radix(hex.get(at..at + 2).ok_or("couleur courte")?, 16)?;
        let c = f64::from(value) / 255.0;
        Ok(if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) })
    };
    Ok(0.2126 * channel(0)? + 0.7152 * channel(2)? + 0.0722 * channel(4)?)
}

/// Feuille sans ses commentaires (un commentaire peut contenir « : » ou « ; »).
fn without_comments(css: &str) -> String {
    let mut out = String::new();
    let mut rest = css;
    while let Some((before, after)) = rest.split_once("/*") {
        out.push_str(before);
        rest = after.split_once("*/").map_or("", |(_, tail)| tail);
    }
    out.push_str(rest);
    out
}

/// Valeur CSS comparable : sans espaces, en minuscules (`#FCFBF8` et `#fcfbf8` sont la même couleur).
fn squeeze(value: &str) -> String {
    value.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase()
}

/// Santé simulée : ces tâches sont muettes à partir de l'instant donné.
struct StalledFrom(domain::Timestamp, Vec<&'static str>);

impl domain::ports::TaskHealth for StalledFrom {
    fn stalled(&self, now: domain::Timestamp) -> Vec<&'static str> {
        if now >= self.0 { self.1.clone() } else { Vec::new() }
    }
}

async fn tasksz(app: Router) -> R<(StatusCode, Vec<u8>)> {
    let res = app.oneshot(Request::get("/tasksz").body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, to_bytes(res.into_body(), 1 << 10).await?.to_vec()))
}

/// Sonde interne des tâches de fond (P1-T18b) : `ok`, ou 503 avec les noms des tâches muettes à l'heure de l'horloge
/// injectée. Elle ne touche pas la base (pool jamais connecté ici) et `/readyz` n'en dépend pas.
#[tokio::test]
async fn ac_p1_t18_tasks_probe_names_stalled_tasks() -> R<()> {
    assert_eq!(tasksz(app()?).await?, (StatusCode::OK, b"ok".to_vec()), "sans tâche de fond : rien à signaler");
    let at = |micros: i64| domain::Timestamp::from_unix_micros(micros);
    let with = |now: i64| -> R<Router> {
        let options = sqlx::postgres::PgPoolOptions::new().acquire_timeout(domain::limits::DB_ACQUIRE_TIMEOUT);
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
        let pool = options.connect_lazy("postgres://inutilisee@127.0.0.1:1/aucune")?;
        let clock = std::sync::Arc::new(testkit::FakeClock::new(at(now)?));
        let tasks = std::sync::Arc::new(StalledFrom(at(2_000_000)?, vec!["releve", "envoi"]));
        Ok(web::router_with_tasks(settings, pool, clock, tasks, web::Shared::default(), web::Options::default())?)
    };
    assert_eq!(tasksz(with(1_999_999)?).await?, (StatusCode::OK, b"ok".to_vec()));
    assert_eq!(tasksz(with(2_000_000)?).await?, (StatusCode::SERVICE_UNAVAILABLE, b"releve,envoi".to_vec()));
    Ok(())
}

/// Jeton du canari (P2-T17) : tiré de l'aléa du système, donc jamais nul et jamais deux fois le même.
#[test]
fn ac_p2_t17_probe_tokens_come_from_the_system_rng() -> R<()> {
    let (first, second) = (web::probe_token()?, web::probe_token()?);
    assert_ne!(first.as_bytes(), second.as_bytes());
    assert_ne!(first.as_bytes(), &[0; domain::limits::CANARY_TOKEN_BYTES]);
    Ok(())
}
