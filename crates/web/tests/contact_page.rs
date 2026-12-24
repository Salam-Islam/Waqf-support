//! P3-T2a : page du formulaire du site (F-WIDGET-2, 3 et 7, ADR 0024), à travers le routeur. Une page de l'outil, montrée
//! dans un cadre par les sites admis seulement ; le script ne fait que transporter. Le parcours est dans `e2e/`.

use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use domain::contact_form::DisposableDomains;
use domain::proof_of_work::Difficulty;
use domain::{EmailAddress, limits};
use sha2::{Digest, Sha384};
use web::client_ip::ClientIpSource;
use web::{ContactForm, CsrfKey, IpHashKey, PrivacyUrl, PublicOrigin, Settings};

use tower::ServiceExt;

type R<T = ()> = Result<T, Box<dyn Error>>;

const OWN: &str = "https://support.example.org";
const MAILBOX: &str = "aide@example.org";
const PRIVACY: &str = "https://www.example.org/vie-privee?a=1&b=2";
const FORM: &str = "/w/v1/form";

fn settings() -> R<Settings> {
    let origin = PublicOrigin::parse(OWN)?;
    Ok(Settings {
        client_ip: ClientIpSource::parse("proxy", &origin)?,
        public_origin: origin,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: domain::response::AllowedLinks::default(),
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    })
}

/// La page n'ouvre jamais la base : celle-ci n'existe pas.
fn no_database() -> R<sqlx::PgPool> {
    let options = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(50));
    Ok(options.connect_lazy("postgres://inutilisee@127.0.0.1:1/aucune")?)
}

fn app(sites: &[&str]) -> R<Router> {
    let sites: Vec<String> = sites.iter().map(|site| (*site).to_owned()).collect();
    let form = ContactForm::new(
        ContactForm::origins(&sites)?,
        DisposableDomains::default(),
        Difficulty::default(),
        EmailAddress::parse(MAILBOX)?,
        PrivacyUrl::parse(PRIVACY)?,
    );
    Ok(web::router_with_contact_form(settings()?, no_database()?, Arc::new(web::SystemClock), form)?)
}

async fn get(app: &Router, uri: &str, lang: &str) -> R<(StatusCode, HeaderMap, String)> {
    let req = Request::get(uri).header(header::ACCEPT_LANGUAGE, lang).header(header::COOKIE, "__Host-waqf-lang=en");
    let (parts, body) = app.clone().oneshot(req.body(Body::empty())?).await?.into_parts();
    Ok((parts.status, parts.headers, String::from_utf8(to_bytes(body, 1 << 20).await?.to_vec())?))
}

/// Éteint (le réglage par défaut) : la page n'existe pas.
#[tokio::test]
async fn ac_p3_t2_form_page_is_404_unless_enabled() -> R {
    let off = web::router(settings()?, no_database()?, Arc::new(web::SystemClock))?;
    assert_eq!(get(&off, FORM, "fr").await?.0, StatusCode::NOT_FOUND);
    assert_eq!(get(&app(&[])?, FORM, "fr").await?.0, StatusCode::OK);
    Ok(())
}

/// Seuls notre site et ceux de `widget_origins` peuvent montrer la page ; elle seule, et rien d'autre de l'outil.
#[tokio::test]
async fn ac_p3_t2_only_allowed_sites_can_frame() -> R {
    let app = app(&["https://www.example.org", "https://ecran.example.org:8443"])?;
    let (_, headers, _) = get(&app, FORM, "fr").await?;
    assert_eq!(
        headers[header::CONTENT_SECURITY_POLICY],
        "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; img-src data:; connect-src 'self'; \
         base-uri 'none'; form-action 'none'; upgrade-insecure-requests; require-trusted-types-for 'script'; \
         trusted-types 'none'; frame-ancestors 'self' https://www.example.org https://ecran.example.org:8443"
    );
    assert_eq!(headers[header::REFERRER_POLICY], "strict-origin-when-cross-origin");
    assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert!(!headers.contains_key(header::X_FRAME_OPTIONS), "elle interdirait le cadre");
    for other in ["/login", "/w/v1/track/01010101010101010101010101010101"] {
        let (_, headers, _) = get(&app, other, "fr").await?;
        assert!(headers[header::CONTENT_SECURITY_POLICY].to_str()?.contains("frame-ancestors 'none'"), "{other}");
    }
    let (_, headers, _) = get(&self::app(&[])?, FORM, "fr").await?;
    assert!(headers[header::CONTENT_SECURITY_POLICY].to_str()?.ends_with("frame-ancestors 'self'"));
    Ok(())
}

