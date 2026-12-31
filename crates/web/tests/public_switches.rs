//! P2-T37a et P2-T37d : page `/admin/public`, le centre d'aide, le bot et le formulaire de contact réglés à l'écran. Données inventées, domaines
//! example.*.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use data_encoding::BASE64URL_NOPAD;
use domain::contact_form::DisposableDomains;
use domain::proof_of_work::Difficulty;
use domain::{EmailAddress, Timestamp, limits};
use sqlx::PgPool;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{BotSource, ContactForm, CsrfKey, FormGround, HelpCenter, IpHashKey, Options, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
/// 2026-12-01 12:26:40 UTC.
const NOW: i64 = 1_796_128_000_000_000;
const PAGE: &str = "/admin/public";
const HELP: &str = "/admin/public/help";
const BOT: &str = "/admin/public/bot";
const FORM: &str = "/admin/public/form";
const MAILBOX: &str = "aide@example.org";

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

/// Un serveur qui envoie les accusés ; `file` : sa configuration allume le formulaire et le centre d'aide.
fn app(pool: &PgPool, file: bool) -> R<Router> {
    let form = || -> R<ContactForm> {
        let sites = ContactForm::origins(&["https://fichier.example.org".to_owned()])?;
        let disposable = DisposableDomains::parse(&["jetable.example.com".to_owned()])?;
        Ok(ContactForm::new(
            sites,
            disposable,
            Difficulty::default(),
            EmailAddress::parse("fichier@example.org")?,
            None,
        ))
    };
    let options = Options {
        help: if file { HelpCenter::Preview } else { HelpCenter::Off },
        contact_form: file.then(form).transpose()?,
        form_ground: Some(FormGround { difficulty: Difficulty::default(), privacy: None }),
        reports: Some(pool.clone()),
        ..Options::default()
    };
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

/// Une boîte en service (`live`) ou en marche parallèle.
async fn mailbox(pool: &PgPool, address: &str, live: bool) -> R {
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, plus_addressing,
                                enabled, send_mode)
         VALUES ($1, 'reply.example.org', 'imap.example.org', 993, 'smtp.example.org', 587, 'mailbox-a', true, true,
                 CASE WHEN $2 THEN 'live' ELSE 'parallel' END)",
    )
    .bind(address)
    .bind(live)
    .execute(pool)
    .await?;
    Ok(())
}

async fn policy(pool: &PgPool) -> R {
    sqlx::query(
        "UPDATE service_settings SET org_name = 'A', org_address = 'B', org_contact = 'c@example.org', org_host = 'D',
                org_mail_host = 'E', org_backup_days = 35, org_outside_eu = false, org_version = 1, privacy_updated_at = now()",
    )
    .execute(pool)
    .await?;
    Ok(())
}

