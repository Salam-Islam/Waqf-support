//! P5-T4a : page du parcours du bot (F-BOT-2, F-WIDGET-8, AC-BOT-6, AC-BOT-11, ADR 0024), à travers le routeur, avec le bot
//! d'exemple. La page n'ouvre jamais la base : celle de ces tests n'existe pas. Le parcours au clavier est dans `e2e/`.

use std::collections::BTreeSet;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use domain::contact_form::DisposableDomains;
use domain::proof_of_work::Difficulty;
use domain::{EmailAddress, limits};
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{BotSource, ContactForm, CsrfKey, IpHashKey, PrivacyUrls, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const BOT: &str = "/w/v1/bot";
const SITE: &str = "https://www.example.org";

fn app(form: bool, bot: BotSource) -> R<Router> {
    let origin = PublicOrigin::parse("https://support.example.org")?;
    let settings = Settings {
        client_ip: ClientIpSource::parse("proxy", &origin)?,
        public_origin: origin,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: domain::response::AllowedLinks::default(),
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    };
    let options = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(50));
    let pool = options.connect_lazy("postgres://inutilisee@127.0.0.1:1/aucune")?;
    let desk = ContactForm::new(
        ContactForm::origins(&[SITE.to_owned()])?,
        DisposableDomains::default(),
        Difficulty::default(),
        EmailAddress::parse("aide@example.org")?,
        Some(PrivacyUrls::parse("https://www.example.org/vie-privee", None, None)?),
    );
    Ok(web::router_with_bot(settings, pool, Arc::new(web::SystemClock), form.then_some(desk), (bot, None))?)
}

async fn get(app: &Router, uri: &str, cookie: &str) -> R<(StatusCode, HeaderMap, String)> {
    let req = Request::get(uri)
        .header(header::ACCEPT_LANGUAGE, "fr")
        .header(header::COOKIE, cookie)
        .header("x-waqf-client-ip", "192.0.2.7");
    let (parts, body) = app.clone().oneshot(req.body(Body::empty())?).await?.into_parts();
    Ok((parts.status, parts.headers, String::from_utf8(to_bytes(body, 1 << 20).await?.to_vec())?))
}

async fn example(uri: &str) -> R<String> {
    let (status, _, html) = get(&app(true, BotSource::Example)?, uri, "").await?;
    assert_eq!(status, StatusCode::OK, "{uri}");
    Ok(html)
}

/// Les valeurs d'un attribut, dans l'ordre de la page.
fn values<'a>(html: &'a str, attribute: &str) -> Vec<&'a str> {
    let start = format!(" {attribute}=\"");
    html.split(start.as_str()).skip(1).filter_map(|rest| rest.split('"').next()).collect()
}

/// Bot éteint (le réglage par défaut) : le formulaire, dans la langue demandée, sans dire pourquoi. Formulaire éteint : rien.
#[tokio::test]
async fn ac_p5_t4_fail_closed_to_form() -> R {
    assert_eq!(BotSource::default(), BotSource::Off);
    for (value, source) in [("off", BotSource::Off), ("example", BotSource::Example), ("live", BotSource::Live)] {
        assert_eq!(BotSource::parse(value)?, source);
    }
    for bad in ["", "live ", "Example"] {
        assert!(BotSource::parse(bad).is_err(), "{bad}");
    }
    let off = app(true, BotSource::Off)?;
    for (uri, form) in [("", "fr"), ("?lang=ar&page=/aide", "ar"), ("?lang=xx", "fr")] {
        let (status, headers, body) = get(&off, &format!("{BOT}{uri}"), "").await?;
        assert_eq!(status, StatusCode::SEE_OTHER, "{uri}");
        assert_eq!(headers[header::LOCATION], format!("/w/v1/form?lang={form}"));
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert!(body.is_empty(), "{body}");
    }
    for bot in [BotSource::Off, BotSource::Example] {
        assert_eq!(get(&app(false, bot)?, BOT, "").await?.0, StatusCode::NOT_FOUND);
    }
    Ok(())
}

