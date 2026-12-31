//! P2-T42a : la première mise en route (`/admin/start`). Données inventées, domaines example.*.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use data_encoding::BASE64URL_NOPAD;
use domain::Timestamp;
use domain::contact_form::DisposableDomains;
use domain::proof_of_work::Difficulty;
use sqlx::PgPool;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{BotSource, ContactForm, CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
/// 2026-12-01 12:26:40 UTC.
const NOW: i64 = 1_796_128_000_000_000;
const PAGE: &str = "/admin/start";
const STEPS: [&str; 5] = ["name", "profile", "languages", "mailbox", "form"];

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

async fn get(app: &Router, path: &str, who: &str) -> R<(StatusCode, String)> {
    let req = Request::get(path).header("x-waqf-client-ip", "192.0.2.7").header(header::COOKIE, who);
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    Ok((res.status(), String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Un geste du guide : son statut, et où il mène.
async fn post(app: &Router, who: &str, body: &str) -> R<(StatusCode, Option<String>)> {
    post_to(app, PAGE, who, body).await
}

async fn post_to(app: &Router, path: &str, who: &str, body: &str) -> R<(StatusCode, Option<String>)> {
    let req = Request::get("/login").header("x-waqf-client-ip", "192.0.2.7").header(header::COOKIE, who);
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let cookie = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let req = Request::post(path)
        .header("x-waqf-client-ip", "192.0.2.7")
        .header(header::COOKIE, format!("{cookie}; {who}"))
        .header("HX-CSRF", after.split('"').next().ok_or("jeton mal formé")?)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    let res = app.clone().oneshot(req.body(Body::from(body.to_owned()))?).await?;
    let to = res.headers().get("HX-Redirect").map(|v| v.to_str().map(str::to_owned)).transpose()?;
    Ok((res.status(), to))
}

/// L'étape `step`, balises comprises.
fn step<'a>(html: &'a str, step: &str) -> R<&'a str> {
    let after = html.split_once(&format!(r#"<li id="etape-{step}""#)).ok_or(format!("{step} absente"))?.1;
    Ok(after.split("</li>").next().ok_or("fin")?)
}

/// L'étape où le guide en est.
fn current(html: &str) -> Option<&str> {
    let before = html.split_once(r#" aria-current="step""#)?.0;
    before.rsplit_once(r#"<li id="etape-"#)?.1.strip_suffix('"')
}

/// Le nombre à côté de « Mise en route » dans la navigation ; `None` : pas d'entrée.
fn left(html: &str) -> Option<&str> {
    let entry = html.split_once(r#"id="mise-en-route""#)?.1.split("</a>").next()?;
    Some(entry.split_once(r#"<span class="count">"#).map_or("", |(_, rest)| rest.trim_end_matches("</span>")))
}

/// Une boîte, et un email qu'elle a reçu si `received`.
async fn mailbox(pool: &PgPool, enabled: bool) -> R {
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
         VALUES ('aide@example.org', 'example.org', 'imap.example.org', 993, 'smtp.example.org', 587, 'mailbox-aide', $1)",
    )
    .bind(enabled)
    .execute(pool)
    .await?;
    Ok(())
}

async fn receive(pool: &PgPool, channel: &str) -> R {
    sqlx::query(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, mailbox_id, channel, status, status_since)
         SELECT c.id, m.id, $1::conv_channel, 'open', now() FROM c, mailboxes m",
    )
    .bind(channel)
    .execute(pool)
    .await?;
    Ok(())
}

/// Chaque étape se passe, dans n'importe quel ordre, et se reprend ; le guide se ferme quand on veut.
#[tokio::test]
async fn ac_p2_t42_every_step_can_be_skipped() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    let (status, html) = get(&app, PAGE, &owner).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!((current(&html), left(&html)), (Some("name"), Some("5")), "{html}");
    assert!(!html.contains(r#"id="guide-pret""#) && html.contains(r#"id="fermer-guide""#), "{html}");
    // Après un geste seulement, la lecture reprend à l'étape en cours.
    let focused = r#"id="titre-name" tabindex="-1" autofocus"#;
    assert!(!html.contains(focused) && get(&app, &format!("{PAGE}?next"), &owner).await?.1.contains(focused));
    for (rank, name) in STEPS.iter().enumerate() {
        assert!(step(&html, name)?.contains("Passer cette étape"), "{name}");
        assert_eq!(
            post(&app, &owner, &format!("gesture=pass&step={name}")).await?,
            (StatusCode::OK, Some(format!("{PAGE}?next")))
        );
        let html = get(&app, PAGE, &owner).await?.1;
        assert_eq!(current(&html), STEPS.get(rank + 1).copied(), "{name}");
        let part = step(&html, name)?;
        assert!(
            part.contains("Passée") && part.contains("Reprendre cette étape") && !part.contains("Passer cette étape"),
            "{part}"
        );
        let more = 4 - rank;
        assert_eq!(html.contains(r#"id="guide-pret""#), more == 0, "{name}");
        assert_eq!(left(&html), Some(if more == 0 { String::new() } else { more.to_string() }.as_str()), "{name}");
    }
    // Passer deux fois ne change rien ; reprendre rouvre cette étape seule.
    post(&app, &owner, "gesture=pass&step=languages").await?;
    assert_eq!(post(&app, &owner, "gesture=resume&step=languages").await?.0, StatusCode::OK);
    let html = get(&app, PAGE, &owner).await?.1;
    assert_eq!((current(&html), left(&html)), (Some("languages"), Some("1")));
    // Rien n'a été réglé en passant.
    let set: (i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT tool_version, languages_version, bot_version, form_version, mail_version FROM service_settings",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(set, (0, 0, 0, 0, 0));
    // Fermé, le guide quitte la navigation et la boîte de réception ; sa page reste, et reprendre une étape le rouvre.
    assert_eq!(post(&app, &owner, "gesture=end").await?, (StatusCode::OK, Some("/inbox".to_owned())));
    for path in ["/inbox", PAGE, "/admin"] {
        assert_eq!(left(&get(&app, path, &owner).await?.1), None, "{path}");
    }
    assert!(!get(&app, "/inbox", &owner).await?.1.contains(PAGE));
    // Sans son entrée, la page du guide se range sous « Réglages ».
    let settings = r#"href="/admin" aria-current="true""#;
    assert!(!html.contains(settings) && get(&app, PAGE, &owner).await?.1.contains(settings));
    assert!(get(&app, "/admin", &owner).await?.1.contains(r#"href="/admin/start""#));
    post(&app, &owner, "gesture=resume&step=form").await?;
    assert_eq!(left(&get(&app, PAGE, &owner).await?.1), Some("2"));
    Ok(())
}

/// Un geste inconnu ne change rien.
#[tokio::test]
async fn ac_p2_t42_unknown_gesture_refused() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    for body in ["", "gesture=pass", "gesture=pass&step=autre", "gesture=resume&step=", "gesture=autre&step=name"] {
        assert_eq!(post(&app, &owner, body).await?, (StatusCode::UNPROCESSABLE_ENTITY, None), "{body}");
    }
    assert_eq!(left(&get(&app, PAGE, &owner).await?.1), Some("5"));
    Ok(())
}

/// Une étape est faite quand la page normale l'a réglée, même passée avant ; chaque lien mène à cette page.
#[tokio::test]
async fn ac_p2_t42_step_done_by_the_normal_page() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    let html = get(&app, PAGE, &owner).await?.1;
    for (name, href) in [
        ("name", "/admin/organisation#nom-outil"),
        ("profile", "/admin/profiles"),
        ("languages", "/admin/organisation#langues"),
        ("mailbox", "/admin/mailboxes"),
        ("form", "/admin/public#formulaire"),
    ] {
        let part = step(&html, name)?;
        assert!(part.contains(&format!(r#"href="{href}""#)), "{name} : {part}");
        let (page, place) = href.split_once('#').unwrap_or((href, "main"));
        let (status, html) = get(&app, page, &owner).await?;
        assert_eq!(status, StatusCode::OK, "{href}");
        assert!(html.contains(&format!(r#"id="{place}""#)), "{href}");
        // Le chemin du retour, en tête de la page de réglage.
        let main = html.split_once(r#"<main id="main""#).ok_or("main")?.1;
        assert!(main.contains(r#"<p class="back"><a href="/admin/start">"#), "{href}");
    }
    assert!(step(&html, "mailbox")?.contains("Aucune boîte"), "{html}");
    assert!(step(&html, "name")?.contains(r#"<a class="button""#) && html.matches(r#"class="button""#).count() == 1);
    post(&app, &owner, "gesture=pass&step=name").await?;
    let body = "tool_version=0&tool_name=Aide+%3CExemple%3E";
    assert_eq!(post_to(&app, "/admin/organisation/tool-name", &owner, body).await?.0, StatusCode::OK);
    let html = get(&app, PAGE, &owner).await?.1;
    let part = step(&html, "name")?;
    assert!(part.contains("Fait") && !part.contains("Passée") && !part.contains("<form"), "{part}");
    assert!(part.contains("Aide &#60;Exemple&#62;"), "{part}");
    let body = "languages_version=0&language=fr&default_language=fr";
    assert_eq!(post_to(&app, "/admin/organisation/languages", &owner, body).await?.0, StatusCode::OK);
    let html = get(&app, PAGE, &owner).await?.1;
    assert_eq!((current(&html), left(&html)), (Some("profile"), Some("3")));
    // Les protections du bot réglées seules ne sont pas un profil.
    sqlx::query("UPDATE service_settings SET bot_second_person = 'always', bot_lockout_hours = 24, bot_version = 1")
        .execute(&pool)
        .await?;
    assert_eq!(current(&get(&app, PAGE, &owner).await?.1), Some("profile"));
    sqlx::query("UPDATE service_settings SET setup_profile = true").execute(&pool).await?;
    let html = get(&app, PAGE, &owner).await?.1;
    assert_eq!((current(&html), left(&html)), (Some("mailbox"), Some("2")));
    assert!(step(&html, "mailbox")?.contains(r#"<a class="button" href="/admin/mailboxes""#), "{html}");
    mailbox(&pool, true).await?;
    let html = get(&app, PAGE, &owner).await?.1;
    assert!(step(&html, "mailbox")?.contains(r#"<a class="button" href="/admin/sending""#), "{html}");
    Ok(())
}

/// La boîte est faite au premier email arrivé par une boîte en service ; avant, le guide dit à quelle adresse écrire.
#[tokio::test]
async fn ac_p2_t42_mailbox_done_by_a_received_email() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    mailbox(&pool, false).await?;
    let html = get(&app, PAGE, &owner).await?.1;
    assert!(step(&html, "mailbox")?.contains("Aucune boîte"), "{html}");
    sqlx::query("UPDATE mailboxes SET enabled = true").execute(&pool).await?;
    let part = get(&app, PAGE, &owner).await?.1;
    let part = step(&part, "mailbox")?;
    assert!(part.contains("aide@example.org") && part.contains("Aucun email reçu"), "{part}");
    // Une demande du formulaire n'est pas un email reçu.
    receive(&pool, "widget").await?;
    assert!(!step(&get(&app, PAGE, &owner).await?.1, "mailbox")?.contains("Fait"));
    receive(&pool, "email").await?;
    let html = get(&app, PAGE, &owner).await?.1;
    assert!(step(&html, "mailbox")?.contains("Fait"), "{html}");
    assert_eq!(left(&html), Some("4"));
    Ok(())
}

/// Le guide est au propriétaire : les autres ne voient ni page, ni entrée, ni retour. Rien à traduire dans les trois langues.
#[tokio::test]
async fn ac_p2_t42_guide_for_owners_only() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    assert_eq!(left(&get(&app, "/inbox", &owner).await?.1), Some("5"));
    let inbox = get(&app, "/inbox", &owner).await?.1;
    assert!(inbox.split_once(r#"<main id="main""#).ok_or("main")?.1.contains(r#"href="/admin/start""#), "{inbox}");
    for (seed, role) in [(2, "viewer"), (3, "agent"), (4, "admin")] {
        let who = account(&pool, role, seed).await?;
        assert_eq!(get(&app, PAGE, &who).await?.0, StatusCode::NOT_FOUND, "{role}");
        assert_eq!(post(&app, &who, "gesture=end").await?.0, StatusCode::NOT_FOUND, "{role}");
        for path in ["/inbox", "/admin/organisation", "/admin"] {
            assert!(!get(&app, path, &who).await?.1.contains(PAGE), "{role} {path}");
        }
    }
    assert_eq!(left(&get(&app, PAGE, &owner).await?.1), Some("5"), "un refus ne ferme rien");
    post(&app, &owner, "gesture=pass&step=form").await?;
    mailbox(&pool, true).await?;
    for lang in ["fr", "en", "ar"] {
        let (_, html) = get(&app, PAGE, &format!("{owner}; __Host-waqf-lang={lang}")).await?;
        for key in [">start-", "> start-", ">rail-", ">hub-", ">profile", ">org-", ">sending-", "start-title"] {
            assert!(!html.contains(key), "{key} non traduite, {lang} : {html}");
        }
    }
    Ok(())
}

/// Le formulaire allumé par le serveur est une étape faite.
#[tokio::test]
async fn ac_p2_t42_step_done_by_the_server() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let owner = account(&pool, "owner", 1).await?;
    let from = domain::EmailAddress::parse("support@example.org")?;
    let form = ContactForm::new(Vec::new(), DisposableDomains::default(), Difficulty::default(), from, None);
    let with_form = web::router_with_bot(settings()?, pool.clone(), clock()?, Some(form), (BotSource::Example, None))?;
    let html = get(&with_form, PAGE, &owner).await?.1;
    assert!(step(&html, "form")?.contains("Fait"), "{html}");
    Ok(())
}