const OPEN: [(&str, &str); 5] = [
    ("form_version", "0"),
    ("open", "1"),
    ("mailbox", MAILBOX),
    ("sites", "www.example.org\r\n\r\n https://autre.example.org/ \r\n"),
    ("disposable", "Jetable.Example.net\r\n"),
];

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
    mailbox(&pool, MAILBOX, true).await?;
    policy(&pool).await?;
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

    let form = "/w/v1/form?lang=fr";
    assert_eq!(get(&app, form, "").await?.0, StatusCode::NOT_FOUND);
    let (saved, html) = post_form(&app, FORM, &owner, &OPEN).await?;
    assert_eq!(saved, StatusCode::OK, "{html}");
    // Dit dans la partie enregistrée, pas dans l'autre.
    let (help, own) = html.split_once(r#"<section id="formulaire">"#).ok_or("partie")?;
    assert!(own.contains("Réglages enregistrés.") && !help.contains("Réglages enregistrés."), "{html}");
    assert!(html.contains(r#"&lt;script src="https://support.example.org/w/v1/button.js" defer&gt;"#), "{html}");
    let (status, headers, html) = get(&app, form, "").await?;
    assert_eq!(status, StatusCode::OK);
    let csp = headers.get(header::CONTENT_SECURITY_POLICY).ok_or("sans CSP")?.to_str()?;
    assert!(csp.ends_with("frame-ancestors 'self' https://www.example.org https://autre.example.org"), "{csp}");
    assert!(html.contains(MAILBOX) && html.contains("/privacy/fr"), "{html}");
    // Fermé, il garde ses sites et sa boîte pour la prochaine fois.
    let closed: Vec<_> = OPEN.iter().filter(|(name, _)| *name != "open").copied().collect();
    let closed: Vec<_> = closed.into_iter().map(|(n, v)| (n, if n == "form_version" { "1" } else { v })).collect();
    assert_eq!(post_form(&app, FORM, &owner, &closed).await?.0, StatusCode::OK);
    assert_eq!(get(&app, form, "").await?.0, StatusCode::NOT_FOUND);
    let html = get(&app, PAGE, &owner).await?.2;
    assert!(html.contains("https://www.example.org\nhttps://autre.example.org</textarea>"), "{html}");
    assert!(html.contains("jetable.example.net</textarea>") && !html.contains("button.js"), "{html}");

    let journal: Vec<String> = sqlx::query_scalar(
        "SELECT concat_ws(' ', details->>'setting', details->>'from', details->>'to', details - '{setting,from,to}'::text[])
         FROM audit.audit_log WHERE action = 'settings.changed' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        journal,
        [
            "help_center off preview {}",
            "help_center preview public {}",
            "help_center public off {}",
            r#"contact_form off on {"sites": "changed", "mailbox": "changed", "disposable": "changed"}"#,
            "contact_form on off {}"
        ]
    );
    Ok(())
}

/// Tant que personne n'a enregistré, la configuration du serveur vaut et la page la montre ; ensuite, elle ne compte plus,
/// même après un redémarrage.
#[tokio::test]
async fn ac_p2_t37_file_value_kept_until_first_save() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let owner = account(&pool, "owner", 1).await?;
    mailbox(&pool, "fichier@example.org", true).await?;
    mailbox(&pool, MAILBOX, true).await?;
    policy(&pool).await?;
    let first = app(&pool, true)?;
    assert!(help_is_on(&first).await?);
    assert!(get(&first, "/w/v1/form?lang=fr", "").await?.2.contains("fichier@example.org"));
    let html = get(&first, PAGE, &owner).await?.2;
    for shown in [
        r#"name="help" value="preview" checked"#,
        r#"name="open" value="1" checked"#,
        r#"<option value="fichier@example.org" selected"#,
        ">https://fichier.example.org</textarea>",
        ">jetable.example.com</textarea>",
    ] {
        assert!(html.contains(shown), "{shown} : {html}");
    }
    assert_eq!(post_form(&first, HELP, &owner, &[("help_version", "0"), ("help", "off")]).await?.0, StatusCode::OK);
    // Une version illisible n'est jamais celle de la base.
    let unread = [("help_version", "illisible"), ("help", "preview")];
    assert_eq!(post_form(&first, HELP, &owner, &unread).await?.0, StatusCode::CONFLICT);
    let (_, html) = post_form(&first, HELP, &owner, &[("help_version", "1"), ("help", "off")]).await?;
    assert!(html.contains("Aucun changement"), "{html}");
    assert_eq!(post_form(&first, FORM, &owner, &[("form_version", "0")]).await?.0, StatusCode::OK);
    let unread = OPEN.map(|(name, value)| (name, if name == "form_version" { "illisible" } else { value }));
    assert_eq!(post_form(&first, FORM, &owner, &unread).await?.0, StatusCode::CONFLICT);
    let restarted = app(&pool, true)?;
    // La relecture, faite au démarrage et chaque minute par les tâches ; ici, par la page.
    get(&restarted, PAGE, &owner).await?;
    for app in [&first, &restarted] {
        assert!(!help_is_on(app).await?);
        assert_eq!(get(app, "/w/v1/form?lang=fr", "").await?.0, StatusCode::NOT_FOUND);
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
    live.hold();
    let form = ContactForm::new(
        Vec::new(),
        DisposableDomains::default(),
        Difficulty::default(),
        EmailAddress::parse(MAILBOX)?,
        None,
    );
    let options = Options { help: HelpCenter::Public, contact_form: Some(form), ..Options::default() };
    let shared = web::Shared { service: Some(live.clone()), ..web::Shared::default() };
    let app = web::router_with_tasks(settings()?, pool.clone(), clock()?, Arc::new(Quiet), shared, options)?;
    assert!(!help_is_on(&app).await?);
    assert_eq!(get(&app, "/w/v1/form", "").await?.0, StatusCode::NOT_FOUND);
    live.reload(&pool).await?;
    assert!(help_is_on(&app).await?);
    assert_eq!(get(&app, "/w/v1/form", "").await?.0, StatusCode::OK);
    Ok(())
}

struct Quiet;

impl domain::ports::TaskHealth for Quiet {
    fn stalled(&self, _: Timestamp) -> Vec<&'static str> {
        Vec::new()
    }
}

/// `OPEN`, à la version suivante et sans site.
fn reopened() -> [(&'static str, &'static str); 5] {
    OPEN.map(|(name, value)| match name {
        "form_version" => (name, "1"),
        "sites" => (name, ""),
        _ => (name, value),
    })
}

/// La politique ne se retire pas sous un formulaire ouvert, même fermé de fait par un serveur sans accusés ; et changer un
/// réglage ne remet aucun compteur à zéro.
#[tokio::test]
async fn ac_p2_t37_policy_and_limits_survive_a_change() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, false)?;
    let owner = account(&pool, "owner", 1).await?;
    mailbox(&pool, MAILBOX, true).await?;
    policy(&pool).await?;
    assert_eq!(post_form(&app, FORM, &owner, &OPEN).await?.0, StatusCode::OK);
    for app in [&app, &web::router(settings()?, pool.clone(), clock()?)?] {
        let (status, html) = post_form(app, "/admin/organisation", &owner, &[("version", "1")]).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{html}");
    }
    for _ in 0..limits::WIDGET_RATE_CHALLENGES_PER_IP {
        assert_eq!(challenge(&app).await?, StatusCode::OK);
    }
    assert_eq!(challenge(&app).await?, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(post_form(&app, FORM, &owner, &reopened()).await?.0, StatusCode::OK);
    assert_eq!(challenge(&app).await?, StatusCode::TOO_MANY_REQUESTS);
    Ok(())
}

