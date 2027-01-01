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
use domain::{EmailAddress, Timestamp, limits};
use sha2::{Digest, Sha384};
use web::client_ip::ClientIpSource;
use web::{ContactForm, CsrfKey, IpHashKey, PrivacyUrls, PublicOrigin, Settings};

use testkit::FakeClock;
use tower::ServiceExt;

type R<T = ()> = Result<T, Box<dyn Error>>;

const OWN: &str = "https://support.example.org";
const MAILBOX: &str = "aide@example.org";
const PRIVACY: &str = "https://www.example.org/vie-privee?a=1&b=2";
const FORM: &str = "/w/v1/form";
const BUTTON: &str = "/w/v1/button.js";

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
    app_with(sites, PrivacyUrls::parse(PRIVACY, None, None)?)
}

fn app_with(sites: &[&str], privacy: PrivacyUrls) -> R<Router> {
    let sites: Vec<String> = sites.iter().map(|site| (*site).to_owned()).collect();
    let form = ContactForm::new(
        ContactForm::origins(&sites)?,
        DisposableDomains::default(),
        Difficulty::default(),
        EmailAddress::parse(MAILBOX)?,
        Some(privacy),
    );
    Ok(web::router_with_contact_form(settings()?, no_database()?, Arc::new(web::SystemClock), form)?)
}

