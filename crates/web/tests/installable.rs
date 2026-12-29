//! P2-T12 : l'outil s'installe sur un téléphone (F-INBOX-6). Manifeste, icônes, page « pas de connexion » et service worker.
//! Ce que le service worker fait dans un navigateur se vérifie dans `e2e/tests/telephone.spec.ts`.

use std::error::Error;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use data_encoding::BASE64;
use serde_json::Value;
use sha2::{Digest, Sha384};
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";

fn app() -> R<Router> {
    // Ces adresses ne lisent pas la base : pool paresseux, jamais connecté (port 1 fermé).
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(domain::limits::DB_ACQUIRE_TIMEOUT)
        .connect_lazy("postgres://inutilisee@127.0.0.1:1/aucune")?;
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

async fn get(path: &str, cookie: &str) -> R<(StatusCode, HeaderMap, Vec<u8>)> {
    let request = Request::get(path).header(header::ACCEPT_LANGUAGE, "fr").header(header::COOKIE, cookie);
    let (parts, body) = app()?.oneshot(request.body(Body::empty())?).await?.into_parts();
    Ok((parts.status, parts.headers, to_bytes(body, 1 << 20).await?.to_vec()))
}

async fn text(path: &str, cookie: &str) -> R<(HeaderMap, String)> {
    let (status, headers, body) = get(path, cookie).await?;
    assert_eq!(status, StatusCode::OK, "{path}");
    assert!(!headers.contains_key(header::SET_COOKIE), "{path} ne pose aucun cookie");
    Ok((headers, String::from_utf8(body)?))
}

/// Le manifeste nomme l'outil dans la langue du navigateur, s'ouvre sans barre d'adresse sur les demandes, et chacune de
/// ses icônes existe à la taille dite.
#[tokio::test]
async fn ac_p2_t12_manifest_makes_the_tool_installable() -> R {
    let (headers, body) = text("/manifest.webmanifest", "").await?;
    assert_eq!(headers[header::CONTENT_TYPE], "application/manifest+json");
    let manifest: Value = serde_json::from_str(&body)?;
    for (key, expected) in [
        ("name", "Waqf Support"),
        ("lang", "fr"),
        ("dir", "ltr"),
        ("id", "/"),
        ("scope", "/"),
        ("start_url", "/inbox"),
        ("display", "standalone"),
    ] {
        assert_eq!(manifest[key], expected, "{key}");
    }
    let icons = manifest["icons"].as_array().ok_or("aucune icône")?;
    for (size, purpose) in [(192_u32, "any"), (512, "any"), (512, "maskable")] {
        let sizes = format!("{size}x{size}");
        let icon = icons.iter().find(|i| i["sizes"] == sizes.as_str() && i["purpose"] == purpose);
        let src = icon.and_then(|i| i["src"].as_str()).ok_or_else(|| format!("icône {sizes} {purpose} absente"))?;
        let (status, headers, png) = get(src, "").await?;
        assert_eq!((status, headers[header::CONTENT_TYPE].to_str()?), (StatusCode::OK, "image/png"), "{src}");
        // En-tête PNG : signature et bloc IHDR (16 octets), puis largeur et hauteur.
        let edge = size.to_be_bytes();
        assert_eq!(png.get(16..24), Some([edge, edge].concat().as_slice()), "taille réelle de {src}");
    }
    Ok(())
}

/// Chaque page de l'outil annonce le manifeste et l'icône de l'écran d'accueil d'un iPhone.
#[tokio::test]
async fn ac_p2_t12_pages_announce_the_manifest() -> R {
    let (status, _, html) = get("/", "").await?;
    let html = String::from_utf8(html)?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"<link rel="manifest" href="/manifest.webmanifest">"#), "{html}");
    assert!(html.contains(r#"<link rel="apple-touch-icon" href="/static/waqf-app-192.png">"#), "{html}");
    Ok(())
}

/// Le service worker garde `/offline` et les feuilles de style que cette page nomme, lues comme il les lit : deux fichiers de
/// `/static/`, chacun avec l'empreinte du fichier servi. Ce qu'il garde vraiment : `ac_p2_t12_nothing_read_is_kept_on_the_phone_e2e`.
#[tokio::test]
async fn ac_p2_t12_offline_page_names_its_styles() -> R {
    let (headers, script) = text("/sw.js", "").await?;
    assert_eq!(headers[header::CONTENT_TYPE], "text/javascript; charset=utf-8");
    assert_eq!(headers[header::CACHE_CONTROL], "no-cache");
    assert!(script.contains(r#"const OFFLINE = "/offline";"#), "{script}");
    let (_, page) = text("/offline", "").await?;
    let mut files = Vec::new();
    for link in page.split(r#"href="/static/"#).skip(1) {
        let (name, rest) = link.split_once(r#".css" integrity=""#).ok_or("feuille de style sans empreinte")?;
        let (integrity, _) = rest.split_once('"').ok_or("empreinte mal écrite")?;
        let (status, _, body) = get(&format!("/static/{name}.css"), "").await?;
        assert_eq!(status, StatusCode::OK, "{name}");
        assert_eq!(integrity, format!("sha384-{}", BASE64.encode(&Sha384::digest(&body))), "{name}");
        files.push(name);
    }
    assert_eq!(files, ["waqf-fonts", "waqf"]);
    Ok(())
}

/// Le script est le même dans toutes les langues : quand il change, le navigateur remplace le service worker pendant
/// l'ouverture d'une page, et cette page pouvait rester bloquée.
#[tokio::test]
async fn ac_p2_t12_service_worker_never_depends_on_the_language() -> R {
    let (_, french) = text("/sw.js", "__Host-waqf-lang=fr").await?;
    let (_, arabic) = text("/sw.js", "__Host-waqf-lang=ar").await?;
    assert_eq!(french, arabic);
    assert_eq!(french, include_str!("../static/waqf-hors-ligne.js"), "rien n'y est ajouté par le serveur");
    Ok(())
}

/// Hors réseau : une page dans la langue choisie par l'agent, sans script, sans jeton ni rien de personnel, et la même pour
/// tous.
#[tokio::test]
async fn ac_p2_t12_offline_page_says_it_in_the_chosen_language() -> R {
    let (_, french) = text("/offline", "").await?;
    assert!(french.contains(r#"<html lang="fr" dir="ltr">"#) && french.contains("Pas de connexion"), "{french}");
    assert!(french.contains(r#"<a class="button" href="">"#), "rouvrir la page demandée : {french}");
    for absent in ["<script", "csrf", "<form"] {
        assert!(!french.contains(absent), "{absent} : {french}");
    }
    let (_, page) = text("/offline", "__Host-waqf-lang=ar").await?;
    assert!(page.contains(r#"<html lang="ar" dir="rtl">"#), "{page}");
    Ok(())
}