async fn challenge(app: &Router) -> R<StatusCode> {
    let request = Request::get("/w/v1/challenge").header("x-waqf-client-ip", "192.0.2.7");
    let request = request.header("sec-fetch-site", "same-origin").body(Body::empty())?;
    Ok(send(app, request).await?.0)
}

/// Ouvrir au public est au propriétaire ; un administrateur ferme, et règle ce qui est ouvert.
#[tokio::test]
async fn ac_p2_t37_only_the_owner_opens_to_the_public() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, false)?;
    mailbox(&pool, MAILBOX, true).await?;
    policy(&pool).await?;
    for (seed, role) in [(1, "agent"), (2, "viewer")] {
        let who = account(&pool, role, seed).await?;
        assert_eq!(get(&app, PAGE, &who).await?.0, StatusCode::NOT_FOUND, "{role}");
        for path in [HELP, FORM] {
            assert_eq!(post_form(&app, path, &who, &[]).await?.0, StatusCode::NOT_FOUND, "{role} {path}");
        }
    }
    let (owner, admin) = (account(&pool, "owner", 3).await?, account(&pool, "admin", 4).await?);
    let html = get(&app, PAGE, &admin).await?.2;
    assert!(
        html.contains(r#"value="public" disabled"#) && html.contains(r#"name="open" value="1" disabled"#),
        "{html}"
    );
    let help = |version, mode| [("help_version", version), ("help", mode)];
    let refused = "Seul un propriétaire peut ouvrir au public.";
    let (status, html) = post_form(&app, HELP, &admin, &help("0", "public")).await?;
    assert!(status == StatusCode::FORBIDDEN && html.contains(refused), "{html}");
    let (status, html) = post_form(&app, FORM, &admin, &OPEN).await?;
    assert!(status == StatusCode::FORBIDDEN && html.contains(refused), "{html}");
    assert_eq!(post_form(&app, HELP, &admin, &help("0", "preview")).await?.0, StatusCode::OK);
    assert_eq!(post_form(&app, HELP, &owner, &help("1", "public")).await?.0, StatusCode::OK);
    assert_eq!(post_form(&app, FORM, &owner, &OPEN).await?.0, StatusCode::OK);
    let html = get(&app, PAGE, &admin).await?.2;
    // Le bot, encore éteint, reste au propriétaire.
    assert_eq!(html.matches(" disabled").count(), 1, "déjà ouverts : un administrateur peut les refermer : {html}");
    let changed = reopened();
    assert_eq!(post_form(&app, FORM, &admin, &changed).await?.0, StatusCode::OK);
    assert_eq!(post_form(&app, HELP, &admin, &help("2", "off")).await?.0, StatusCode::OK);
    Ok(())
}