async fn get(app: &Router, uri: &str, lang: &str) -> R<(StatusCode, HeaderMap, String)> {
    let req = Request::get(uri).header("x-waqf-client-ip", "192.0.2.1").header(header::ACCEPT_LANGUAGE, lang);
    let req = req.header(header::COOKIE, "__Host-waqf-lang=en");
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
        (FORM, "ar-MA,ar;q=0.9", "ar", "rtl", "راسلوا فريق الدعم"),
        (FORM, "de", "fr", "ltr", "Écrire au support"),
        ("/w/v1/form?lang=ar", "fr", "ar", "rtl", "راسلوا فريق الدعم"),
        ("/w/v1/form?x=1&lang=en", "ar", "en", "ltr", "Write to support"),
        ("/w/v1/form?lang=xx", "ar", "ar", "rtl", "راسلوا فريق الدعم"),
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

/// AC-WIDGET-2 : le script du bouton (P3-T2b) et ceux de la page, sous leur empreinte, en tout sous 30 Kio ; ni stockage, ni
/// HTML inséré, ni code évalué (ADR 0024, règle 6).
#[tokio::test]
async fn ac_p3_t2_scripts_under_30kib() -> R {
    let app = app(&[])?;
    let html = get(&app, FORM, "fr").await?.2 + &get(&app, HOME, "fr").await?.2;
    let mut scripts = vec![(BUTTON.to_owned(), get(&app, BUTTON, "fr").await?)];
    for tag in html.split("<script").skip(1) {
        let path = tag.split("src=\"").nth(1).and_then(|rest| rest.split('"').next()).ok_or("script en ligne")?;
        let got = get(&app, path, "fr").await?;
        let hash = data_encoding::BASE64.encode(&Sha384::digest(&got.2));
        assert!(tag.contains(&format!(r#"integrity="sha384-{hash}""#)), "{path} : sha384-{hash}");
        scripts.push((path.to_owned(), got));
    }
    assert_eq!(scripts.len(), 3);
    let mut total = 0;
    for (path, (status, headers, body)) in scripts {
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(headers[header::CONTENT_TYPE], "text/javascript; charset=utf-8", "{path}");
        assert!(!body.is_empty(), "{path}");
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
            "import(",
            "import ",
        ] {
            assert!(!body.contains(forbidden), "{path} : {forbidden}");
        }
    }
    assert!(total < 30 * 1024, "{total} octets");
    Ok(())
}

/// Le script du bouton (P3-T2b) suit le formulaire : éteint, il n'existe pas.
#[tokio::test]
async fn ac_p3_t2_button_script_is_404_unless_enabled() -> R {
    let off = web::router(settings()?, no_database()?, Arc::new(web::SystemClock))?;
    assert_eq!(get(&off, BUTTON, "fr").await?.0, StatusCode::NOT_FOUND);
    assert_eq!(get(&app(&[])?, BUTTON, "fr").await?.0, StatusCode::OK);
    Ok(())
}

/// Un autre site peut charger ce script, et rien d'autre de l'outil ; éteint, un navigateur l'oublie en 5 min.
#[tokio::test]
async fn ac_p3_t2_only_the_button_script_loads_elsewhere() -> R {
    let app = app(&[])?;
    let (_, headers, _) = get(&app, BUTTON, "fr").await?;
    assert_eq!(headers["cross-origin-resource-policy"], "cross-origin");
    assert_eq!(headers[header::CACHE_CONTROL], "public, max-age=300");
    assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert!(headers[header::CONTENT_SECURITY_POLICY].to_str()?.contains("frame-ancestors 'none'"));
    assert!(headers.get(header::SET_COOKIE).is_none());
    for other in [FORM, "/static/waqf-formulaire.js", "/login", "/w/v1/challenge"] {
        assert_eq!(get(&app, other, "fr").await?.1["cross-origin-resource-policy"], "same-site", "{other}");
    }
    Ok(())
}

/// Le bouton porte le titre de la page qu'il ouvre, l'accueil, dans les trois langues.
#[tokio::test]
async fn ac_p3_t5_button_says_the_title_of_the_home() -> R {
    let app = app(&[])?;
    let (_, _, script) = get(&app, BUTTON, "fr").await?;
    assert!(script.contains("/w/v1/home?lang=") && !script.contains("/w/v1/form"));
    assert!(script.contains("const saysPage = false;"), "sans bot, la page visitée ne se dit pas");
    for lang in ["fr", "ar", "en"] {
        let (_, _, html) = get(&app, &format!("{HOME}?lang={lang}"), "fr").await?;
        let title = html.split("<h1>").nth(1).and_then(|rest| rest.split("</h1>").next()).ok_or("titre")?;
        assert!(script.contains(&format!("{lang}: [\"{title}\"")), "{lang} : {title}");
        // Du formulaire, on revient à l'accueil dans la même langue.
        let (_, _, form) = get(&app, &format!("{FORM}?lang={lang}"), "fr").await?;
        assert!(form.contains(&format!("<p class=\"retour\"><a href=\"{HOME}?lang={lang}\">")), "{lang}");
    }
    Ok(())
}

/// Chaque langue mène à sa page ; sans page à elle, à celle en français.
#[tokio::test]
async fn ac_p3_t2_privacy_link_follows_the_language() -> R {
    let [fr, ar, en] = ["https://a.example.org/fr", "https://a.example.org/ar", "https://b.example.org/en"];
    let all = app_with(&[], PrivacyUrls::parse(fr, Some(ar), Some(en))?)?;
    let one = app_with(&[], PrivacyUrls::parse(fr, None, None)?)?;
    for (app, lang, address) in
        [(&all, "fr", fr), (&all, "ar", ar), (&all, "en", en), (&one, "fr", fr), (&one, "ar", fr), (&one, "en", fr)]
    {
        let (_, _, html) = get(app, &format!("{FORM}?lang={lang}"), "fr").await?;
        assert!(html.contains(&format!(r#"<a href="{address}" target="_blank" rel="noopener">"#)), "{lang} : {html}");
    }
    Ok(())
}

/// La politique de confidentialité est une adresse web complète, en https, dans chaque langue donnée.
#[test]
fn ac_p3_t2_privacy_url_is_a_web_address() {
    let good = Some("https://example.org");
    assert!(PrivacyUrls::parse(PRIVACY, good, good).is_ok());
    for bad in [
        "",
        "/vie-privee",
        "http://example.org/a",
        "javascript:alert(1)",
        "https://u:p@example.org/",
        "https://u@example.org/",
    ] {
        assert!(PrivacyUrls::parse(bad, good, good).is_err(), "fr : {bad}");
        assert!(PrivacyUrls::parse(PRIVACY, Some(bad), good).is_err(), "ar : {bad}");
        assert!(PrivacyUrls::parse(PRIVACY, good, Some(bad)).is_err(), "en : {bad}");
    }
}

/// L'accueil n'interroge pas les tâches de fond.
struct Healthy;

impl domain::ports::TaskHealth for Healthy {
    fn stalled(&self, _: domain::Timestamp) -> Vec<&'static str> {
        Vec::new()
    }
}

const HOME: &str = "/w/v1/home";

fn app_with_help(pool: sqlx::PgPool, help: web::HelpCenter, clock: Arc<FakeClock>) -> R<Router> {
    let form = ContactForm::new(
        ContactForm::origins(&["https://www.example.org".to_owned()])?,
        DisposableDomains::default(),
        Difficulty::default(),
        EmailAddress::parse(MAILBOX)?,
        Some(PrivacyUrls::parse(PRIVACY, None, None)?),
    );
    let options = web::Options { contact_form: Some(form), help, ..web::Options::default() };
    Ok(web::router_with_tasks(settings()?, pool, clock, Arc::new(Healthy), web::Shared::default(), options)?)
}

fn clock() -> R<Arc<FakeClock>> {
    Ok(Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?)))
}

/// 24 déc. 2026, 12 h UTC.
const NOW: i64 = 1_798_113_600_000_000;
const SEED: &str = "INSERT INTO agents (id, email, display_name, role)
         VALUES ('0190a8f0-0000-7000-8000-00000000000b', 'z@example.org', 'Zaynab', 'agent');
    INSERT INTO kb_collections (slug, titles) VALUES ('ecran', '{\"fr\":\"Écran\"}');
    INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, author_id, updated_at)
         SELECT x, (SELECT id FROM kb_collections), x, 'fr', 'veille', 'Veille', 'Fin.', a.id, now()
         FROM agents a, (VALUES (uuid '0190a8f0-0000-7000-8000-0000000000f1')) AS v (x);
    INSERT INTO article_versions (article_id, number, title, body_md, author_id, created_at)
         SELECT id, 1, title, body_md, author_id, '2026-12-23T12:00:00Z' FROM articles;
    UPDATE articles SET status = 'published', live_version = 1;";
const SEARCH: &str = "role=\"search\"";

/// Un compte, et un article en ligne en français seulement.
async fn seed(pool: &sqlx::PgPool) -> R {
    sqlx::raw_sql(SEED).execute(pool).await?;
    Ok(())
}

/// Un bulletin publié à `NOW` et servi une heure.
async fn seed_bulletin(pool: &sqlx::PgPool) -> R {
    sqlx::raw_sql(
        "WITH b AS (INSERT INTO bulletins (severity, status, published_at, ends_at, created_by, created_at)
                    SELECT 3, 'identified', t, t + interval '1 hour', id, t
                    FROM agents, (VALUES (timestamptz '2026-12-24 12:00Z')) AS at (t) LIMIT 1 RETURNING id)
         INSERT INTO bulletin_texts (bulletin_id, locale, title, message)
         SELECT b.id, x.l, x.t, x.m FROM b, (VALUES ('fr', 'Panne <b>', 'Ligne 1' || chr(10) || 'Ligne 2'), ('ar', 'عطل', 'انتظروا')) AS x (l, t, m)",
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Une entrée éteinte ne se montre pas : ni la recherche d'un centre d'aide éteint, ni celle d'une langue sans article.
#[tokio::test]
async fn ac_p3_t5_home_hides_disabled_entries() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    for (help, lang, search) in [
        (web::HelpCenter::Off, "fr", false),
        (web::HelpCenter::Preview, "fr", true),
        (web::HelpCenter::Public, "fr", true),
        (web::HelpCenter::Public, "ar", false),
    ] {
        let app = app_with_help(pool.clone(), help, clock()?)?;
        let (status, headers, html) = get(&app, &format!("{HOME}?lang={lang}"), "fr").await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(html.contains(SEARCH), search, "{help:?} {lang}");
        assert_eq!(html.contains(&format!("action=\"/{lang}/search\"")), search);
        assert!(html.contains(&format!("href=\"/w/v1/form?lang={lang}\"")));
        assert!(!html.contains("class=\"bulletin\""));
    }
    Ok(())
}

/// Les bulletins actifs en tête, dans la langue de la page, échappés ; même quand le centre d'aide est éteint. Échus, ils
/// partent dès que la page gardée est relue.
#[tokio::test]
async fn ac_p3_t5_home_shows_active_bulletins() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    seed_bulletin(&pool).await?;
    let clock = clock()?;
    let app = app_with_help(pool.clone(), web::HelpCenter::Off, clock.clone())?;
    let (_, _, fr) = get(&app, HOME, "fr").await?;
    assert!(fr.contains("Panne &#60;b&#62;") && fr.contains("Ligne 1<br>Ligne 2"), "{fr}");
    assert!(fr.find("class=\"bulletin\"") < fr.find("/w/v1/form"));
    let (_, _, ar) = get(&app, &format!("{HOME}?lang=ar"), "fr").await?;
    assert!(ar.contains("عطل") && !ar.contains("Panne"));
    let (_, _, en) = get(&app, &format!("{HOME}?lang=en"), "fr").await?;
    assert!(en.contains("<section class=\"bulletin\" lang=\"fr\" dir=\"ltr\""), "sans anglais, le français : {en}");
    clock.advance(Duration::from_secs(3600))?;
    assert!(!get(&app, HOME, "fr").await?.2.contains("class=\"bulletin\""));
    Ok(())
}

/// La page est gardée quelques secondes : une foule ne relit pas la base à chaque ouverture.
#[tokio::test]
async fn ac_p3_t5_home_is_kept_a_few_seconds() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let clock = clock()?;
    let app = app_with_help(pool.clone(), web::HelpCenter::Off, clock.clone())?;
    assert!(!get(&app, HOME, "fr").await?.2.contains("Panne"));
    seed_bulletin(&pool).await?;
    assert!(!get(&app, HOME, "fr").await?.2.contains("Panne"));
    clock.advance(limits::HELP_LISTS_KEPT)?;
    assert!(get(&app, HOME, "fr").await?.2.contains("Panne"));
    Ok(())
}

