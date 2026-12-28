//! P5-T4a : page du parcours du bot (F-BOT-2, F-WIDGET-8, AC-BOT-6, AC-BOT-11, ADR 0024), à travers le routeur, avec le bot
//! d'exemple. La page n'ouvre jamais la base : celle de ces tests n'existe pas. Le parcours au clavier est dans `e2e/`.

use std::collections::BTreeSet;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use domain::bot::graph::AnswerKind;
use domain::contact_form::DisposableDomains;
use domain::proof_of_work::Difficulty;
use domain::{EmailAddress, limits};
use sha2::{Digest, Sha384};
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{BotSource, ContactForm, CsrfKey, IpHashKey, PrivacyUrls, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const BOT: &str = "/w/v1/bot";
const LEAVING: &str = "Quitter cette page effacera ce que vous avez écrit. Appuyez de nouveau pour continuer.";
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

/// Un écran du parcours : `e` et son rang.
fn is_screen(id: &str) -> bool {
    id.strip_prefix('e').is_some_and(|rank| !rank.is_empty() && rank.bytes().all(|b| b.is_ascii_digit()))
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
    let ids: Vec<&str> = values(&html, "id").into_iter().filter(|id| is_screen(id)).collect();
    // L'accueil, cinq thèmes, sept réponses et l'écran « C'est réglé » au moins.
    assert!(ids.len() >= 14, "{ids:?}");
    assert_eq!(ids.last(), Some(&"e0"));
    assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), ids.len(), "une adresse par écran");
    let ids: BTreeSet<&str> = ids.into_iter().chain(["ecrire"]).collect();
    let mut reached = BTreeSet::from(["e0"]);
    for href in values(&html, "href") {
        if let Some(screen) = href.strip_prefix('#') {
            assert!(ids.contains(&screen), "{href}");
            reached.insert(screen);
        }
    }
    assert_eq!(reached, ids, "aucun écran perdu");
    assert!(html.contains(r##"<a href="#ecrire" data-tap="w" class="fixe">Écrire à l’équipe</a>"##), "{html}");
    for text in ["Bonjour et bienvenue.", "Que voulez-vous faire avec votre compte ?", "Débranchez l&#39;appareil"] {
        assert!(html.contains(text), "{text}");
    }
    Ok(())
}

/// AC-BOT-6 : aucun moteur. Deux scripts : l'un recopie les réponses du visiteur, l'autre envoie le formulaire ; la page n'a
/// aucune règle.
#[tokio::test]
async fn ac_p5_t4_component_has_no_engine() -> R {
    let html = example(BOT).await?;
    assert_eq!(html.matches("<script").count(), 2);
    assert_eq!(values(&html, "src"), ["/static/waqf-parcours.js", "/static/waqf-formulaire.js"]);
    let script = include_str!("../static/waqf-parcours.js");
    for word in ["flow", "block", "topic", "sensitive", "ordinary", "0193b5f0", "<template", "<style"] {
        assert!(!html.contains(word) && !script.contains(word), "{word}");
    }
    Ok(())
}

/// Les scripts n'insèrent aucun balisage et n'évaluent rien, et la page l'interdit aussi (types de confiance). Celui du parcours
/// n'appelle rien et ne garde rien hors de la page ; aucun formulaire ne part sans script.
#[tokio::test]
async fn ac_p5_t4_component_has_no_html_sink() -> R {
    let journey = include_str!("../static/waqf-parcours.js");
    for script in [journey, include_str!("../static/waqf-formulaire.js")] {
        for sink in ["innerHTML", "outerHTML", "insertAdjacent", "eval", "Function(", "document.write", "srcdoc"] {
            assert!(!script.contains(sink), "{sink}");
        }
        for store in ["localStorage", "sessionStorage", "indexedDB", "cookie", "caches"] {
            assert!(!script.contains(store), "{store}");
        }
    }
    for way in ["fetch", "XMLHttp", "sendBeacon", "WebSocket", "EventSource", "postMessage", "import", "window.open"] {
        assert!(!journey.contains(way), "{way}");
    }
    let (_, headers, html) = get(&app(true, BotSource::Example)?, BOT, "").await?;
    assert_eq!(
        headers[header::CONTENT_SECURITY_POLICY],
        "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; img-src data:; connect-src 'self'; \
         base-uri 'none'; form-action 'none'; upgrade-insecure-requests; require-trusted-types-for 'script'; trusted-types 'none'; \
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
        assert!(html.contains(&format!(r#"<a href="?lang={lang}">"#)), "{lang} : une autre demande repart du début");
    }
    assert!(example(&format!("{BOT}?lang=xx")).await?.contains(r#"<html lang="fr""#));
    Ok(())
}

/// P5-T9 : le visiteur choisit sa langue d'abord, invité dans chacune ; la sienne ouvre le parcours sans rien demander.
#[tokio::test]
async fn ac_p5_t9_language_chosen_before_the_journey() -> R {
    for (lang, own, other) in [("fr", "Français", "ar"), ("ar", "العربية", "fr")] {
        let html = example(&format!("{BOT}?lang={lang}")).await?;
        // Écrit après le premier écran du parcours : la feuille de style montre le dernier.
        let (before, choice) = html.split_once(r#"<section class="ecran" id="langue""#).ok_or("choix absent")?;
        assert!(before.contains(r#"id="e0""#) && !choice.contains("<section"), "{lang}");
        for (code, said) in [("fr", "Choisissez votre langue"), ("ar", "اختاروا لغتكم"), ("en", "Choose your language")]
        {
            assert_eq!(choice.matches(&format!(r#"<bdi lang="{code}">{said}</bdi>"#)).count(), 1, "{lang}, {code}");
        }
        assert!(choice.contains(&format!(r##"<a href="#e0" lang="{lang}""##)) && choice.contains(own), "{lang}");
        assert!(choice.contains(&format!(r#"<a href="?lang={other}#e0" lang="{other}""#)), "{lang}");
        assert!(!html.contains("waqf-apercu.js"), "le script de l'aperçu n'est pas pour le public");
    }
    Ok(())
}

/// Changer de langue garde la page et le canal déclarés ; une page qui ne se lit pas est oubliée, jamais recopiée.
#[tokio::test]
async fn ac_p5_t4_language_link_keeps_the_visit() -> R {
    let html = example(&format!("{BOT}?lang=fr&page=/aide/app&channel=app")).await?;
    assert!(values(&html, "href").contains(&"?lang=ar&#38;page=%2Faide%2Fapp&#38;channel=app#e0"), "{html}");
    let html = example(&format!("{BOT}?lang=fr&page=javascript:x%22%3E%3Cb%3E&channel=tv")).await?;
    assert!(values(&html, "href").contains(&"?lang=ar#e0"), "{html}");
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
        let form = html.split(r#"id="refus""#).next().unwrap_or_default().len() - shell;
        assert!(form < 6 * 1024, "formulaire : {form}");
        assert!(html.len() < limits::BOT_TABLE_MAX_BYTES, "{lang} : {}", html.len());
    }
    Ok(())
}

/// BOT §9 : la démonstration n'existe qu'avec le bot d'exemple. De là, chaque chemin vers le formulaire, repli compris, mène à
/// une page ou à un écran sans formulaire ni script d'envoi ; un vrai site, lui, garde le vrai formulaire.
#[tokio::test]
async fn ac_p5_t4_demo_never_creates_conversation() -> R {
    let app_on = app(true, BotSource::Example)?;
    for (lang, title) in [("fr", "Mosquée d’exemple"), ("ar", "مسجد تجريبي"), ("en", "Example mosque")] {
        let (status, headers, site) = get(&app_on, &format!("/demo?lang={lang}"), "").await?;
        assert_eq!(status, StatusCode::OK);
        assert!(site.contains(title) && site.contains(r#"<script src="/w/v1/button.js?demo" defer>"#), "{site}");
        assert!(headers[header::CONTENT_SECURITY_POLICY].to_str()?.contains("frame-ancestors 'none'"));
        let visit = format!("?lang={lang}&#38;page=%2Fdemo");
        let (status, _, home) = get(&app_on, &format!("/w/v1/home?lang={lang}&page=/demo"), "").await?;
        assert_eq!(status, StatusCode::OK);
        let forms: Vec<&str> =
            values(&home, "href").into_iter().filter(|href| href.starts_with("/w/v1/form")).collect();
        assert!(!forms.is_empty() && forms.iter().all(|href| href.ends_with("page=/demo")), "{forms:?}");
        let (_, headers, bot) = get(&app_on, &format!("{BOT}?lang={lang}&page=/demo"), "").await?;
        assert!(bot.contains(r#"id="ecrire""#) && !bot.contains("/w/v1/form"), "{bot}");
        assert!(!bot.contains("<form") && !bot.contains("waqf-formulaire.js"), "{bot}");
        assert!(!headers[header::CONTENT_SECURITY_POLICY].to_str()?.contains("connect-src"), "rien à appeler");
        for page in [&home, &bot] {
            assert!(page.contains(&visit), "la visite reste une démonstration");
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

/// F-BOT-14 : les champs des questions sont hors de tout formulaire, sans nom et sans mémoire du navigateur ; un texte cite une
/// réponse par sa question, avec le mot de remplacement en attendant. Le formulaire est unique, et vient après.
#[tokio::test]
async fn ac_p5_t15_question_fields_outside_any_form() -> R {
    let html = example(BOT).await?;
    let (before, form) = html.split_once("<form ").ok_or("formulaire")?;
    let (form, after) = form.split_once("</form>").ok_or("fin du formulaire")?;
    assert!(!after.contains("<form") && !before.contains("data-question") && !form.contains("data-question"));
    let fields: Vec<&str> = after.split(" data-question=").skip(1).filter_map(|rest| rest.split('>').next()).collect();
    assert_eq!(fields.len(), 4, "{fields:?}");
    for field in fields {
        assert!(field.contains(r#"autocomplete="off""#) && field.contains("aria-labelledby"), "{field}");
    }
    let screens = after.split_once(r#"id="refus""#).ok_or("écrans")?.1;
    assert!(!screens.contains(" name="), "un champ sans nom ne va dans aucune adresse");
    assert!(screens.contains(r#"Bienvenue, <bdi data-reponse="20">cher visiteur</bdi>. Quelle est votre idée ?"#));
    assert!(
        screens.contains(r#"L&#39;équipe regardera l&#39;appareil <bdi data-reponse="22">sans numéro</bdi>."#),
        "{screens}"
    );
    assert!(!html.contains("{{"), "aucune citation telle quelle");
    // Sans script, chaque question se passe : « Continuer » est un lien, et la page le dit.
    assert_eq!(screens.matches(r#"class="sans-script retard""#).count(), 4);
    assert_eq!(screens.matches(r#" data-tap="r""#).count(), 4);
    // « Écrire une autre demande » revient au parcours de la même visite.
    let visited = example(&format!("{BOT}?page=/aide")).await?;
    assert!(visited.contains(r#"page=%2Faide">Écrire une autre demande</a>"#), "{visited}");
    // Quitter la page effacerait aussi les réponses ; elles se montrent au-dessus du formulaire.
    assert!(html.contains(&format!("data-leaving=\"{LEAVING}")) && html.contains(r#"id="joint""#), "{html}");
    // Le script lit les chiffres de chaque écriture que le domaine lit.
    let zeros: String = domain::bot::graph::DIGIT_ZEROS.iter().collect();
    assert!(zeros.starts_with('0') && html.contains(&format!("data-chiffres=\"{zeros}\"")));
    Ok(())
}

/// Les écrans du bot ont leur feuille, courte, sans couleur à elle ni côté gauche ou droit ; les autres pages publiques ne la demandent pas.
#[tokio::test]
async fn ac_p5_t7_journey_stylesheet_small_and_on_tokens() -> R {
    let sheet = include_str!("../static/waqf-bot.css");
    assert!(sheet.len() < 3 * 1024, "{} octets", sheet.len());
    for forbidden in
        ["left", "right", "!important", "url(", "@import", "http", "letter-spacing", "box-shadow", "#1", "#F"]
    {
        assert!(!sheet.contains(forbidden), "{forbidden}");
    }
    let known = include_str!("../static/waqf-aide.css");
    for used in sheet.split("var(").skip(1).filter_map(|rest| rest.split(')').next()) {
        assert!(known.contains(&format!("  {used}: ")), "{used}");
    }
    let html = example(BOT).await?;
    assert!(html.contains(r#"href="/static/waqf-bot.css" integrity="sha384-"#), "{html}");
    Ok(())
}

/// Ce que la page accepte (`waqf-parcours.js`, essayé sur les mêmes saisies dans `e2e/`), le serveur le lit ; ce qu'il refuse, la
/// page le refuse. Et la page tient les mêmes bornes.
#[test]
fn ac_p5_t15_page_and_server_read_the_same_answers() -> R {
    let cases: std::collections::BTreeMap<String, std::collections::BTreeMap<String, Vec<String>>> =
        serde_json::from_str(include_str!("fixtures/saisies.json"))?;
    let kinds = [
        ("court", vec![AnswerKind::ShortText]),
        ("long", vec![AnswerKind::LongText]),
        ("chiffres", vec![AnswerKind::Number, AnswerKind::Identifier]),
        ("date", vec![AnswerKind::Date]),
        ("email", vec![AnswerKind::Email]),
    ];
    assert_eq!(cases.len(), kinds.len());
    for (sort, kinds) in kinds {
        for kind in kinds {
            for (verdict, inputs) in &cases[sort] {
                assert!(!inputs.is_empty());
                for input in inputs {
                    assert_eq!(kind.read(input).is_ok(), verdict == "oui", "{kind:?} {input:?}");
                }
            }
        }
    }
    let script = include_str!("../static/waqf-parcours.js");
    for (name, most) in [
        ("court", limits::BOT_SHORT_ANSWER_MAX_CHARS),
        ("long", limits::BOT_LONG_ANSWER_MAX_CHARS),
        ("chiffres", limits::BOT_DIGITS_ANSWER_MAX_CHARS),
    ] {
        assert!(script.contains(&format!("{name}: (text) => length(text) <= {most}")), "{name}");
    }
    assert!(script.contains(&format!(
        "(?=.{{1,{}}}$)(?=[^@]{{1,{}}}@)",
        limits::EMAIL_MAX_BYTES,
        limits::EMAIL_LOCAL_PART_MAX_BYTES
    )));
    Ok(())
}

/// AC-WIDGET-2 : le parcours et son formulaire restent légers, et chaque script a l'empreinte que la page annonce.
#[tokio::test]
async fn ac_p5_t15_scripts_under_30kib() -> R {
    let app = app(true, BotSource::Example)?;
    let (_, _, html) = get(&app, BOT, "").await?;
    let mut total = 0;
    for tag in html.split("<script").skip(1) {
        let src = values(tag, "src").first().copied().ok_or("script en ligne")?;
        let (status, _, body) = get(&app, src, "").await?;
        assert_eq!(status, StatusCode::OK, "{src}");
        assert_eq!(
            values(tag, "integrity").first(),
            Some(&format!("sha384-{}", data_encoding::BASE64.encode(&Sha384::digest(&body))).as_str()),
            "{src}"
        );
        total += body.len();
    }
    assert!(total < 30 * 1024, "{total}");
    Ok(())
}
