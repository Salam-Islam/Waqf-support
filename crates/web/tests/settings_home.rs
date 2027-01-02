//! P2-T36a : la page unique « Réglages » (`/admin`) : tout s'y atteint, avec son état, selon les droits. Données inventées,
//! domaines example.*.

use std::collections::BTreeSet;
use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use data_encoding::BASE64URL_NOPAD;
use domain::contact_form::DisposableDomains;
use domain::proof_of_work::Difficulty;
use domain::service_settings::{Everyday, Lasting, Reminders};
use domain::{EmailAddress, Timestamp};
use sqlx::PgPool;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{BotSource, ContactForm, CsrfKey, HelpCenter, IpHashKey, PublicOrigin, Settings, Version};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
/// 2026-12-01 12:26:40 UTC.
const NOW: i64 = 1_796_128_000_000_000;
const HOME: &str = "/admin";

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

fn app(pool: &PgPool) -> R<Router> {
    Ok(web::router(settings()?, pool.clone(), clock()?)?)
}

async fn account(pool: &PgPool, role: &str, seed: u8) -> R<String> {
    sqlx::query(
        "WITH a AS (INSERT INTO agents (email, display_name, role, created_at)
                    VALUES ($3 || $4 || '@example.org', $3, $3::agent_role, '2026-01-01') RETURNING id)
         INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, kind)
         SELECT sha256($1), id, t, t, t + interval '15 minutes', 'full' FROM a, to_timestamp($2 / 1000000) AS t",
    )
    .bind([seed; 32].as_slice())
    .bind(NOW)
    .bind(role)
    .bind(seed.to_string())
    .execute(pool)
    .await?;
    Ok(format!("__Host-sid={}", BASE64URL_NOPAD.encode(&[seed; 32])))
}

async fn grant(pool: &PgPool, name: &str) -> R {
    sqlx::query(
        "INSERT INTO agent_grants (agent_id, grant_name, granted_by, granted_at)
         SELECT a.id, $1::agent_grant, o.id, now() FROM agents a, agents o WHERE a.role = 'agent' AND o.role = 'owner'",
    )
    .bind(name)
    .execute(pool)
    .await?;
    Ok(())
}

async fn get(app: &Router, path: &str, cookie: &str, language: &str) -> R<(StatusCode, String)> {
    let request = Request::get(path)
        .header("x-waqf-client-ip", "192.0.2.7")
        .header(header::COOKIE, cookie)
        .header(header::ACCEPT_LANGUAGE, language)
        .body(Body::empty())?;
    let (parts, body) = app.clone().oneshot(request).await?.into_parts();
    Ok((parts.status, String::from_utf8(to_bytes(body, 1 << 22).await?.to_vec())?))
}