/// Base muette : ni recherche ni bulletin, mais la personne peut toujours écrire à l'équipe.
#[tokio::test]
async fn ac_p3_t5_home_survives_a_silent_database() -> R {
    // Une base absente, puis une base qui accepte la connexion et ne répond jamais.
    let frozen = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = format!("postgres://inutilisee@127.0.0.1:{}/aucune", frozen.local_addr()?.port());
    for pool in [no_database()?, sqlx::postgres::PgPoolOptions::new().connect_lazy(&address)?] {
        let app = app_with_help(pool, web::HelpCenter::Public, clock()?)?;
        let answer = tokio::time::timeout(2 * limits::WIDGET_HOME_WAIT, get(&app, HOME, "fr"));
        let (status, _, html) = answer.await??;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("href=\"/w/v1/form?lang=fr\"") && !html.contains(SEARCH));
    }
    Ok(())
}

#[tokio::test]
async fn ac_p3_t5_home_keyboard_and_rtl() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app_with_help(pool, web::HelpCenter::Public, clock()?)?;
    let (_, headers, page) = get(&app, "/w/v1/home?lang=ar", "fr").await?;
    assert!(page.contains("<html lang=\"ar\" dir=\"rtl\">"));
    // Que des éléments natifs, atteints au clavier. Le seul script transmet Échap au bouton du site.
    assert!(!page.contains("tabindex") && !page.contains("onclick"));
    assert_eq!(page.matches("<script").count(), 1);
    assert!(page.contains("src=\"/static/waqf-accueil.js\""));
    assert!(get(&app, HOME, "fr").await?.2.contains("<label for=\"q\">"));
    let policy = headers.get(header::CONTENT_SECURITY_POLICY).ok_or("sans CSP")?.to_str()?;
    assert!(policy.starts_with("default-src 'none'; script-src 'self'; style-src 'self';"), "{policy}");
    assert!(policy.contains("form-action 'self'") && policy.contains("trusted-types 'none'"));
    assert!(policy.ends_with("frame-ancestors 'self' https://www.example.org"));
    Ok(())
}