/// Les champs que la page marque comme refusés.
fn wrong_fields(html: &str) -> Vec<&str> {
    let mut parts: Vec<&str> = html.split(r#" aria-invalid="true""#).collect();
    parts.pop();
    parts.iter().filter_map(|part| part.rsplit(r#"name=""#).next()?.split('"').next()).collect()
}

/// Ce qui manque pour ouvrir est nommé, la saisie reste, et une page périmée n'écrase rien.
#[tokio::test]
async fn ac_p2_t37_refusals_name_what_is_missing() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app_on = app(&pool, false)?;
    let owner = account(&pool, "owner", 1).await?;
    mailbox(&pool, MAILBOX, true).await?;
    mailbox(&pool, "parallele@example.org", false).await?;
    let (status, html) = post_form(&app_on, FORM, &owner, &OPEN).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("politique de confidentialité") && html.contains("www.example.org"), "{html}");
    assert_eq!(wrong_fields(&html), ["open"], "{html}");
    assert!(html.contains(r#"id="manque""#), "{html}");
    policy(&pool).await?;
    let html = get(&app_on, PAGE, &owner).await?.2;
    assert!(!html.contains(r#"id="manque""#) && !html.contains(" disabled"), "plus rien ne manque : {html}");
    let many = "a.example.org\n".repeat(21);
    for (name, value, message) in [
        ("mailbox", "", "Choisissez une boîte"),
        ("mailbox", "inconnue@example.org", "Choisissez une boîte"),
        ("mailbox", "parallele@example.org", "Choisissez une boîte"),
        ("sites", "ok.example.org\nhttps://x.example.org/page", "Adresse de site refusée : https://x.example.org/page"),
        ("sites", "https://*.example.org", "Adresse de site refusée : https://*.example.org"),
        ("sites", many.as_str(), "20 sites au plus"),
        ("disposable", "ok.example.org\npas un domaine", "Domaine refusé : pas un domaine"),
    ] {
        let typed = OPEN.map(|(n, v)| (n, if n == name { value } else { v }));
        let (status, html) = post_form(&app_on, FORM, &owner, &typed).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{name} {value}");
        assert!(html.contains(message), "{message} : {html}");
        assert_eq!(wrong_fields(&html), [name], "{html}");
    }
    let (status, html) = post_form(&app_on, HELP, &owner, &[("help_version", "0"), ("help", "ouvert")]).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(wrong_fields(&html).is_empty(), "l'erreur du centre d'aide ne désigne aucun champ du formulaire : {html}");
    assert_eq!(get(&app_on, "/w/v1/form", "").await?.0, StatusCode::NOT_FOUND);
    assert_eq!(post_form(&app_on, FORM, &owner, &OPEN).await?.0, StatusCode::OK);
    for (path, version) in [(FORM, "form_version"), (HELP, "help_version")] {
        let (status, html) = post_form(&app_on, path, &owner, &[(version, "7"), ("help", "preview")]).await?;
        assert_eq!(status, StatusCode::CONFLICT, "{path} : {html}");
    }
    assert_eq!(get(&app_on, "/w/v1/form", "").await?.0, StatusCode::OK);
    let html = get(&app_on, PAGE, &owner).await?.2;
    let twice = html.matches(&format!(r#"<option value="{MAILBOX}""#)).count();
    assert!(twice == 1 && !html.contains("(hors service)"), "{html}");
    sqlx::query("UPDATE mailboxes SET enabled = false").execute(&pool).await?;
    assert!(get(&app_on, PAGE, &owner).await?.2.contains("(hors service)"));
    sqlx::query("UPDATE mailboxes SET enabled = true").execute(&pool).await?;

    // Un serveur sans accusés de réception ne peut pas ouvrir, et un formulaire déjà ouvert s'y ferme.
    let mute = web::router(settings()?, pool.clone(), clock()?)?;
    let html = get(&mute, PAGE, &owner).await?.2;
    assert!(html.contains("les accusés de réception sont éteints"), "{html}");
    assert_eq!(get(&mute, "/w/v1/form", "").await?.0, StatusCode::NOT_FOUND);
    let again = reopened();
    let (status, html) = post_form(&mute, FORM, &owner, &again).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{html}");
    Ok(())
}

/// Le bouton du bot : ce que le serveur impose, ce qu'il faut pour l'allumer, et qui le peut (P2-T37d).
#[tokio::test]
async fn ac_p2_t37_public_bot_shown_by_an_owner_only() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let serve = |bot: Option<BotSource>, reader: bool| -> R<Router> {
        let options = Options { bot, reports: reader.then(|| pool.clone()), ..Options::default() };
        Ok(web::router_with_options(settings()?, pool.clone(), clock()?, options)?)
    };
    let owner = account(&pool, "owner", 1).await?;
    let admin = account(&pool, "admin", 2).await?;
    let agent = account(&pool, "agent", 3).await?;
    let box_of = |html: &str, value: &str| -> R<String> {
        let after = html.split(&format!(r#"name="bot" value="{value}""#)).nth(1).ok_or("choix absent")?;
        Ok(after.split('>').next().ok_or("balise")?.trim().to_owned())
    };

    // Décidé par le serveur : ni choix à l'écran, ni enregistrement, même par un propriétaire.
    for (file, said) in [(BotSource::Off, "garde le bot éteint"), (BotSource::Example, "montre le bot d&#39;exemple")]
    {
        let app = serve(Some(file), true)?;
        let html = get(&app, PAGE, &owner).await?.2;
        assert!(html.contains(said) && !html.contains(r#"name="bot""#), "{html}");
        for to in ["live", "off", "autre"] {
            let (status, html) = post_form(&app, BOT, &owner, &[("bot_version", "0"), ("bot", to)]).await?;
            assert!(
                status == StatusCode::UNPROCESSABLE_ENTITY && html.contains("La configuration du serveur"),
                "{html}"
            );
        }
    }
    // Sans le rôle qui contrôle les versions, personne ne l'allume ; l'éteindre reste possible.
    let blind = serve(None, false)?;
    let html = get(&blind, PAGE, &owner).await?.2;
    assert_eq!((box_of(&html, "off")?.as_str(), box_of(&html, "live")?.as_str()), ("checked", "disabled"));
    assert!(html.contains("db_ro_password"), "{html}");
    let (status, html) = post_form(&blind, BOT, &owner, &[("bot_version", "0"), ("bot", "live")]).await?;
    assert!(status == StatusCode::UNPROCESSABLE_ENTITY && html.contains("db_ro_password"), "{html}");
    let saved: i64 = sqlx::query_scalar("SELECT public_bot_version FROM service_settings").fetch_one(&pool).await?;
    assert_eq!(saved, 0, "rien d'écrit jusque-là");

    let app = serve(None, true)?;
    let (_, _, html) = get(&app, PAGE, &admin).await?;
    assert_eq!((box_of(&html, "off")?.as_str(), box_of(&html, "live")?.as_str()), ("checked", "disabled"));
    let (_, _, html) = get(&app, PAGE, &owner).await?;
    assert_eq!((box_of(&html, "off")?.as_str(), box_of(&html, "live")?.as_str()), ("checked", ""));
    assert!(html.contains("fermé en ce moment") && !html.contains("db_ro_password"), "{html}");
    let live = |version| [("bot_version", version), ("bot", "live")];
    for (who, fields, expected) in [
        (&agent, live("0"), StatusCode::NOT_FOUND),
        (&admin, live("0"), StatusCode::FORBIDDEN),
        (&owner, [("bot_version", "0"), ("bot", "example")], StatusCode::UNPROCESSABLE_ENTITY),
        (&owner, live("7"), StatusCode::CONFLICT),
        (&owner, live(""), StatusCode::CONFLICT),
        (&owner, live("0"), StatusCode::OK),
        // Une version illisible n'est jamais celle de la base.
        (&owner, [("bot_version", ""), ("bot", "off")], StatusCode::CONFLICT),
        // Un administrateur l'éteint, sans pouvoir le rallumer.
        (&admin, [("bot_version", "1"), ("bot", "off")], StatusCode::OK),
        (&admin, live("2"), StatusCode::FORBIDDEN),
    ] {
        let (status, html) = post_form(&app, BOT, who, &fields).await?;
        assert_eq!(status, expected, "{fields:?} : {html}");
        if status == StatusCode::OK {
            // Dit dans la partie enregistrée seulement.
            let own = html.split(r#"<section id="bot">"#).nth(1).ok_or("partie")?;
            let own = own.split("</section>").next().ok_or("fin")?;
            assert!(own.contains("Réglages enregistrés."), "{html}");
            assert_eq!(html.matches("Réglages enregistrés.").count(), 1, "{html}");
        }
    }
    Ok(())
}