/// Les adresses de la liste des réglages (pas celles de la navigation).
fn links(html: &str) -> R<BTreeSet<String>> {
    let list = html.split_once(r#"id="reglages-liste""#).ok_or("liste absente")?.1;
    Ok(list.split(r#"href=""#).skip(1).filter_map(|rest| rest.split('"').next()).map(str::to_owned).collect())
}

/// Les pages d'administration, lues dans le routeur : une page neuve oubliée ici fait échouer le test.
fn pages() -> R<BTreeSet<String>> {
    let source = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs"))?;
    let built = source.split_once("Ok(Router::new()").ok_or("routeur")?.1.split("\n}").next().ok_or("fin")?;
    let mut found = BTreeSet::new();
    for route in built.split(".route(").skip(1).filter(|route| route.contains("get(")) {
        let path = route.trim_start().strip_prefix('"').and_then(|r| r.split('"').next()).ok_or("chemin")?;
        if path.starts_with("/admin/") && !path.contains('{') {
            found.insert(path.to_owned());
        }
    }
    assert!(found.len() >= 9, "pages introuvables : {found:?}");
    Ok(found)
}

/// Étapes d'un geste, ouvertes depuis la page qui les contient.
const INSIDE: [&str; 18] = [
    "/admin/ai/confirm",
    "/admin/ai/sandbox",
    "/admin/ai/service/confirm",
    "/admin/ai/service/test",
    "/admin/ai/topics",
    "/admin/audit/export",
    "/admin/links/confirm",
    "/admin/mailboxes/confirm",
    "/admin/mailboxes/edit",
    "/admin/profiles/confirm",
    "/admin/role-rights/confirm",
    "/admin/sessions/confirm",
    "/admin/settings-file/download",
    "/admin/settings/bot",
    "/admin/settings/lasting",
    "/admin/routing/rules/new",
    "/admin/team/invite",
    "/admin/updates/confirm",
];

/// Chaque page de réglage, et chaque réglage enregistré en base, s'atteint depuis la page unique ; chaque lien ouvre une
/// page qui porte l'endroit annoncé.
#[tokio::test]
async fn ac_p2_t36_every_setting_reachable() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    let (status, html) = get(&app, HOME, &owner, "fr").await?;
    assert_eq!(status, StatusCode::OK);
    let links = links(&html)?;
    let reached: BTreeSet<String> = links.iter().filter_map(|l| l.split('#').next()).map(str::to_owned).collect();
    for page in pages()?.into_iter().filter(|page| !INSIDE.contains(&page.as_str())) {
        assert!(reached.contains(&page), "{page} hors de la page « Réglages » : {links:?}");
    }
    for field in Everyday::FIELDS.iter().chain(&Lasting::FIELDS).chain(&Reminders::FIELDS) {
        let place =
            if field.name.starts_with("sla_") && field.name != "sla_soon_hours" { "objectifs" } else { field.name };
        assert!(links.contains(&format!("/admin/settings#{place}")), "{} : {links:?}", field.name);
    }
    assert!(links.contains("/admin/settings#pauses"), "durées de pause : {links:?}");
    assert!(links.contains("/admin/settings#bot"), "protections du bot : {links:?}");
    for link in &links {
        let (page, place) = link.split_once('#').map_or((link.as_str(), None), |(page, place)| (page, Some(place)));
        let (status, html) = get(&app, page, &owner, "fr").await?;
        assert_eq!(status, StatusCode::OK, "{link}");
        if let Some(place) = place {
            assert_eq!(html.matches(&format!(r#"id="{place}""#)).count(), 1, "{link} mène à un endroit précis");
        }
    }
    for language in ["fr", "ar", "en"] {
        let (_, html) = get(&app, HOME, &owner, language).await?;
        for key in ["hub-", ">settings-", ">setting-", ">org-", ">rail-", ">tool-", "-title<"] {
            assert!(!html.contains(key), "{key} non traduite, {language}");
        }
    }
    Ok(())
}

/// Chacun ne voit que ce que ses droits ouvrent ; sans aucun droit, ni lien ni page.
#[tokio::test]
async fn ac_p2_t36_home_follows_the_rights() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    account(&pool, "owner", 1).await?;
    let entry = r#"href="/admin""#;
    let agent = account(&pool, "agent", 2).await?;
    let viewer = account(&pool, "viewer", 3).await?;
    for who in [&agent, &viewer] {
        assert_eq!(get(&app, HOME, who, "fr").await?.0, StatusCode::NOT_FOUND);
        assert!(!get(&app, "/inbox", who, "fr").await?.1.contains(entry));
    }
    grant(&pool, "tag_catalog").await?;
    let (status, html) = get(&app, HOME, &agent, "fr").await?;
    assert_eq!((status, links(&html)?), (StatusCode::OK, BTreeSet::from(["/admin/tags".to_owned()])), "{html}");
    assert!(!html.contains("Formulaire de contact"), "l'état du serveur est pour qui règle l'outil");
    assert!(get(&app, "/inbox", &agent, "fr").await?.1.contains(entry));
    let admin = account(&pool, "admin", 4).await?;
    let (_, html) = get(&app, HOME, &admin, "fr").await?;
    // Une seule entrée marquée dans la navigation, ici comme sur une page de réglage.
    for page in [HOME, "/admin/tags", "/admin/settings", "/admin/routing", "/admin/audit"] {
        let (_, html) = get(&app, page, &admin, "fr").await?;
        let rail = html.split_once(r#"class="rail""#).ok_or("bande")?.1.split("profile-menu").next().ok_or("fin")?;
        assert_eq!(rail.matches("aria-current").count(), 1, "{page}");
        let marked =
            if page == HOME { r#"href="/admin" aria-current="page""# } else { r#"href="/admin" aria-current="true""# };
        assert!(rail.contains(marked), "{page} : {rail}");
    }
    assert!(html.contains("Formulaire de contact"), "{html}");
    let (status, _) = get(&app, HOME, "", "fr").await?;
    assert_eq!(status, StatusCode::SEE_OTHER);
    Ok(())
}

/// La ligne du réglage qui mène à `href` (ou qui porte ce texte), balises retirées.
fn line(html: &str, mark: &str) -> R<String> {
    let list = html.split_once(r#"id="reglages-liste""#).ok_or("liste absente")?.1;
    let row = list.split("<li").find(|row| row.contains(mark)).ok_or(format!("{mark} absent"))?;
    let row = row.split("</li>").next().ok_or("fin de ligne")?;
    let text: String = row.split('<').skip(1).filter_map(|part| part.split_once('>')).map(|(_, text)| text).collect();
    Ok(text.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// L'état de chaque réglage se lit sans l'ouvrir, et suit la base sans redémarrer.
#[tokio::test]
async fn ac_p2_t36_state_read_without_opening() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app_off = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    let (_, html) = get(&app_off, HOME, &owner, "fr").await?;
    for (mark, state) in [
        ("#nom-outil", "Waqf Support"),
        ("#couleur", "Couleur d&#39;origine"),
        ("#confidentialite", "Pas en ligne"),
        ("#repartition", "Allumée"),
        ("#signature", "Aucune"),
        ("#auto_close_hours", "jamais"),
        ("#reply_cancel_secs", "10 secondes"),
        ("#auto_resolve_hours", "7 jours"),
        ("/admin/team", "1 personne"),
        ("/admin/tags", "0 en service"),
        ("/admin/emails", "Aucun"),
        ("#formulaire", "Éteint"),
        ("#centre-aide", "Éteint"),
        ("/admin/public#bot", "Éteint"),
        ("Délai de sécurité du bot", "aucun délai"),
        ("Accord d’une deuxième personne", "Jamais : chacun publie seul"),
    ] {
        let line = line(&html, mark)?;
        assert!(line.ends_with(state), "{mark} : {line}");
    }
    sqlx::query(
        "UPDATE service_settings SET tool_name = 'Aide <Exemple>', routing_on = false, signature_fr = 'S', signature_ar = 'S',
                auto_close_hours = 720, raw_days = 90, sent_file_days = 0, lasting_version = 1",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO tags (slug, label, color, archived_at)
         SELECT s, '{\"fr\":\"U\",\"ar\":\"U\",\"en\":\"U\"}', '#2e7d32', CASE WHEN s = 'c' THEN now() END
         FROM unnest(ARRAY['a', 'b', 'c']) AS s",
    )
    .execute(&pool)
    .await?;
    account(&pool, "agent", 2).await?;
    let from = EmailAddress::parse("support@example.org")?;
    let form = ContactForm::new(Vec::new(), DisposableDomains::default(), Difficulty::default(), from, None);
    let app_on = web::router_with_bot(settings()?, pool.clone(), clock()?, Some(form), (BotSource::Example, None))?;
    let (_, html) = get(&app_on, HOME, &owner, "fr").await?;
    for (mark, state) in [
        ("#nom-outil", "Aide &#60;Exemple&#62;"),
        ("#repartition", "Coupée"),
        ("#signature", "2 langues"),
        ("#auto_close_hours", "30 jours"),
        ("#raw_days", "90 jours"),
        ("/admin/team", "2 personnes"),
        ("/admin/tags", "2 en service"),
        ("#formulaire", "Allumé"),
        (">Bot<", "Bot d&#39;exemple (se règle sur le serveur)"),
    ] {
        let line = line(&html, mark)?;
        assert!(line.ends_with(state), "{mark} : {line}");
    }
    for (mode, state) in
        [(HelpCenter::Preview, "Visible, caché des moteurs de recherche"), (HelpCenter::Public, "Public")]
    {
        let app = web::router_with_help(settings()?, pool.clone(), clock()?, mode)?;
        let line = line(&get(&app, HOME, &owner, "fr").await?.1, "#centre-aide")?;
        assert!(line.ends_with(state), "{line}");
    }
    let form = || -> R<ContactForm> {
        let from = EmailAddress::parse("support@example.org")?;
        Ok(ContactForm::new(Vec::new(), DisposableDomains::default(), Difficulty::default(), from, None))
    };
    // Sans formulaire, la page publique du bot n'existe pas ; réglé mais sans version en ligne, il n'est pas « allumé ».
    for (form, source, state) in [
        (None, BotSource::Example, "Éteint"),
        (None, BotSource::Live, "Éteint"),
        (Some(form()?), BotSource::Live, "Jamais mis en ligne"),
        (Some(form()?), BotSource::Off, "Éteint"),
    ] {
        let app = web::router_with_bot(settings()?, pool.clone(), clock()?, form, (source, Some(pool.clone())))?;
        let html = get(&app, HOME, &owner, "fr").await?.1;
        // La version en ligne se règle à l'écran ; éteint ou d'exemple par le serveur, l'écran n'y peut rien (P2-T37d).
        if source == BotSource::Live {
            assert_eq!(line(&html, "/admin/public#bot")?, format!("Bot {state}"));
        } else {
            assert_eq!(line(&html, ">Bot<")?, format!("Bot {state} (se règle sur le serveur)"));
            assert!(!html.contains("/admin/public#bot"));
        }
    }
    // Zéro n'est pas « jamais » : la réponse part tout de suite.
    sqlx::query(
        "UPDATE service_settings SET everyday_version = 1, reply_cancel_secs = 0, auto_resolve_hours = 168, sla_low_first_hours = 1,
                sla_low_resolution_hours = 1, sla_normal_first_hours = 5, sla_normal_resolution_hours = 6, sla_high_first_hours = 1,
                sla_high_resolution_hours = 1, sla_urgent_first_hours = 1, sla_urgent_resolution_hours = 1",
    ).execute(&pool).await?;
    let (_, html) = get(&app_off, HOME, &owner, "fr").await?;
    let cancel = line(&html, "#reply_cancel_secs")?;
    assert!(cancel.ends_with("envoyée Aucun délai, la réponse part tout de suite"), "{cancel}");
    let targets = line(&html, "#objectifs")?;
    assert!(targets.ends_with("Première réponse en 5 heures, priorité normale"), "{targets}");
    Ok(())
}

/// La recherche trouve un réglage par ses mots, sans accents, dans la langue de la page, et dit quand il n'y a rien.
#[tokio::test]
async fn ac_p2_t36_search_finds_a_setting() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    let all = links(&get(&app, HOME, &owner, "fr").await?.1)?;
    for (typed, language, expected) in [
        ("signature", "fr", vec!["/admin/settings#signature"]),
        ("DELAI%20annuler", "fr", vec!["/admin/settings#reply_cancel_secs"]),
        ("annuler+d%C3%A9lai", "fr", vec!["/admin/settings#reply_cancel_secs"]),
        // Le titre du sujet compte aussi.
        (
            "organisation",
            "fr",
            vec![
                "/admin/organisation#confidentialite",
                "/admin/organisation#couleur",
                "/admin/organisation#fuseau",
                "/admin/organisation#horaires",
                "/admin/organisation#langues",
                "/admin/organisation#logo",
                "/admin/organisation#nom-outil",
                "/admin/settings-file",
                "/admin/start",
                "/admin/updates",
            ],
        ),
        ("%D8%AA%D9%88%D9%82%D9%8A%D8%B9", "ar", vec!["/admin/settings#signature"]),
        ("%D8%AA%D9%8E%D9%88%D9%92%D9%82%D9%8A%D8%B9", "ar", vec!["/admin/settings#signature"]),
        ("horoscope", "fr", vec![]),
    ] {
        let (status, html) = get(&app, &format!("{HOME}?q={typed}"), &owner, language).await?;
        let expected: BTreeSet<String> = expected.into_iter().map(str::to_owned).collect();
        assert_eq!((status, links(&html)?), (StatusCode::OK, expected.clone()), "{typed}");
        assert_eq!(html.contains("Aucun réglage"), expected.is_empty(), "{typed}");
        assert_eq!(html.contains("1 réglage trouvé."), language == "fr" && expected.len() == 1, "{typed}");
        // Un sujet sans réglage trouvé ne laisse pas son titre.
        let list = html.split_once(r#"id="reglages-liste""#).ok_or("liste")?.1;
        assert_eq!(list.matches("<h2").count(), usize::from(!expected.is_empty()), "{typed}");
    }
    let (_, html) = get(&app, &format!("{HOME}?q=%22%3E%3Cb%3E"), &owner, "fr").await?;
    assert!(html.contains(r#"value="&#34;&#62;&#60;b&#62;""#), "{html}");
    let (status, html) = get(&app, &format!("{HOME}?q={}", "a".repeat(101)), &owner, "fr").await?;
    assert_eq!((status, links(&html)?), (StatusCode::OK, all), "trop longue : tout reste montré");
    assert!(html.contains("Recherche trop longue"), "{html}");
    Ok(())
}

/// P2-T51 : la version en service se lit en bas des réglages. Une image faite entre deux versions le dit, avec son code.
#[tokio::test]
async fn ac_p2_t51_running_version_shown() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let owner = account(&pool, "owner", 1).await?;
    let at = |version: Version| -> R<Router> {
        let options = web::Options { version, ..web::Options::default() };
        Ok(web::router_with_options(settings()?, pool.clone(), clock()?, options)?)
    };
    let shown = |html: &str| -> R<String> {
        let rest = html.split_once(r#"<p id="version" class="hint">"#).ok_or("version absente")?.1;
        Ok(rest.split_once("</p>").ok_or("fin")?.0.replace(['\u{2068}', '\u{2069}'], ""))
    };
    let release = at(Version::parse("1.2.3")?)?;
    for (language, text) in [("fr", "Version 1.2.3"), ("en", "Version 1.2.3"), ("ar", "الإصدار 1.2.3")] {
        let (_, html) = get(&release, HOME, &owner, language).await?;
        assert_eq!(shown(&html)?, text);
    }
    let (_, html) = get(&at(Version::parse("1.2.3+0123456789ab")?)?, HOME, &owner, "fr").await?;
    assert_eq!(shown(&html)?, "Version d&#39;essai, après la 1.2.3 <bdi>(0123456789ab)</bdi>");
    let (_, html) = get(&app(&pool)?, HOME, &owner, "fr").await?;
    assert_eq!(shown(&html)?, "Version de développement");
    Ok(())
}

#[test]
fn ac_p2_t51_version_parsed_strictly() -> R {
    assert_eq!(Version::parse("")?, Version::Development);
    assert_eq!(Version::parse("10.0.12")?, Version::Release("10.0.12".to_owned()));
    let after = Version::After { release: "1.2.3".to_owned(), commit: "0123456789ab".to_owned() };
    assert_eq!(Version::parse("1.2.3+0123456789ab")?, after);
    for wrong in [
        "1.2",
        "1.2.3.4",
        "v1.2.3",
        "1..3",
        "1.2.x",
        "1.2.3+",
        "1.2.3+0123456789a",
        "1.2.3+0123456789abc",
        "1.2.3+0123456789aB",
        "1.2.3+0123456789ag",
        "1.2.3+a+b",
        " 1.2.3",
        "1.2.1234567",
        "<b>.2.3",
    ] {
        assert!(Version::parse(wrong).is_err(), "{wrong}");
    }
    assert!(Version::parse("123456.2.3").is_ok(), "six chiffres au plus par partie");
    Ok(())
}

/// P1-T27 : un réglage rare est rangé sous un repli qui dit ce qu'il contient ; ce qui protège un compte ou des données n'y est
/// jamais. Une recherche montre tout.
#[tokio::test]
async fn ac_p1_t27_seldom_settings_folded_under_a_name() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    let (_, html) = get(&app, HOME, &owner, "fr").await?;
    let list = html.split_once(r#"id="reglages-liste""#).ok_or("liste absente")?.1;
    let folds: Vec<_> = list.split("<details").skip(1).filter_map(|part| part.split("</details>").next()).collect();
    assert_eq!(folds.len(), 5, "{list}");
    let folded = folds.concat();
    assert!(!folded.contains(" open"), "{folded}");
    for name in ["Logo, couleur, fuseau horaire", "Rappels de relecture"] {
        assert!(folded.contains(name), "{name}");
    }
    let hidden = |place: &str| folded.contains(&format!(r#"href="{place}""#));
    for seldom in ["/admin/organisation#logo", "/admin/settings#pauses", "/admin/settings#bot_report_days"] {
        assert!(hidden(seldom), "{seldom}");
    }
    for shown in [
        "/admin/team",
        "/admin/role-rights",
        "/admin/sessions",
        "/admin/audit",
        "/admin/sending",
        "/admin/mailboxes",
        "/admin/updates",
        "/admin/links",
        "/admin/ai",
        "/admin/gaps",
        "/admin/settings#bot",
        "/admin/settings#raw_days",
        "/admin/settings#received_file_days",
        "/admin/settings#bot_list_email_months",
        "/admin/organisation#confidentialite",
    ] {
        assert!(!hidden(shown) && list.contains(shown), "{shown}");
    }
    let (_, html) = get(&app, &format!("{HOME}?q=logo"), &owner, "fr").await?;
    let list = html.split_once(r#"id="reglages-liste""#).ok_or("liste absente")?.1;
    assert!(list.contains("/admin/organisation#logo") && !list.contains("<details"), "{list}");
    Ok(())
}

/// P1-T27 : un réglage dans un état anormal est redit en haut de la page, avec son lien, et marqué à sa place.
#[tokio::test]
async fn ac_p1_t27_abnormal_state_said_first() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    let first = |html: &str| -> R<String> {
        let top = html.split_once(r#"class="a-regarder""#).ok_or("bloc absent")?.1;
        Ok(top.split("</section>").next().ok_or("fin")?.to_owned())
    };
    let (_, html) = get(&app, HOME, &owner, "fr").await?;
    let top = first(&html)?;
    // Un seul propriétaire, et aucune boîte en service.
    assert!(top.contains(r#"href="/admin/team""#), "{top}");
    assert!(top.contains(r#"href="/admin/mailboxes""#) && top.contains("0 en service"), "{top}");
    assert!(!top.contains("/admin/tags"), "une étiquette absente est normale : {top}");
    let list = html.split_once(r#"id="reglages-liste""#).ok_or("liste absente")?.1;
    assert!(list.contains(r#"class="badge-alerte prudence">0 en service"#), "{list}");
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('aide@example.org', 'example.org', 'imap.example.org', 993, 'smtp.example.org', 465, 'mailbox-aide')",
    )
    .execute(&pool)
    .await?;
    let (_, html) = get(&app, HOME, &owner, "fr").await?;
    assert!(!first(&html)?.contains("/admin/mailboxes"), "{html}");
    // L'envoi est éteint au départ : rien ne partirait.
    assert!(first(&html)?.contains(r#"href="/admin/sending""#), "{html}");
    // Pour qui n'a pas le droit d'ouvrir la page, rien n'est dit.
    account(&pool, "agent", 2).await?;
    grant(&pool, "tag_catalog").await?;
    let agent = format!("__Host-sid={}", BASE64URL_NOPAD.encode(&[2; 32]));
    assert!(!get(&app, HOME, &agent, "fr").await?.1.contains("a-regarder"));
    Ok(())
}

/// P1-T27 : sur la page des délais, chaque bouton dit ce qu'il enregistre, dans les trois langues ; aucun n'est en double.
#[tokio::test]
async fn ac_p1_t27_each_save_button_says_what_it_saves() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    for (lang, bare) in [("fr", "Enregistrer"), ("en", "Save"), ("ar", "حفظ")] {
        let (_, html) = get(&app, "/admin/settings", &owner, lang).await?;
        let main = html.split_once("<main").ok_or("page")?.1;
        let mut names: Vec<_> = main
            .split("<button class=\"button-neutral\">")
            .skip(1)
            .filter_map(|b| b.split_once("</button>"))
            .map(|(name, _)| name.trim())
            .collect();
        let count = names.len();
        assert!(count >= 8 && !names.contains(&bare), "{lang} : {names:?}");
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), count, "{lang} : {names:?}");
    }
    Ok(())
}

/// P1-T27 : rappels, pauses et signature sont sous un repli qui dit ce qui est en place ; ce qui ferme, supprime ou
/// protège le bot n'y est jamais.
#[tokio::test]
async fn ac_p1_t27_seldom_sections_say_their_value_when_folded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    let (_, html) = get(&app, "/admin/settings", &owner, "fr").await?;
    let folds: Vec<_> = html
        .split("<details class=\"plus\">")
        .skip(1)
        .filter_map(|f| f.split_once("</details>"))
        .map(|f| f.0)
        .collect();
    let [reminders, pauses, signature, review, images, archives] = folds.as_slice() else {
        return Err(format!("{} replis", folds.len()).into());
    };
    for (fold, said, field) in [
        (reminders, "4 heures avant", "article_review_days"),
        (pauses, "1 heure · 4 heures · 1 jour", "pause_5_hours"),
        (signature, "Aucune", "signature_fr"),
        // P1-T29.
        (review, "30 jours", "bot_review_days"),
        (images, "0 image gardée · place pour 1000", "person_images"),
        (archives, "archives de la boîte mail", "mailbox_archive_months"),
    ] {
        let (summary, inside) = fold.split_once("</summary>").ok_or("repli")?;
        assert!(summary.contains(said) && inside.contains(field), "{said} : {summary}");
        for name in ["auto_close_hours", "raw_days", "anonymise_on", "bot_lockout_on"] {
            assert!(!fold.contains(name), "{name}");
        }
    }
    Ok(())
}

/// P2-T58 : la place des images est rangée tant qu'il en reste ; presque pleine, elle passe dans « À regarder ».
#[tokio::test]
async fn ac_p2_t58_nearly_full_image_room_said_first() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    sqlx::query("UPDATE service_settings SET library_images = 100").execute(&pool).await?;
    let first = async || -> R<String> {
        let html = get(&app, HOME, &owner, "fr").await?.1;
        assert!(html.contains("/admin/settings#images"), "{html}");
        let top = html.split_once(r#"class="a-regarder""#).ok_or("bloc absent")?.1;
        Ok(top.split("</section>").next().ok_or("fin")?.to_owned())
    };
    let send = async |count: i32| {
        sqlx::query(
            "INSERT INTO article_images (state, refusal, author_id, created_at, settled_at)
             SELECT 'refused', 'unreadable', (SELECT id FROM agents), now(), now() FROM generate_series(1, $1)",
        )
        .bind(count)
        .execute(&pool)
        .await
    };
    send(89).await?;
    assert!(!first().await?.contains("#images"));
    send(1).await?;
    let top = first().await?;
    assert!(top.contains("/admin/settings#images") && top.contains("90 images gardées · place pour 100"), "{top}");
    Ok(())
}