/// Une entrée du catalogue, écrite sans passer par l'écran.
async fn seed_item(pool: &sqlx::PgPool, kind: &str, code: &str, position: i16, retired: bool) -> R {
    sqlx::query(
        "INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position, retired)
         VALUES ($1, $2, $2 || ' <fr>', $2 || ' عربي', $2 || ' en', $3, $4)",
    )
    .bind(kind)
    .bind(code)
    .bind(position)
    .bind(retired)
    .execute(pool)
    .await?;
    Ok(())
}

const PRODUCT: &str = "<select id=\"product\"";

/// Tant que le catalogue n'a aucun produit en service, le champ n'existe pas ; ensuite, ses produits dans l'ordre choisi et
/// dans la langue de la page, sans ceux qui sont retirés ni les autres sortes. La page est gardée quelques secondes.
#[tokio::test]
async fn ac_p2_t33_fields_hidden_while_empty() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed_item(&pool, "theme", "horaires", 1, false).await?;
    seed_item(&pool, "product", "ancien", 1, true).await?;
    let clock = clock()?;
    let app = app_with_help(pool.clone(), web::HelpCenter::Off, clock.clone())?;
    let (_, _, empty) = get(&app, FORM, "fr").await?;
    assert!(empty.contains("id=\"message\"") && !empty.contains(PRODUCT), "{empty}");
    seed_item(&pool, "product", "tv", 2, false).await?;
    seed_item(&pool, "product", "appli", 1, false).await?;
    assert!(!get(&app, FORM, "fr").await?.2.contains(PRODUCT));
    clock.advance(limits::HELP_LISTS_KEPT)?;
    for (lang, first, second) in
        [("fr", "appli &#60;fr&#62;", "tv &#60;fr&#62;"), ("ar", "appli عربي", "tv عربي"), ("en", "appli en", "tv en")]
    {
        let (_, headers, html) = get(&app, &format!("{FORM}?lang={lang}"), "fr").await?;
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        let field =
            html.split(PRODUCT).nth(1).and_then(|rest| rest.split("</select>").next()).ok_or("champ produit")?;
        let options: Vec<&str> = field.split("<option value=\"").skip(1).collect();
        assert!(
            matches!(options.as_slice(), [none, a, b] if none.starts_with("\"")
            && *a == format!("appli\">{first}</option>\n") && *b == format!("tv\">{second}</option>\n")),
            "{options:?}"
        );
        assert!(!html.contains(">form-"), "message sans traduction : {html}");
    }
    Ok(())
}