/// La langue demandée par le site, sinon celle du navigateur ; jamais celle du cookie d'un agent.
#[tokio::test]
async fn ac_p3_t2_form_speaks_the_language_of_the_site() -> R {
    let app = app(&[])?;
    for (uri, browser, lang, dir, title) in [
        (FORM, "fr", "fr", "ltr", "Écrire au support"),
        (FORM, "ar-MA,ar;q=0.9", "ar", "rtl", "راسل فريق الدعم"),
        (FORM, "de", "fr", "ltr", "Écrire au support"),
        ("/w/v1/form?lang=ar", "fr", "ar", "rtl", "راسل فريق الدعم"),
        ("/w/v1/form?x=1&lang=en", "ar", "en", "ltr", "Write to support"),
        ("/w/v1/form?lang=xx", "ar", "ar", "rtl", "راسل فريق الدعم"),
    ] {
        let (status, _, html) = get(&app, uri, browser).await?;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains(&format!(r#"<html lang="{lang}" dir="{dir}">"#)), "{uri} {browser} : {html}");
        assert!(html.contains(&format!("<h1>{title}</h1>")), "{uri} {browser} : {html}");
        let here = format!(r#"href="?lang={lang}" lang="{lang}" hreflang="{lang}" dir="{dir}" aria-current="page""#);
        assert!(html.contains(&here) && html.matches("aria-current").count() == 1, "{html}");
        assert_eq!(html.matches("hreflang=").count(), 3);
    }
    Ok(())
}

/// Mention d'information (F-WIDGET-3), adresse où écrire sans JavaScript, limites du serveur ; ni cookie, ni jeton.
#[tokio::test]
async fn ac_p3_t2_form_informs_and_carries_no_secret() -> R {
    let (_, headers, html) = get(&app(&[])?, FORM, "fr").await?;
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert!(headers.get(header::SET_COOKIE).is_none());
    assert!(!html.to_lowercase().contains("csrf"));
    assert!(html.contains(r#"<meta name="robots" content="noindex, nofollow">"#));
    let link = r#"<a href="https://www.example.org/vie-privee?a=1&#38;b=2" target="_blank" rel="noopener">"#;
    assert!(html.contains("intérêt légitime") && html.contains(link), "{html}");
    let none = html.split(r#"<p id="sans-script" class="retard">"#).nth(1).and_then(|rest| rest.split("</p>").next());
    let none = none.ok_or("sans script")?;
    assert!(none.contains("JavaScript") && none.contains(MAILBOX), "{none}");
    let wait = limits::WIDGET_UPLOAD_MAX + 3 * limits::WIDGET_REQUEST_TIMEOUT;
    for (name, value) in [
        ("max-chars", limits::WIDGET_MAX_MESSAGE_CHARS),
        ("max-files", limits::WIDGET_MAX_ATTACHMENTS),
        ("max-bytes", limits::WIDGET_MAX_ATTACHMENTS_BYTES),
        ("timeout", usize::try_from(wait.as_millis())?),
        ("challenge-timeout", usize::try_from((2 * limits::WIDGET_REQUEST_TIMEOUT).as_millis())?),
    ] {
        assert!(html.contains(&format!(r#"data-{name}="{value}""#)), "{name} : {html}");
    }
    // Aucun message sans traduction : son identifiant serait affiché tel quel.
    assert!(!html.contains(">form-") && !html.contains("\"form-") && !html.contains("contact-form-"), "{html}");
    Ok(())
}

/// AC-WIDGET-2 : les scripts de la page, sous leur empreinte, en tout sous 30 Kio ; ni stockage, ni HTML inséré, ni code
/// évalué (ADR 0024, règle 6).
#[tokio::test]
async fn ac_p3_t2_scripts_under_30kib() -> R {
    let app = app(&[])?;
    let (_, _, html) = get(&app, FORM, "fr").await?;
    let mut total = 0;
    for tag in html.split("<script").skip(1) {
        let path = tag.split("src=\"").nth(1).and_then(|rest| rest.split('"').next()).ok_or("script en ligne")?;
        let (status, headers, body) = get(&app, path, "fr").await?;
        assert_eq!(
            (status, &headers[header::CONTENT_TYPE].to_str()?),
            (StatusCode::OK, &"text/javascript; charset=utf-8")
        );
        let hash = data_encoding::BASE64.encode(&Sha384::digest(&body));
        assert!(tag.contains(&format!(r#"integrity="sha384-{hash}""#)), "{path} : sha384-{hash}");
        total += body.len();
        for forbidden in [
            "Storage",
            "cookie",
            "indexedDB",
            "innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "eval(",
            "Function(",
            "import",
        ] {
            assert!(!body.contains(forbidden), "{path} : {forbidden}");
        }
    }
    assert!(total > 0 && total < 30 * 1024, "{total} octets");
    Ok(())
}

/// La politique de confidentialité est une adresse web complète, en https.
#[test]
fn ac_p3_t2_privacy_url_is_a_web_address() {
    assert!(PrivacyUrl::parse(PRIVACY).is_ok() && PrivacyUrl::parse("https://example.org").is_ok());
    for bad in [
        "",
        "/vie-privee",
        "http://example.org/a",
        "javascript:alert(1)",
        "https://u:p@example.org/",
        "https://u@example.org/",
    ] {
        assert!(PrivacyUrl::parse(bad).is_err(), "{bad}");
    }
}