/// Tous les écrans sont dans la page, le premier écrit en dernier ; chaque lien mène à un écran de la page ou au formulaire.
#[tokio::test]
async fn ac_p5_t4_every_link_leads_somewhere() -> R {
    let html = example(BOT).await?;
    let ids: Vec<&str> = values(&html, "id").into_iter().filter(|id| id.starts_with('e')).collect();
    // L'accueil, cinq thèmes, sept réponses et l'écran « C'est réglé » au moins.
    assert!(ids.len() >= 14, "{ids:?}");
    assert_eq!(ids.last(), Some(&"e0"));
    assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), ids.len(), "une adresse par écran");
    let mut reached = BTreeSet::from(["e0"]);
    for href in values(&html, "href") {
        if let Some(screen) = href.strip_prefix('#') {
            assert!(ids.contains(&screen), "{href}");
            reached.insert(screen);
        }
    }
    assert_eq!(reached, ids.iter().copied().collect(), "aucun écran perdu");
    assert!(html.contains(r#"<a href="/w/v1/form?lang=fr" class="fixe">Écrire à l’équipe</a>"#), "{html}");
    for text in ["Bonjour et bienvenue.", "Que voulez-vous faire avec votre compte ?", "Débranchez l&#39;appareil"] {
        assert!(html.contains(text), "{text}");
    }
    Ok(())
}

/// AC-BOT-6 : aucun moteur. Le seul script est celui de l'accueil, qui ne lit ni n'écrit la page, et la page n'a aucune règle.
#[tokio::test]
async fn ac_p5_t4_component_has_no_engine() -> R {
    let html = example(BOT).await?;
    assert_eq!(html.matches("<script").count(), 1);
    let src = values(&html, "src");
    assert!(matches!(src.as_slice(), [one] if one.starts_with("/static/waqf-accueil.")), "{src:?}");
    for word in ["flow", "block", "topic", "sensitive", "ordinary", "0193b5f0", "data-", "<template", "<form", "<style"]
    {
        assert!(!html.contains(word), "{word}");
    }
    Ok(())
}

/// Le script n'insère rien et n'évalue rien, et la page l'interdit aussi (types de confiance, aucun formulaire).
#[tokio::test]
async fn ac_p5_t4_component_has_no_html_sink() -> R {
    let script = include_str!("../static/waqf-accueil.js");
    for sink in ["innerHTML", "outerHTML", "insertAdjacent", "document.", "eval", "Function(", "fetch", "location"] {
        assert!(!script.contains(sink), "{sink}");
    }
    let (_, headers, html) = get(&app(true, BotSource::Example)?, BOT, "").await?;
    assert_eq!(
        headers[header::CONTENT_SECURITY_POLICY],
        "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; img-src data:; base-uri 'none'; \
         form-action 'self'; upgrade-insecure-requests; require-trusted-types-for 'script'; trusted-types 'none'; \
         frame-ancestors 'self' https://www.example.org"
    );
    assert_eq!(headers[header::REFERRER_POLICY], "strict-origin-when-cross-origin");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    for inline in ["style", "onclick", "onload", "srcdoc"] {
        assert!(values(&html, inline).is_empty(), "{inline}");
    }
    Ok(())
}

/// AC-BOT-11 : la page est la même pour un agent connecté et pour un inconnu, et ne pose aucun cookie.
#[tokio::test]
async fn ac_p5_t4_public_ignores_session() -> R {
    let app = app(true, BotSource::Example)?;
    let (status, _, unknown) = get(&app, BOT, "").await?;
    assert_eq!(status, StatusCode::OK);
    let cookies = format!("__Host-waqf-session={}; __Host-waqf-lang=ar", "ab".repeat(32));
    let (_, headers, agent) = get(&app, BOT, &cookies).await?;
    assert!(unknown == agent, "même page");
    assert!(!headers.contains_key(header::SET_COOKIE));
    Ok(())
}

/// Le bot d'exemple se sert sans base : rien de ce qu'elle contient ne peut s'y glisser.
#[tokio::test]
async fn ac_p5_t4_example_source_ignores_database() -> R {
    assert!(example(BOT).await?.contains("Mon compte"));
    Ok(())
}

/// Arabe : la page va de droite à gauche, avec ses textes et ses boutons fixes ; la langue inconnue suit le navigateur.
#[tokio::test]
async fn ac_p5_t4_page_in_each_language() -> R {
    for (lang, dir, title, theme) in [
        ("fr", "ltr", "Poser une question", "Mon compte"),
        ("ar", "rtl", "طرح سؤال", "حسابي"),
        ("en", "ltr", "Ask a question", "My account"),
    ] {
        let html = example(&format!("{BOT}?lang={lang}")).await?;
        assert!(html.contains(&format!(r#"<html lang="{lang}" dir="{dir}">"#)), "{lang}");
        assert!(html.contains(&format!("<h1>{title}</h1>")) && html.contains(theme), "{lang}");
        assert!(html.contains(&format!(r#"href="/w/v1/form?lang={lang}""#)), "{lang}");
    }
    assert!(example(&format!("{BOT}?lang=xx")).await?.contains(r#"<html lang="fr""#));
    Ok(())
}

/// Changer de langue garde la page et le canal déclarés ; une page qui ne se lit pas est oubliée, jamais recopiée.
#[tokio::test]
async fn ac_p5_t4_language_link_keeps_the_visit() -> R {
    let html = example(&format!("{BOT}?lang=fr&page=/aide/app&channel=app")).await?;
    assert!(values(&html, "href").contains(&"?lang=ar&#38;page=%2Faide%2Fapp&#38;channel=app"), "{html}");
    let html = example(&format!("{BOT}?lang=fr&page=javascript:x%22%3E%3Cb%3E&channel=tv")).await?;
    assert!(values(&html, "href").contains(&"?lang=ar"), "{html}");
    assert!(!html.contains("javascript:"), "{html}");
    Ok(())
}

/// AC-BOT-17 : la page entière tient dans la limite des écrans, plus son cadre fixe.
#[tokio::test]
async fn ac_p5_t4_page_weight_bounded() -> R {
    for lang in ["fr", "ar", "en"] {
        let html = example(&format!("{BOT}?lang={lang}")).await?;
        let shell = html.split("<section").next().unwrap_or_default().len();
        assert!(shell < 4 * 1024, "cadre : {shell}");
        assert!(html.len() < limits::BOT_TABLE_MAX_BYTES, "{lang} : {}", html.len());
    }
    Ok(())
}

/// BOT §9 : la démonstration n'existe qu'avec le bot d'exemple. De là, chaque chemin vers le formulaire, repli compris, mène à
/// une page sans champ ni script d'envoi ; un vrai site, lui, garde le vrai formulaire.
#[tokio::test]
async fn ac_p5_t4_demo_never_creates_conversation() -> R {
    let app_on = app(true, BotSource::Example)?;
    for (lang, title) in [("fr", "Mosquée d’exemple"), ("ar", "مسجد تجريبي"), ("en", "Example mosque")] {
        let (status, headers, site) = get(&app_on, &format!("/demo?lang={lang}"), "").await?;
        assert_eq!(status, StatusCode::OK);
        assert!(site.contains(title) && site.contains(r#"<script src="/w/v1/button.js?demo" defer>"#), "{site}");
        assert!(headers[header::CONTENT_SECURITY_POLICY].to_str()?.contains("frame-ancestors 'none'"));
        let visit = format!("?lang={lang}&#38;page=%2Fdemo");
        for from in ["/w/v1/home", BOT] {
            let (status, _, html) = get(&app_on, &format!("{from}?lang={lang}&page=/demo"), "").await?;
            assert_eq!(status, StatusCode::OK, "{from}");
            let forms: Vec<&str> =
                values(&html, "href").into_iter().filter(|href| href.starts_with("/w/v1/form")).collect();
            assert!(!forms.is_empty(), "{from}");
            assert!(forms.iter().all(|href| href.ends_with("page=/demo")), "{from} : {forms:?}");
            assert!(html.contains(&visit), "{from} : la visite reste une démonstration");
        }
        let (_, _, form) = get(&app_on, &format!("/w/v1/form?lang={lang}&page=/demo"), "").await?;
        assert!(!form.contains("<form") && !form.contains("<input") && !form.contains("waqf-formulaire.js"), "{form}");
        assert!(form.contains(&format!("/w/v1/home{visit}")));
    }
    let (_, _, real) = get(&app_on, "/w/v1/form?lang=fr&page=/demo/autre", "").await?;
    assert!(real.contains("<form"), "un vrai site garde le formulaire");
    for (form, bot) in [(true, BotSource::Off), (true, BotSource::Live), (false, BotSource::Example)] {
        assert_eq!(get(&app(form, bot)?, "/demo", "").await?.0, StatusCode::NOT_FOUND, "{form} {bot:?}");
    }
    let (_, _, off) = get(&app(true, BotSource::Off)?, "/w/v1/form?lang=fr&page=/demo", "").await?;
    assert!(off.contains("<form"), "sans démonstration, `/demo` est une page comme une autre");
    // Repli du bot, limite de visites atteinte : la démonstration reste une démonstration.
    let mut last = StatusCode::OK;
    for _ in 0..200 {
        let (status, headers, _) = get(&app_on, &format!("{BOT}?lang=fr&page=/demo"), "").await?;
        last = status;
        if status == StatusCode::SEE_OTHER {
            assert_eq!(headers[header::LOCATION], "/w/v1/form?lang=fr&page=/demo");
            break;
        }
    }
    assert_eq!(last, StatusCode::SEE_OTHER);
    Ok(())
}