/// Base absente ou muette : le formulaire sans le champ produit, jamais une erreur.
#[tokio::test]
async fn ac_p3_t3_form_survives_a_silent_database() -> R {
    let frozen = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = format!("postgres://inutilisee@127.0.0.1:{}/aucune", frozen.local_addr()?.port());
    for pool in [no_database()?, sqlx::postgres::PgPoolOptions::new().connect_lazy(&address)?] {
        let app = app_with_help(pool, web::HelpCenter::Off, clock()?)?;
        let (status, _, html) = tokio::time::timeout(2 * limits::WIDGET_HOME_WAIT, get(&app, FORM, "fr")).await??;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("id=\"formulaire\"") && !html.contains(PRODUCT));
    }
    Ok(())
}

/// P3-T6 : chaque entrée de l'accueil dit qui répond ; la recherche mène aussi à toute la liste, et seulement si elle existe.
#[tokio::test]
async fn ac_p3_t6_home_says_who_answers() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app_with_help(pool.clone(), web::HelpCenter::Public, clock()?)?;
    let (_, _, html) = get(&app, &format!("{HOME}?lang=fr"), "fr").await?;
    assert!(
        html.contains("<span>Écrire à l’équipe<small>Une personne vous répond par email.</small></span>"),
        "{html}"
    );
    assert!(html.contains("<a href=\"/fr\" target=\"_blank\" rel=\"noopener\">Toutes les réponses</a>"), "{html}");
    // Une seule action pleine : chercher.
    assert_eq!(html.matches("<button").count(), 1, "{html}");
    let (_, _, arabic) = get(&app, &format!("{HOME}?lang=ar"), "ar").await?;
    assert!(!arabic.contains("href=\"/ar\""), "aucun article en arabe : {arabic}");
    Ok(())
}

/// P3-T6 : l'erreur dit quoi faire, le champ des fichiers dit ce qu'il accepte, et la confirmation dit la suite.
#[tokio::test]
async fn ac_p3_t6_form_says_what_to_do_next() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_with_help(pool.clone(), web::HelpCenter::Off, clock()?)?;
    for (lang, expected) in [
        ("fr", ["Photo ou document (facultatif)", "Écrivez votre adresse email", "Votre demande est envoyée"]),
        ("ar", ["صورة أو مستند (اختياري)", "اكتبوا عنوان بريدكم الإلكتروني", "أُرسل طلبكم"]),
        ("en", ["Photo or document (optional)", "Type your email address", "Your request has been sent"]),
    ] {
        let (_, _, html) = get(&app, &format!("/w/v1/form?lang={lang}"), lang).await?;
        for text in expected {
            assert!(html.contains(text), "{lang} {text} : {html}");
        }
    }
    Ok(())
}

/// P3-T6 : la feuille des pages où l'on écrit est courte, sans couleur à elle ni côté physique ; un article ne la charge pas.
#[tokio::test]
async fn ac_p3_t6_request_stylesheet_small_and_on_tokens() -> R {
    let sheet = include_str!("../static/waqf-demande.css");
    assert!(sheet.len() < 5 * 1024, "{} octets", sheet.len());
    for forbidden in ["left", "right", "!important", "url(", "@import", "http", "letter-spacing", "box-shadow"] {
        assert!(!sheet.contains(forbidden), "{forbidden}");
    }
    let known = include_str!("../static/waqf-aide.css");
    for used in sheet.split("var(").skip(1).filter_map(|rest| rest.split(')').next()) {
        assert!(known.contains(&format!("  {used}: ")), "{used}");
    }
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app_with_help(pool.clone(), web::HelpCenter::Public, clock()?)?;
    let tag = "href=\"/static/waqf-demande.css\" integrity=\"sha384-";
    assert!(get(&app, HOME, "fr").await?.2.contains(tag));
    assert!(!get(&app, "/fr/ecran/veille", "fr").await?.2.contains(tag));
    Ok(())
}

/// P4-T6 : aucune page du centre d'aide n'est une impasse, même une recherche vide ou une adresse fausse ; sans
/// formulaire, rien n'est promis.
#[tokio::test]
async fn ac_p4_t6_every_help_page_leads_to_the_team() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app_with_help(pool.clone(), web::HelpCenter::Public, clock()?)?;
    let link = "<a href=\"/w/v1/form?lang=fr\"";
    for page in ["/fr", "/fr/ecran", "/fr/ecran/veille", "/fr/search?q=veille", "/fr/search?q=zzzz", "/fr/ecran/absent"]
    {
        let (_, _, html) = get(&app, page, "fr").await?;
        assert!(html.contains(link), "{page} : {html}");
        assert_eq!(
            html.matches("Écrire à l&#39;équipe").count() + html.matches("Écrire à l’équipe").count(),
            1,
            "{page}"
        );
    }
    // Le remerciement d'un avis, et l'avis sur un article qui n'est plus là.
    assert!(get(&app, "/fr/ecran/veille/avis", "fr").await?.2.contains(link));
    let vote = Request::post("/fr/ecran/absent/avis")
        .header("x-waqf-client-ip", "192.0.2.1")
        .header(header::ORIGIN, OWN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    let reply = app.clone().oneshot(vote.body(Body::from("utile=oui"))?).await?;
    assert_eq!(reply.status(), StatusCode::NOT_FOUND);
    assert!(String::from_utf8(to_bytes(reply.into_body(), 1 << 20).await?.to_vec())?.contains(link));
    let alone = web::router_with_help(settings()?, pool, clock()?, web::HelpCenter::Public)?;
    for page in ["/fr", "/fr/ecran/veille", "/fr/search?q=zzzz", "/fr/ecran/absent"] {
        assert!(!get(&alone, page, "fr").await?.2.contains("/w/v1/form"), "{page}");
    }
    Ok(())
}
