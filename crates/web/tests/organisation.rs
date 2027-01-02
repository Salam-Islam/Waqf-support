//! P2-T34 : page `/admin/organisation` et politique de confidentialité publique `/privacy/{langue}`. Données inventées,
//! domaines example.*.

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
use web::{AiModel, AiPlace, ContactForm, CsrfKey, IpHashKey, Options, PrivacyUrls, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
/// 2026-12-01 12:26:40 UTC.
const NOW: i64 = 1_796_128_000_000_000;
const PAGE: &str = "/admin/organisation";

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

/// Avec le formulaire du site allumé.
fn app_with_form(pool: &PgPool, privacy: Option<PrivacyUrls>) -> R<Router> {
    let from = EmailAddress::parse("support@example.org")?;
    let form = ContactForm::new(Vec::new(), DisposableDomains::default(), Difficulty::default(), from, privacy);
    Ok(web::router_with_contact_form(settings()?, pool.clone(), clock()?, form)?)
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
    let request = Request::get(path)
        .header("x-waqf-client-ip", "192.0.2.7")
        .header(header::COOKIE, cookie)
        .header(header::ACCEPT, "text/html");
    send(app, request.body(Body::empty())?).await
}

async fn post(app: &Router, who: &str, fields: &[(&str, &str)]) -> R<(StatusCode, String)> {
    post_form(app, PAGE, who, fields).await
}

async fn post_form(app: &Router, path: &str, who: &str, fields: &[(&str, &str)]) -> R<(StatusCode, String)> {
    let form = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(fields).finish();
    let (status, _, html) = post_to(app, path, "/login", who, "application/x-www-form-urlencoded", form).await?;
    Ok((status, html))
}

/// `page` : où lire le jeton CSRF.
async fn post_to(
    app: &Router,
    path: &str,
    page: &str,
    who: &str,
    kind: &str,
    body: String,
) -> R<(StatusCode, HeaderMap, String)> {
    let (_, headers, html) = get(app, page, who).await?;
    let cookie = headers.get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let csrf = after.split('"').next().ok_or("jeton mal formé")?;
    let request = Request::post(path)
        .header("x-waqf-client-ip", "192.0.2.7")
        .header(header::COOKIE, format!("{cookie}; {who}"))
        .header("HX-CSRF", csrf)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, kind)
        .body(Body::from(body))?;
    send(app, request).await
}

const ADDRESS: &str = "1 rue des Exemples\n75000 Paris, France";

fn filled<'a>(version: &'a str, change: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    let mut fields = vec![
        ("version", version),
        ("name", "Association <Exemple>"),
        ("address", ADDRESS),
        ("contact", "donnees@example.org"),
        ("host", "Hébergeur Exemple, France"),
        ("mail_host", "Courrier Exemple, Suisse"),
        ("backup_days", "35"),
    ];
    for (name, value) in change {
        fields.retain(|(known, _)| known != name);
        fields.push((name, value));
    }
    fields
}

const EMPTY: [(&str, &str); 6] =
    [("name", ""), ("address", ""), ("contact", ""), ("host", ""), ("mail_host", ""), ("backup_days", "")];

/// D17 : l'administrateur seulement, avec le lien dans la navigation ; sans jeton CSRF, rien.
#[tokio::test]
async fn ac_p2_t34_page_needs_the_everyday_right() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    for (seed, role) in [(1, "agent"), (2, "viewer")] {
        let who = account(&pool, role, seed).await?;
        assert_eq!(get(&app, PAGE, &who).await?.0, StatusCode::NOT_FOUND, "{role}");
        assert_eq!(get(&app, "/admin", &who).await?.0, StatusCode::NOT_FOUND, "{role}");
        assert_eq!(post(&app, &who, &filled("0", &[])).await?.0, StatusCode::NOT_FOUND, "{role}");
    }
    let forged = Request::post(PAGE).header(header::ORIGIN, ORIGIN).body(Body::from("version=0"))?;
    assert_eq!(send(&app, forged).await?.0, StatusCode::FORBIDDEN);
    let admin = account(&pool, "admin", 3).await?;
    assert!(get(&app, "/admin", &admin).await?.2.contains(r#"href="/admin/organisation#confidentialite""#));
    let (status, _, html) = get(&app, PAGE, &admin).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("n&#39;est pas en ligne") && !html.contains("/privacy/"), "{html}");
    Ok(())
}

/// Remplie, la politique est en ligne pour tous, dans trois langues ; vidée, elle n'y est plus.
#[tokio::test]
async fn ac_p2_t34_filled_in_then_public_then_removed() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = account(&pool, "admin", 1).await?;
    assert_eq!(get(&app, "/privacy/fr", "").await?.0, StatusCode::NOT_FOUND);
    let (status, html) = post(&app, &admin, &filled("0", &[])).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains("Réglages enregistrés.") && html.contains(r#"href="/privacy/fr""#), "{html}");
    assert!(html.contains(r#"name="version" value="1""#), "{html}");

    for (lang, dir, title, updated) in [
        ("fr", "ltr", "Politique de confidentialité", "1er décembre 2026"),
        ("ar", "rtl", "سياسة الخصوصية", "2026"),
        ("en", "ltr", "Privacy policy", "1 December 2026"),
    ] {
        let (status, headers, html) = get(&app, &format!("/privacy/{lang}"), "").await?;
        assert_eq!(status, StatusCode::OK, "{lang}");
        assert_eq!(headers["cache-control"], "no-store");
        assert_eq!(headers["x-robots-tag"], "noindex, nofollow");
        assert!(!headers.contains_key(header::SET_COOKIE) && !html.contains("<script"), "{lang}");
        assert!(html.contains(&format!(r#"<html lang="{lang}" dir="{dir}">"#)) && html.contains(title), "{html}");
        assert!(html.contains(updated), "{html}");
        for shown in ["Association &#60;Exemple&#62;", "75000 Paris, France", "mailto:donnees@example.org", "Suisse"] {
            assert!(html.contains(shown), "{lang}, {shown} : {html}");
        }
        assert!(!html.contains("privacy-") && !html.contains("{ $v }"), "traduction absente ({lang}) : {html}");
    }
    let french = get(&app, "/privacy/fr", "").await?.2;
    assert!(!french.contains("hors de l&#39;Union européenne"), "{french}");
    for unknown in ["/privacy/de", "/privacy/FR", "/privacy"] {
        assert_eq!(get(&app, unknown, "").await?.0, StatusCode::NOT_FOUND, "{unknown}");
    }

    let (_, html) = post(&app, &admin, &filled("1", &[("outside_eu", "1")])).await?;
    assert!(html.contains(r#"value="1" checked"#), "{html}");
    assert!(get(&app, "/privacy/fr", "").await?.2.contains("hors de l&#39;Union européenne"));

    let (status, html) = post(&app, &admin, &filled("2", &EMPTY)).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("n&#39;est pas en ligne"), "{html}");
    assert_eq!(get(&app, "/privacy/fr", "").await?.0, StatusCode::NOT_FOUND);
    Ok(())
}

/// Un refus nomme le champ et garde la saisie ; une page périmée est refusée ; la même saisie ne change rien.
#[tokio::test]
async fn ac_p2_t34_refusal_names_the_field() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = account(&pool, "admin", 1).await?;
    assert_eq!(post(&app, &admin, &filled("0", &[])).await?.0, StatusCode::OK);
    let long = "x".repeat(121);
    for (change, name, message) in [
        (("host", ""), "host", "Champ à remplir : Hébergeur et pays"),
        (("name", long.as_str()), "name", "Texte trop long : Nom de l&#39;association"),
        (("address", "1\n2\n3\n4\n5"), "address", "4 lignes au plus : Adresse postale"),
        (("mail_host", "a\tb"), "mail_host", "caractère non permis : Fournisseur de la boîte mail"),
        (("contact", "non"), "contact", "Adresse email non valable"),
        (("backup_days", "0"), "backup_days", "Valeur hors des limites : Âge maximal"),
    ] {
        let (status, html) = post(&app, &admin, &filled("1", &[change])).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{name}");
        assert!(html.contains(message), "{message} : {html}");
        assert_eq!(html.matches(r#"aria-invalid="true""#).count(), 1, "{name}");
        assert!(html.contains(r#"role="alert" id="reglage-erreur""#), "refus annoncé, champ relié : {html}");
        assert!(html.contains("Courrier Exemple") || name == "mail_host", "saisie gardée : {html}");
    }
    let (status, html) = post(&app, &admin, &filled("0", &[("name", "Autre")])).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(html.contains("Un collègue a changé") && !html.contains("Autre"), "{html}");
    let unreadable = post(&app, &admin, &filled("x", &[("name", "Autre")])).await?.0;
    assert_eq!(unreadable, StatusCode::CONFLICT, "version illisible : page périmée");
    let (status, html) = post(&app, &admin, &filled("1", &[])).await?;
    assert!(status == StatusCode::OK && html.contains("Aucun changement"), "{html}");
    assert!(!html.contains(r#"role="alert""#), "pas une erreur : {html}");
    for language in ["en", "ar"] {
        let html = get(&app, PAGE, &format!("{admin}; __Host-waqf-lang={language}")).await?.2;
        assert!(!html.contains(">org-") && !html.contains("\norg-"), "{language} : {html}");
    }
    Ok(())
}

/// Avant qu'un visiteur laisse une idée au bot, la politique dit ce qui en est gardé, dans les trois langues.
#[tokio::test]
async fn ac_p5_t16_policy_covers_the_lists() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = account(&pool, "admin", 1).await?;
    post(&app, &admin, &filled("0", &[])).await?;
    for (lang, shown) in [
        ("fr", ["Une idée ou une correction envoyée par le bot", "24 mois", "36 mois"]),
        ("en", ["An idea or a correction sent through the bot", "24 months", "36 months"]),
        ("ar", ["فكرة أو تصحيح ترسلونه عبر الروبوت", "24 شهرا", "36 شهرا"]),
    ] {
        let html = get(&app, &format!("/privacy/{lang}"), "").await?.2;
        assert!(shown.iter().all(|said| html.contains(said)), "{lang} : {html}");
    }
    Ok(())
}

/// La page ne promet que les durées en vigueur : « rien n'est supprimé » tant que rien n'est réglé.
#[tokio::test]
async fn ac_p2_t34_policy_states_the_periods_in_force() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = account(&pool, "admin", 1).await?;
    post(&app, &admin, &filled("0", &[])).await?;
    let nothing = "Rien n&#39;est supprimé automatiquement.";
    let html = get(&app, "/privacy/fr", "").await?.2;
    assert_eq!(html.matches(nothing).count(), 3, "demande, copie, fichiers envoyés : {html}");
    for shown in [
        "reste aussi dans la copie d&#39;origine",
        "90 jours après la réception. Leur nom",
        "90 jours après le dernier échange",
        "180 jours",
        "35 jours au plus",
        "24 mois après l&#39;envoi",
        "36 mois après que nous l&#39;avons traitée",
    ] {
        assert!(html.contains(shown), "{shown} : {html}");
    }
    // P2-T40b : la page suit les durées réglées, pas une constante.
    sqlx::query(
        "UPDATE service_settings SET received_file_days = 120, bot_list_email_months = 6, bot_list_settled_months = 7,
           article_feedback_days = 45, auto_close_hours = 0, raw_days = 0, sent_file_days = 0",
    )
    .execute(&pool)
    .await?;
    let html = get(&app, "/privacy/fr", "").await?.2;
    for shown in
        ["120 jours après la réception. Leur nom", "6 mois après l&#39;envoi", "7 mois après que nous", "45 jours"]
    {
        assert!(html.contains(shown), "{shown} : {html}");
    }
    // P2-T8b5 : cochée, l'anonymisation donne un terme aux demandes.
    sqlx::query("UPDATE service_settings SET anonymise_months = 24").execute(&pool).await?;
    let html = get(&app, "/privacy/fr", "").await?.2;
    assert!(html.contains("24 mois après la fin de votre dernière demande"), "{html}");
    assert_eq!(html.matches(nothing).count(), 2, "copie, fichiers envoyés : {html}");
    sqlx::query("UPDATE service_settings SET anonymise_months = 0").execute(&pool).await?;
    sqlx::query("UPDATE service_settings SET received_file_days = 0").execute(&pool).await?;
    assert_eq!(get(&app, "/privacy/fr", "").await?.2.matches(nothing).count(), 4, "pièces gardées");
    sqlx::query("UPDATE service_settings SET received_file_days = 90").execute(&pool).await?;
    let set = async |close: i32, raw: i32, sent: i32| {
        sqlx::query("UPDATE service_settings SET auto_close_hours = $1, raw_days = $2, sent_file_days = $3")
            .bind(close)
            .bind(raw)
            .bind(sent)
            .execute(&pool)
            .await
    };
    set(720, 60, 365).await?;
    let html = get(&app, "/privacy/fr", "").await?.2;
    assert!(
        html.contains("60 jours après la réception, une fois") && html.contains("365 jours après la ferm"),
        "{html}"
    );
    assert_eq!(html.matches(nothing).count(), 1, "{html}");
    // Clôture éteinte ensuite : les demandes déjà fermées perdent quand même leurs fichiers, la page le dit donc toujours.
    set(0, 60, 365).await?;
    let html = get(&app, "/privacy/fr", "").await?.2;
    assert!(html.contains("365 jours après la ferm") && html.matches(nothing).count() == 1, "{html}");
    set(720, 60, 0).await?;
    let html = get(&app, "/privacy/fr", "").await?.2;
    assert!(!html.contains("0 jours après la ferm") && html.matches(nothing).count() == 2, "{html}");
    Ok(())
}

/// Le formulaire du site mène à cette page, qui ne se retire plus ; à une autre adresse si le serveur en donne une.
#[tokio::test]
async fn ac_p2_t34_site_form_links_to_our_policy() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = account(&pool, "admin", 1).await?;
    let ours = app_with_form(&pool, None)?;
    for lang in ["fr", "ar", "en"] {
        let html = get(&ours, &format!("/w/v1/form?lang={lang}"), "").await?.2;
        assert!(html.contains(&format!(r#"<a href="/privacy/{lang}" target="_blank""#)), "{html}");
    }
    assert_eq!(post(&ours, &admin, &filled("0", &[])).await?.0, StatusCode::OK);
    let (status, html) = post(&ours, &admin, &filled("1", &EMPTY)).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("ne peut pas être retirée"), "{html}");
    assert_eq!(get(&ours, "/privacy/fr", "").await?.0, StatusCode::OK);

    let elsewhere = PrivacyUrls::parse("https://www.example.org/vie-privee", None, None)?;
    let theirs = app_with_form(&pool, Some(elsewhere))?;
    assert!(get(&theirs, "/w/v1/form", "").await?.2.contains("https://www.example.org/vie-privee"));
    assert_eq!(post(&theirs, &admin, &filled("1", &EMPTY)).await?.0, StatusCode::OK);
    Ok(())
}

/// Page publique : même limite par IP que le centre d'aide, même quand il est éteint.
#[tokio::test]
async fn ac_p2_t34_policy_is_rate_limited() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    for _ in 0..limits::HELP_PAGES_MAX_PER_IP {
        assert_eq!(get(&app, "/privacy/fr", "").await?.0, StatusCode::NOT_FOUND);
    }
    let (status, headers, _) = get(&app, "/privacy/fr", "").await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(headers.contains_key(header::RETRY_AFTER));
    Ok(())
}

/// La politique dit qu'aucune intelligence artificielle ne lit les messages, sauf quand le propriétaire en allume une : elle le
/// dit alors aussitôt, dans les trois langues, avec ce qui est gardé.
#[tokio::test]
async fn ac_p2_t34_no_ai_while_the_policy_says_so() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = account(&pool, "admin", 1).await?;
    post(&app, &admin, &filled("0", &[])).await?;
    let texts = [
        (
            "fr",
            "aucune intelligence artificielle ne lit vos messages",
            ["installée sur nos serveurs", "Les réponses proposées, les traductions"],
        ),
        (
            "en",
            "no artificial intelligence reads your messages",
            ["on our own servers", "Replies suggested, translations"],
        ),
        ("ar", "ولا يقرأ أي ذكاء اصطناعي", ["مثبَّت على خوادمنا", "الردود التي يقترحها الذكاء"]),
    ];
    // Éteinte après avoir servi, l'IA ne lit plus rien, mais ses textes gardés restent annoncés (`kept`).
    for (on, kept) in [
        (false, None),
        (true, None),
        (false, Some(AI_DRAFT_KEPT)),
        (false, Some(AI_TEXT_KEPT)),
        (false, Some(AI_TAG_KEPT)),
    ] {
        sqlx::query("UPDATE service_settings SET ai_on = $1").bind(on).execute(&pool).await?;
        if let Some(kept) = kept {
            sqlx::raw_sql(kept).execute(&pool).await?;
        }
        for (lang, none, some) in texts {
            let html = get(&app, &format!("/privacy/{lang}"), "").await?.2;
            assert_eq!(html.contains(none), !on, "{lang} : {html}");
            let [reads, keeps] = some;
            assert_eq!((html.contains(reads), html.contains(keeps)), (on, on || kept.is_some()), "{lang} : {html}");
        }
    }
    Ok(())
}

/// P6-T4a : la politique dit que chaque nouvelle demande est lue dès son arrivée, seulement quand c'est le cas.
#[tokio::test]
async fn ac_p6_t4_policy_says_when_every_request_is_read() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = account(&pool, "admin", 1).await?;
    post(&app(&pool)?, &admin, &filled("0", &[])).await?;
    let model = Options { ai: Some(AiModel::new(AiPlace::Ours, |_| 0)), ..Options::default() };
    let app = web::router_with_options(settings()?, pool.clone(), clock()?, model)?;
    for (set, told) in [
        ("ai_on = true, ai_uses = '{}'", false),
        ("ai_on = false, ai_uses = '{tags:server}'", false),
        ("ai_on = true, ai_uses = '{tags:server}'", true),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE service_settings SET {set}"))).execute(&pool).await?;
        for (lang, text) in [("fr", "dès son arrivée"), ("en", "as soon as it arrives"), ("ar", "فور وصوله")]
        {
            let html = get(&app, &format!("/privacy/{lang}"), "").await?.2;
            assert_eq!(html.contains(text), told, "{set} {lang} : {html}");
        }
    }
    Ok(())
}

/// P1-T25d : allumée pour la seule voix, aucune IA ne lit un message, et la politique ne dit pas le contraire.
#[tokio::test]
async fn ac_p1_t25_voice_alone_reads_no_message() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = account(&pool, "admin", 1).await?;
    post(&app(&pool)?, &admin, &filled("0", &[])).await?;
    sqlx::raw_sql("UPDATE service_settings SET ai_on = true").execute(&pool).await?;
    for (texts, reads) in [(false, false), (true, true)] {
        let options = Options {
            voice: Some(Arc::new(|_, _, _| Box::pin(async { Ok(String::new()) }))),
            ai: texts.then(|| AiModel::new(AiPlace::Ours, |_| 0)),
            ..Options::default()
        };
        let app = web::router_with_options(settings()?, pool.clone(), clock()?, options)?;
        let html = get(&app, "/privacy/fr", "").await?.2;
        assert_eq!(html.contains("installée sur nos serveurs"), reads, "{html}");
        assert_eq!(html.contains("aucune intelligence artificielle ne lit vos messages"), !reads);
    }
    Ok(())
}

/// Un brouillon de l'IA fini, et son texte.
const AI_DRAFT_KEPT: &str = "
    INSERT INTO contacts (id, display_name) VALUES ('00000000-0000-4000-8000-0000000000c1', 'Zubayr');
    INSERT INTO conversations (id, contact_id, channel, status, status_since)
      VALUES ('00000000-0000-4000-8000-0000000000c2', '00000000-0000-4000-8000-0000000000c1', 'email', 'open', now());
    INSERT INTO messages (id, conversation_id, kind, author_contact_id, body_text)
      VALUES ('00000000-0000-4000-8000-0000000000c3', '00000000-0000-4000-8000-0000000000c2', 'inbound',
              '00000000-0000-4000-8000-0000000000c1', 'Bonjour');
    INSERT INTO ai_runs (id, conversation_id, message_id, requested_by, requested_at, lang, started_at, finished_at, model,
                         rules_version, proposal)
      SELECT '00000000-0000-4000-8000-0000000000c4', '00000000-0000-4000-8000-0000000000c2',
             '00000000-0000-4000-8000-0000000000c3', id, now(), 'fr', now(), now(), 'essai', 1, 'answer' FROM agents LIMIT 1;
    INSERT INTO ai_drafts (run_id, body) VALUES ('00000000-0000-4000-8000-0000000000c4', 'Bonjour');";

/// Plus de brouillon, mais une traduction demandée.
const AI_TEXT_KEPT: &str = "
    DELETE FROM ai_runs;
    INSERT INTO ai_texts (kind, conversation_id, message_id, requested_by, requested_at, lang)
      SELECT 'message', '00000000-0000-4000-8000-0000000000c2', '00000000-0000-4000-8000-0000000000c3', id, now(), 'fr' FROM agents LIMIT 1;";

/// Plus de traduction, mais une étiquette proposée (P6-T4a).
const AI_TAG_KEPT: &str = "
    DELETE FROM ai_texts;
    INSERT INTO ai_tags (conversation_id, message_id, started_at, calls, input_used, output_used, model, rules_version)
      VALUES ('00000000-0000-4000-8000-0000000000c2', '00000000-0000-4000-8000-0000000000c3', now(), 1, 1, 1, 'essai', 1);";

const NAME_PAGE: &str = "/admin/organisation/tool-name";

/// Ce que `/invitation/…/options` et `/passkeys/new/options` donnent à l'appareil comme nom.
async fn device_name(app: &Router, path: &str, page: &str, who: &str, json: &str) -> R<serde_json::Value> {
    let (status, _, body) = post_to(app, path, page, who, "application/json", json.to_owned()).await?;
    assert_eq!(status, StatusCode::OK, "{path} : {body}");
    let options: serde_json::Value = serde_json::from_str(&body)?;
    Ok(options.pointer("/publicKey/rp/name").ok_or("nom absent")?.clone())
}

/// AC-ADMIN-3-1 : le nom choisi remplace celui d'origine sur les pages publiques, à la connexion, dans l'outil et sur
/// l'appareil qui garde la passkey ; vidé, celui d'origine revient.
#[tokio::test]
async fn ac_p2_t35_name_shown_everywhere() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_with_form(&pool, None)?;
    let admin = account(&pool, "admin", 1).await?;
    let (token, hash) = web::invitation::new_invitation_token()?;
    let inviter: String = sqlx::query_scalar("SELECT id::text FROM agents").fetch_one(&pool).await?;
    let (guest, now) = (EmailAddress::parse("invitee@example.org")?, Timestamp::from_unix_micros(NOW)?);
    let (role, inviter) = (domain::role::Role::Agent, domain::AgentId::parse(&inviter)?);
    store::invitations::create(&mut *pool.acquire().await?, &hash, &guest, role, inviter, now).await?;
    let invitation = format!("/invitation/{}", token.as_str());
    let options = format!("{invitation}/options");
    let pages = [("/", ""), ("/login", ""), ("/w/v1/form?lang=fr", ""), (PAGE, admin.as_str()), (&invitation, "")];

    for (path, who) in pages {
        let (status, _, html) = get(&app, path, who).await?;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert!(html.contains("Waqf Support"), "{path} : {html}");
    }
    let guest = r#"{"display_name":"Aïcha"}"#;
    assert_eq!(device_name(&app, &options, &invitation, "", guest).await?, "Waqf Support");

    let arabic = "/w/v1/home?lang=ar";
    assert!(get(&app, arabic, "").await?.2.contains("دعم الوقف"));

    let typed = [("tool_version", "0"), ("tool_name", " Aide <Exemple> ")];
    let (status, html) = post_form(&app, NAME_PAGE, &admin, &typed).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains("Réglages enregistrés.") && html.contains(r#"value="Aide &#60;Exemple&#62;""#), "{html}");
    // Dit dans la partie enregistrée, pas dans l'autre.
    let (part, rest) = html
        .split_once(r#"<section id="nom-outil""#)
        .and_then(|(_, rest)| rest.split_once("</section>"))
        .ok_or("partie")?;
    assert!(part.contains("Réglages enregistrés.") && !rest.contains("Réglages enregistrés."), "{html}");
    for (path, who) in pages {
        let html = get(&app, path, who).await?.2.replace(r#"placeholder="Waqf Support""#, "");
        assert!(html.contains("Aide &#60;Exemple&#62;") && !html.contains("Waqf Support"), "{path} : {html}");
    }
    let html = get(&app, arabic, "").await?.2;
    assert!(html.contains("Aide &#60;Exemple&#62;") && !html.contains("دعم الوقف"), "{html}");
    assert_eq!(device_name(&app, &options, &invitation, "", guest).await?, "Aide <Exemple>");
    let adding = account(&pool, "agent", 2).await?;
    sqlx::query("UPDATE sessions SET kind = 'recovery' WHERE id_hash = sha256($1)")
        .bind([2u8; 32].as_slice())
        .execute(&pool)
        .await?;
    assert_eq!(device_name(&app, "/passkeys/new/options", "/login", &adding, "{}").await?, "Aide <Exemple>");

    let (status, _) = post_form(&app, NAME_PAGE, &admin, &[("tool_version", "1"), ("tool_name", "")]).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(get(&app, "/login", "").await?.2.contains("Waqf Support"));
    Ok(())
}

/// D17 pour écrire ; un refus dit pourquoi et garde la saisie ; une page périmée n'écrase rien.
#[tokio::test]
async fn ac_p2_t35_name_refusals() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let name = |version, name| [("tool_version", version), ("tool_name", name)];
    for (seed, role) in [(1, "agent"), (2, "viewer")] {
        let who = account(&pool, role, seed).await?;
        assert_eq!(post_form(&app, NAME_PAGE, &who, &name("0", "X")).await?.0, StatusCode::NOT_FOUND, "{role}");
    }
    let admin = account(&pool, "admin", 3).await?;
    let long = "é".repeat(limits::TOOL_NAME_MAX_CHARS + 1);
    for (typed, message) in [
        (long.as_str(), "Texte trop long : Nom de l&#39;outil"),
        ("a\tb", "caractère non permis : Nom de l&#39;outil"),
        ("\u{200B}", "caractère non permis : Nom de l&#39;outil"),
    ] {
        let (status, html) = post_form(&app, NAME_PAGE, &admin, &name("0", typed)).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(html.contains(message) && html.contains(typed), "{html}");
        assert!(html.contains(r#"aria-invalid="true" aria-describedby="aide-nom reglage-erreur-nom""#), "{html}");
    }
    assert_eq!(post_form(&app, NAME_PAGE, &admin, &name("0", "Premier")).await?.0, StatusCode::OK);
    let (_, html) = post_form(&app, NAME_PAGE, &admin, &name("1", "Premier")).await?;
    assert!(html.contains(r#"name="tool_version" value="1""#), "{html}");
    // Une version illisible n'est jamais celle de la base.
    assert_eq!(post_form(&app, NAME_PAGE, &admin, &name("illisible", "Second")).await?.0, StatusCode::CONFLICT);
    let (status, html) = post_form(&app, NAME_PAGE, &admin, &name("0", "Second")).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(html.contains(r#"value="Premier""#) && !html.contains("Second"), "{html}");
    Ok(())
}

/// Aucune page n'affiche le nom d'origine sans passer par le réglage ; seul le champ du réglage le montre, en exemple.
#[test]
fn ac_p2_t35_every_page_asks_for_the_chosen_name() -> R {
    let mut seen = 0;
    for file in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/templates"))? {
        let path = file?.path();
        let text = std::fs::read_to_string(&path)?;
        seen += text.matches("tr.app_name()").count();
        if !path.ends_with("admin_organisation.html") {
            assert!(!text.contains("app-name") && !text.contains("Waqf Support"), "{}", path.display());
        }
    }
    assert!(seen > 10, "{seen}");
    Ok(())
}

/// AC-ADMIN-1-7 : le fuseau se choisit dans la liste de la base (D17) ; refusé, celui en vigueur revient.
#[tokio::test]
async fn ac_p2_t40_zone_saved_or_explained() -> R {
    const ZONE: &str = "/admin/organisation/time-zone";
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let zone = |version, name| [("zone_version", version), ("time_zone", name)];
    let agent = account(&pool, "agent", 1).await?;
    assert_eq!(post_form(&app, ZONE, &agent, &zone("0", "Europe/Paris")).await?.0, StatusCode::NOT_FOUND);
    let admin = account(&pool, "admin", 2).await?;
    let part = |html: &str| -> R<String> {
        let part = html.split_once(r#"<section id="fuseau""#).and_then(|(_, rest)| rest.split_once("</section>"));
        Ok(part.ok_or("partie")?.0.to_owned())
    };
    let first = part(&get(&app, PAGE, &admin).await?.2)?;
    assert!(first.contains(r#"<option value="UTC" selected>UTC</option>"#), "{first}");
    assert!(first.contains(r#"<option value="America/Los_Angeles">America/Los Angeles</option>"#), "{first}");

    let (status, html) = post_form(&app, ZONE, &admin, &zone("0", "Europe/Paris")).await?;
    let saved = part(&html)?;
    assert_eq!(status, StatusCode::OK);
    assert!(saved.contains("Réglages enregistrés.") && saved.contains(r#"value="Europe/Paris" selected"#), "{saved}");
    assert!(saved.contains(r#"name="zone_version" value="1""#), "{saved}");
    assert_eq!(saved.matches(" selected").count(), 1);
    assert!(get(&app, "/admin", &admin).await?.2.contains("Europe/Paris"));
    assert!(part(&post_form(&app, ZONE, &admin, &zone("1", "Europe/Paris")).await?.1)?.contains("Aucun changement"));

    for (seen, bad) in [("1", "Mars/Olympus"), ("1", "a b"), ("0", "")] {
        let (status, html) = post_form(&app, ZONE, &admin, &zone(seen, bad)).await?;
        let refused = part(&html)?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
        assert!(refused.contains("choisissez un fuseau") && refused.contains(r#"aria-invalid="true""#), "{refused}");
        assert_eq!(refused.matches("reglage-erreur-fuseau").count(), 2, "le champ dit son erreur : {refused}");
        assert!(refused.contains(r#"value="Europe/Paris" selected"#), "{refused}");
        assert!(
            refused.contains(&format!(r#"name="zone_version" value="{seen}""#)),
            "périmée, elle le reste : {refused}"
        );
    }
    // Sans version, la page est tenue pour périmée.
    let unseen = post_form(&app, ZONE, &admin, &[("time_zone", "UTC")]).await?;
    assert_eq!(unseen.0, StatusCode::CONFLICT);
    let (status, html) = post_form(&app, ZONE, &admin, &zone("0", "UTC")).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(part(&html)?.contains(r#"value="Europe/Paris" selected"#), "{html}");
    for language in ["en", "ar"] {
        let html = get(&app, PAGE, &format!("{admin}; __Host-waqf-lang={language}")).await?.2;
        assert!(!html.contains("org-zone"), "{language}");
    }
    // Un fuseau que la base ne propose pas (ou plus) reste montré.
    sqlx::query("UPDATE service_settings SET time_zone = 'Europe/Ancienne'").execute(&pool).await?;
    let old = part(&get(&app, PAGE, &admin).await?.2)?;
    assert!(old.contains("<option value=\"Europe/Ancienne\" selected>Europe/Ancienne</option>"), "{old}");
    Ok(())
}

const LANGUAGES: &str = "/admin/organisation/languages";

/// Une page lue avec ce cookie et cet `Accept-Language`.
async fn read_in(app: &Router, path: &str, cookie: &str, browser: &str) -> R<(StatusCode, String)> {
    let request = Request::get(path)
        .header("x-waqf-client-ip", "192.0.2.7")
        .header(header::COOKIE, cookie)
        .header(header::ACCEPT, "text/html");
    let (status, _, html) = send(app, request.header(header::ACCEPT_LANGUAGE, browser).body(Body::empty())?).await?;
    Ok((status, html))
}

/// Un enregistrement recharge toute la page (menu du profil compris), qui le dit au retour.
async fn save_languages(app: &Router, who: &str, version: &str, codes: &[&str], default: &str) -> R<String> {
    let mut form = vec![("languages_version", version), ("default_language", default)];
    form.extend(codes.iter().map(|code| ("language", *code)));
    let form = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(form).finish();
    let (status, headers, html) =
        post_to(app, LANGUAGES, "/login", who, "application/x-www-form-urlencoded", form).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    let back = headers.get("hx-redirect").ok_or("pas de retour")?.to_str()?;
    assert_eq!(back, "/admin/organisation?saved=1");
    Ok(get(app, back, who).await?.2)
}

/// Une langue que l'organisation ne propose pas n'est ni montrée ni choisie, au public comme à l'équipe.
#[tokio::test]
async fn ac_p2_t41_unused_language_never_offered() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let from = EmailAddress::parse("support@example.org")?;
    let form = ContactForm::new(Vec::new(), DisposableDomains::default(), Difficulty::default(), from, None);
    let app = web::router_with_bot(settings()?, pool.clone(), clock()?, Some(form), (web::BotSource::Example, None))?;
    let admin = account(&pool, "admin", 1).await?;
    assert_eq!(post(&app, &admin, &filled("0", &[])).await?.0, StatusCode::OK);
    let agent = account(&pool, "agent", 2).await?;
    let script = async || -> R<String> { Ok(read_in(&app, "/w/v1/button.js", "", "").await?.1) };
    let choices = |html: &str| ["fr", "ar", "en"].map(|l| html.contains(&format!(r#"name="value" value="{l}""#)));
    assert!(script().await?.contains(r#"const offered = ["fr", "ar", "en"];"#));
    assert_eq!(choices(&read_in(&app, "/inbox", &agent, "ar").await?.1), [true; 3]);

    let english = format!("{admin}; __Host-waqf-lang=en");
    let html = save_languages(&app, &english, "0", &["ar", "en"], "ar").await?;
    let part = html.split_once(r#"<section id="langues""#).ok_or("partie")?.1;
    assert!(part.split("</section>").next().is_some_and(|part| part.contains(r#"<p role="status""#)), "{part}");

    // Chaque page suit le navigateur parmi les langues proposées, sinon celle par défaut ; ni cookie ni adresse n'y échappent.
    let french = format!("{agent}; __Host-waqf-lang=fr");
    for path in ["/login", "/w/v1/home", "/w/v1/form", "/w/v1/form?lang=fr", "/demo", "/inbox"] {
        for (browser, lang) in [("fr", "ar"), ("fr, en", "en"), ("de", "ar"), ("", "ar")] {
            let who = if path == "/inbox" { french.as_str() } else { "__Host-waqf-lang=fr" };
            let (_, html) = read_in(&app, path, who, browser).await?;
            assert!(html.contains(&format!(r#"<html lang="{lang}""#)), "{path} {browser}");
            // Le filtre de la file garde la langue des demandes.
            let shown = path != "/inbox" && html.contains("Français");
            assert!(!shown && !html.contains(r#"hreflang="fr""#), "{path} {browser}");
        }
    }
    assert_eq!(choices(&read_in(&app, "/inbox", &agent, "en").await?.1), [false, true, true]);
    assert!(script().await?.contains(r#"const offered = ["ar", "en"];"#));
    let policy = read_in(&app, "/privacy/en", "", "").await?.1;
    assert!(policy.contains(r#"href="/privacy/ar""#) && !policy.contains(r#"href="/privacy/fr""#), "{policy}");
    // Le bot garde ses langues : la sienne se choisit toujours.
    let bot = read_in(&app, "/w/v1/bot?lang=fr", "", "en").await?.1;
    assert!(bot.contains(r#"<html lang="fr""#) && bot.contains(r#"hreflang="ar""#), "{bot}");
    assert!(read_in(&app, "/w/v1/bot?lang=xx", "", "en").await?.1.contains(r#"<html lang="en""#));
    // Un lien déjà donné mène toujours à la politique.
    assert_eq!(read_in(&app, "/privacy/fr", "", "").await?.0, StatusCode::OK);
    let choose = async |code| {
        Ok::<_, Box<dyn std::error::Error>>(
            post_form(&app, "/preferences/language", &agent, &[("value", code)]).await?.0,
        )
    };
    assert_eq!((choose("fr").await?, choose("en").await?), (StatusCode::BAD_REQUEST, StatusCode::OK));

    // Une seule langue : plus de choix à faire.
    save_languages(&app, &english, "1", &["en"], "en").await?;
    let inbox = read_in(&app, "/inbox", &french, "fr").await?.1;
    assert!(!inbox.contains("/preferences/language") && !inbox.contains("profile-language"), "{inbox}");
    assert!(script().await?.contains(r#"const offered = ["en"];"#));
    for path in ["/w/v1/home", "/w/v1/form", "/demo", "/privacy/en"] {
        assert!(!read_in(&app, path, "", "fr").await?.1.contains("hreflang="), "{path}");
    }
    // À une adresse d'avant, la seule langue proposée reste au choix.
    assert!(read_in(&app, "/privacy/fr", "", "").await?.1.contains(r#"href="/privacy/en""#));
    Ok(())
}

#[tokio::test]
async fn ac_p2_t41_languages_saved_or_explained() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let form = |version: &'static str, codes: &[&'static str], default: &'static str| {
        let mut form = vec![("languages_version", version), ("default_language", default)];
        form.extend(codes.iter().map(|code| ("language", *code)));
        form
    };
    let part = |html: &str| -> R<String> {
        let part = html.split_once(r#"<section id="langues""#).and_then(|(_, rest)| rest.split_once("</section>"));
        Ok(part.ok_or("partie")?.0.to_owned())
    };
    let checked = |part: &str| part.matches(" checked").count();
    let agent = account(&pool, "agent", 1).await?;
    assert_eq!(post_form(&app, LANGUAGES, &agent, &form("0", &["fr"], "fr")).await?.0, StatusCode::NOT_FOUND);
    let account = account(&pool, "admin", 2).await?;
    let admin = format!("{account}; __Host-waqf-lang=fr");
    let first = part(&get(&app, PAGE, &admin).await?.2)?;
    assert_eq!(checked(&first), 3);
    assert!(first.contains(r#"<option value="fr" lang="fr" selected>Français</option>"#), "{first}");

    for (codes, default, said, marked) in [
        (&[][..], "fr", "gardez au moins une langue", 3),
        (&["ar", "en"], "fr", "la langue par défaut doit être cochée", 1),
        (&["fr", "de"], "fr", "la langue par défaut doit être cochée", 1),
        (&["fr"], "", "la langue par défaut doit être cochée", 1),
        (&["fr", "ar", "en", "de"], "fr", "la langue par défaut doit être cochée", 1),
    ] {
        let (status, html) = post_form(&app, LANGUAGES, &admin, &form("0", codes, default)).await?;
        let refused = part(&html)?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{codes:?}");
        assert!(refused.contains(said), "{codes:?} {refused}");
        assert_eq!(refused.matches(r#"aria-invalid="true""#).count(), marked, "{refused}");
        assert_eq!(refused.matches("reglage-erreur-langues").count(), 2, "le champ dit son erreur : {refused}");
        assert_eq!(checked(&refused), codes.iter().filter(|code| **code != "de").count(), "la saisie reste");
    }
    // Sans version lisible, ou déjà changée par un collègue : rien ne s'enregistre.
    let unseen = [("language", "fr"), ("default_language", "fr")];
    assert_eq!(post_form(&app, LANGUAGES, &admin, &unseen).await?.0, StatusCode::CONFLICT);
    let saved = part(&save_languages(&app, &admin, "0", &["en", "fr"], "en").await?)?;
    assert_eq!(checked(&saved), 2);
    assert!(saved.contains(r#"value="en" lang="en" selected"#) && saved.contains("Réglages enregistrés."), "{saved}");
    let again = post_form(&app, LANGUAGES, &admin, &form("1", &["fr", "en"], "en")).await?;
    assert!(part(&again.1)?.contains("Aucun changement"));
    assert_eq!(post_form(&app, LANGUAGES, &admin, &form("0", &["fr"], "fr")).await?.0, StatusCode::CONFLICT);
    // Même quand la version de la base est 1.
    assert_eq!(post_form(&app, LANGUAGES, &admin, &unseen).await?.0, StatusCode::CONFLICT);
    let hub = get(&app, "/admin", &admin).await?.2;
    assert!(hub.contains("Français · English"), "{hub}");
    let line: String = sqlx::query_scalar(
        "SELECT details::text FROM audit.audit_log WHERE action = 'settings.changed' ORDER BY seq DESC LIMIT 1",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(line, r#"{"setting": "languages"}"#);
    for language in ["en", "ar"] {
        let html = get(&app, PAGE, &format!("{account}; __Host-waqf-lang={language}")).await?.2;
        assert!(!html.contains("org-language"), "{language}");
    }
    Ok(())
}

const ACCENT: &str = "/admin/organisation/accent";

/// Enregistre une couleur et rend la page au retour.
async fn save_accent(app: &Router, who: &str, fields: &[(&str, &str)]) -> R<String> {
    let form = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(fields).finish();
    let (status, headers, html) =
        post_to(app, ACCENT, "/login", who, "application/x-www-form-urlencoded", form).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    let back = headers.get("hx-redirect").ok_or("pas de retour")?.to_str()?;
    assert_eq!(back, "/admin/organisation?saved=accent");
    Ok(get(app, back, who).await?.2)
}

fn accent_part(html: &str) -> R<String> {
    let part = html.split_once(r#"<section id="couleur""#).and_then(|(_, rest)| rest.split_once("</section>"));
    Ok(part.ok_or("partie")?.0.to_owned())
}

/// AC-ADMIN-3-2 : la couleur choisie colore tout de suite les pages publiques, la connexion, l'outil et le bouton du site ; celle
/// d'origine revient sur demande. Chaque page charge la feuille par son empreinte.
#[tokio::test]
async fn ac_p2_t35_accent_colours_every_page() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_with_form(&pool, None)?;
    let admin = account(&pool, "admin", 1).await?;
    let pages = [
        ("/login", ""),
        ("/w/v1/home?lang=ar", ""),
        ("/w/v1/form?lang=fr", ""),
        ("/offline", ""),
        ("/nulle-part", ""),
        ("/admin/tags", admin.as_str()),
    ];
    for (path, who) in pages {
        assert!(!get(&app, path, who).await?.2.contains("waqf-couleur"), "{path} : couleur d'origine");
    }
    let (_, _, button) = get(&app, "/w/v1/button.js", "").await?;
    assert_eq!((button.matches("#2743B8").count(), button.matches("#A9B8FF").count()), (3, 2), "bouton d'origine");

    let html = save_accent(&app, &admin, &[("accent_version", "0"), ("accent", "#7A1F5C")]).await?;
    let part = accent_part(&html)?;
    assert!(part.contains("Réglages enregistrés.") && part.contains(r##"value="#7a1f5c""##), "{part}");
    assert!(part.contains(r#"name="accent_version" value="1""#), "{part}");
    assert_eq!(html.matches("Réglages enregistrés.").count(), 1);
    assert!(get(&app, "/admin", &admin).await?.2.contains("#7a1f5c"));

    let (status, headers, css) = get(&app, "/static/waqf-couleur-7a1f5c.css", "").await?;
    assert_eq!((status, headers[header::CONTENT_TYPE].to_str()?), (StatusCode::OK, "text/css; charset=utf-8"));
    assert_eq!(headers["access-control-allow-origin"], "*", "l'aperçu du bot est d'une autre origine");
    // Une version suivante peut calculer d'autres teintes sous le même nom.
    assert!(!headers.contains_key(header::CACHE_CONTROL));
    assert!(css.contains("--action: #7a1f5c;") && css.contains("--sur-action: #ffffff;"), "{css}");
    let hash = data_encoding::BASE64.encode(&<sha2::Sha384 as sha2::Digest>::digest(css.as_bytes()));
    let link = format!(r#"href="/static/waqf-couleur-7a1f5c.css" integrity="sha384-{hash}""#);
    for (path, who) in pages {
        let html = get(&app, path, who).await?.2;
        let before = html.split_once(&link).ok_or(format!("{path} : {html}"))?.0;
        assert!(
            before.contains("/static/waqf.css") || before.contains("/static/waqf-aide.css"),
            "après la feuille : {path}"
        );
    }
    let (_, _, coloured) = get(&app, "/w/v1/button.js", "").await?;
    assert_eq!(coloured.matches("#7a1f5c").count(), 3, "{coloured}");
    for old in ["#2743B8", "#1B308C", "#A9B8FF"] {
        assert!(!coloured.contains(old), "{old}");
    }

    for name in ["7A1F5C", "ffff00", "7a1f5", "../../x", "7a1f5c0"] {
        assert_eq!(
            get(&app, &format!("/static/waqf-couleur-{name}.css"), "").await?.0,
            StatusCode::NOT_FOUND,
            "{name}"
        );
    }

    let html = save_accent(&app, &admin, &[("accent_version", "1"), ("accent", "#7a1f5c"), ("original", "1")]).await?;
    assert!(!html.contains("waqf-couleur") && accent_part(&html)?.contains(r##"value="#2743b8""##), "{html}");
    assert_eq!(get(&app, "/w/v1/button.js", "").await?.2, button);
    Ok(())
}

/// AC-ADMIN-3-2 : une couleur trop claire est refusée, et la plus proche qui se lit est proposée. D17 pour écrire ; une page
/// périmée n'écrase rien.
#[tokio::test]
async fn ac_p2_t35_unreadable_accent_refused() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let typed = |version, colour| [("accent_version", version), ("accent", colour)];
    for (seed, role) in [(1, "agent"), (2, "viewer")] {
        let who = account(&pool, role, seed).await?;
        assert_eq!(post_form(&app, ACCENT, &who, &typed("0", "#7a1f5c")).await?.0, StatusCode::NOT_FOUND, "{role}");
    }
    let admin = account(&pool, "admin", 3).await?;
    let (status, html) = post_form(&app, ACCENT, &admin, &typed("0", "#ffd400")).await?;
    let part = accent_part(&html)?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(part.contains("trop claire") && part.contains(r#"aria-invalid="true""#), "{part}");
    assert_eq!(part.matches("reglage-erreur-couleur").count(), 2, "le champ dit son erreur : {part}");
    assert!(part.contains(r#"name="accent_version" value="0""#) && !part.contains("#ffd400"), "{part}");
    // La teinte proposée s'enregistre telle quelle.
    let proposed = part.split_once(r#"name="accent" value=""#).and_then(|(_, rest)| rest.split_once('"'));
    let proposed = proposed.ok_or("teinte proposée")?.0.to_owned();
    assert!(save_accent(&app, &admin, &typed("0", &proposed)).await?.contains(&proposed));

    let (status, html) = post_form(&app, ACCENT, &admin, &typed("1", "bleu")).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let part = accent_part(&html)?;
    assert!(part.contains("Rien n&#39;est enregistré") && !part.contains("bleu") && part.contains(&proposed), "{part}");
    let (status, html) = post_form(&app, ACCENT, &admin, &typed("1", &proposed)).await?;
    assert!(status == StatusCode::OK && accent_part(&html)?.contains("Aucun changement"), "{html}");
    for fields in [typed("0", "#7a1f5c").as_slice(), &[("accent", "#7a1f5c")]] {
        let (status, html) = post_form(&app, ACCENT, &admin, fields).await?;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(accent_part(&html)?.contains(&proposed), "{html}");
    }
    for language in ["en", "ar"] {
        let html = get(&app, PAGE, &format!("{admin}; __Host-waqf-lang={language}")).await?.2;
        assert!(!html.contains("org-accent"), "{language}");
    }
    Ok(())
}

/// Chaque page qui charge une feuille de l'outil charge aussi la couleur, après elle.
#[test]
fn ac_p2_t35_every_page_asks_for_the_accent() -> R {
    let mut seen = 0;
    for file in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/templates"))? {
        let path = file?.path();
        let text = std::fs::read_to_string(&path)?;
        let sheet = ["assets::STYLESHEET", "assets::HELP_STYLESHEET"].iter().filter_map(|name| text.rfind(name)).max();
        // Le site inventé de la démonstration a son propre habillage.
        let Some(sheet) = sheet.filter(|_| !path.ends_with("bot_site.html")) else { continue };
        seen += 1;
        assert!(text.rfind("tr.accent()").is_some_and(|accent| accent > sheet), "{}", path.display());
    }
    assert!(seen > 8, "{seen}");
    Ok(())
}

/// Les fonds et les encres dont `domain::accent` se sert sont ceux du design : les changer oblige à revoir la règle.
#[test]
fn ac_p2_t35_accent_uses_the_design_papers() -> R {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/design/jetons.json");
    let tokens: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    for (theme, expected) in [
        ("clair", ["#FFFFFF", "#F5F2EA", "#FAF8F3", "#FBE3DE", "#E0F0E1", "#1A1D27", "#4C5160", "#FFFFFF", "#2743B8"]),
        ("sombre", ["#1C2130", "#161A27", "#191E2B", "#4A2523", "#213A28", "#ECEAE3", "#C0C4D0", "#141B34", "#A9B8FF"]),
    ] {
        for (name, value) in
            ["papier", "lettre", "cote", "alerte-fond", "fait-fond", "encre", "encre-2", "sur-action", "action"]
                .into_iter()
                .zip(expected)
        {
            assert_eq!(tokens[theme][name], value, "{theme} : {name}");
        }
    }
    // Le fond du survol est calculé par la feuille : la règle en a recopié le résultat.
    let sheet = include_str!("../static/waqf.css");
    assert!(sheet.contains("--surface: color-mix(in srgb, var(--encre) 5%, var(--lettre));"));
    Ok(())
}

const LOGO: &str = "/admin/organisation/logo";
/// Le plus petit en-tête que `FileKind` tient pour un PNG.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR-invente";

fn logo_part(html: &str) -> R<String> {
    let part = html.split_once(r#"<section id="logo""#).and_then(|(_, rest)| rest.split_once("</section>"));
    Ok(part.ok_or("partie")?.0.to_owned())
}

/// Comme `get`, pour une réponse qui n'est pas du texte.
async fn bytes(app: &Router, request: axum::http::request::Builder) -> R<(StatusCode, HeaderMap, Vec<u8>)> {
    let request = request.header("x-waqf-client-ip", "192.0.2.7").body(Body::empty())?;
    let (parts, body) = app.clone().oneshot(request).await?.into_parts();
    // Chaque morceau est rendu avant de lire la suite, comme le fait un serveur : l'envoi d'une image compte ses morceaux.
    let (mut stream, mut all) = (body.into_data_stream(), Vec::new());
    while let Some(part) = futures_util::StreamExt::next(&mut stream).await {
        all.extend_from_slice(&part?);
    }
    Ok((parts.status, parts.headers, all))
}

/// Le fichier envoyé, puis la copie que le service `render` en aurait faite.
async fn sent_logo(app: &Router, pool: &PgPool, who: &str) -> R<String> {
    let (status, _, id) = upload_logo(app, who, "GIF89a".to_owned()).await?;
    assert_eq!(status, StatusCode::CREATED, "{id}");
    assert_eq!(get(app, &format!("{LOGO}/{id}"), who).await?.0, StatusCode::ACCEPTED);
    let waiting = get(app, &format!("{PAGE}?logo={id}"), who).await?.2;
    assert!(!logo_part(&waiting)?.contains("Utiliser ce logo"), "copie pas prête");
    sqlx::query("UPDATE article_images SET state = 'ready', source = NULL, png = $2, width = 3, height = 2, settled_at = now() WHERE id = $1::uuid")
        .bind(&id)
        .bind(PNG)
        .execute(pool)
        .await?;
    Ok(id)
}

async fn upload_logo(app: &Router, who: &str, content: String) -> R<(StatusCode, HeaderMap, String)> {
    post_to(app, &format!("{LOGO}/new"), "/login", who, "application/octet-stream", content).await
}

/// AC-ADMIN-3-3 : envoyé, le logo n'est montré qu'à qui l'a envoyé ; choisi, il est sur les pages publiques et à la connexion, à une
/// adresse qui meurt avec lui ; retiré, tout redevient comme avant.
#[tokio::test]
async fn ac_p2_t35_logo_chosen_then_on_public_pages() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_with_form(&pool, None)?;
    let admin = account(&pool, "admin", 1).await?;
    let pages = ["/login", "/w/v1/home?lang=ar", "/w/v1/form?lang=fr", "/nulle-part"];
    let rule = |headers: &HeaderMap| -> R<String> {
        let policy = headers[header::CONTENT_SECURITY_POLICY].to_str()?;
        Ok(policy.split("; ").find(|rule| rule.starts_with("img-src")).ok_or("img-src")?.to_owned())
    };
    for page in pages {
        assert!(!get(&app, page, "").await?.2.contains("/logo/"), "{page}");
    }
    assert_eq!(rule(&get(&app, "/w/v1/form", "").await?.1)?, "img-src data:", "rien de plus sans logo");
    assert!(get(&app, "/admin", &admin).await?.2.contains("Aucun logo"));

    let id = sent_logo(&app, &pool, &admin).await?;
    let own = format!("{LOGO}/{id}");
    let (status, headers, png) = bytes(&app, Request::get(&own).header(header::COOKIE, &admin)).await?;
    assert_eq!((status, headers[header::CONTENT_TYPE].to_str()?, png.as_slice()), (StatusCode::OK, "image/png", PNG));
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    let html = get(&app, &format!("{PAGE}?logo={id}"), &admin).await?.2;
    let part = logo_part(&html)?;
    assert_eq!(part.matches(&format!(r#"src="{own}""#)).count(), 2, "clair et sombre : {part}");
    assert!(part.contains("Utiliser ce logo") && !part.contains("Retirer le logo"), "{part}");
    assert!(!get(&app, "/login", "").await?.2.contains("/logo/"), "montré, pas choisi");
    assert_eq!(get(&app, "/logo/0", "").await?.0, StatusCode::NOT_FOUND);

    let (status, html) = post_form(&app, LOGO, &admin, &[("logo_version", "0"), ("logo", &id)]).await?;
    let part = logo_part(&html)?;
    assert_eq!(status, StatusCode::OK);
    assert!(part.contains("Réglages enregistrés.") && part.contains(r#"src="/logo/1""#), "{part}");
    assert!(part.contains("Retirer le logo") && !part.contains("Utiliser ce logo"), "{part}");
    assert!(get(&app, "/admin", &admin).await?.2.contains("Logo en place"));
    for page in pages {
        let (_, headers, html) = get(&app, page, "").await?;
        assert_eq!(html.matches(r#"<img class="logo" src="/logo/1" alt="">"#).count(), 1, "{page} : {html}");
        assert!(rule(&headers)?.starts_with("img-src 'self' data:"), "{page}");
    }
    let (status, headers, png) = bytes(&app, Request::get("/logo/1")).await?;
    assert_eq!((status, png.as_slice()), (StatusCode::OK, PNG));
    for (name, value) in [
        ("content-type", "image/png"),
        ("cache-control", "public, max-age=300"),
        ("etag", "\"logo-1\""),
        ("x-robots-tag", "noindex, nofollow"),
        ("x-content-type-options", "nosniff"),
    ] {
        assert_eq!(headers[name], value, "{name}");
    }
    assert!(headers[header::CONTENT_SECURITY_POLICY].to_str()?.contains("default-src 'none'"));
    let again = bytes(&app, Request::get("/logo/1").header(header::IF_NONE_MATCH, "\"logo-1\"")).await?;
    assert_eq!((again.0, again.2.len()), (StatusCode::NOT_MODIFIED, 0));
    for other in ["0", "2", "01", "+1", "-1", "x", "1.png"] {
        assert_eq!(get(&app, &format!("/logo/{other}"), "").await?.0, StatusCode::NOT_FOUND, "{other}");
    }

    // Une seule adresse IP n'en demande pas sans fin.
    let asks = |ip: &'static str| Request::get("/logo/1").header("x-waqf-client-ip", ip).body(Body::empty());
    for _ in 0..limits::HELP_IMAGES_MAX_PER_IP {
        assert_eq!(app.clone().oneshot(asks("198.51.100.9")?).await?.status(), StatusCode::OK);
    }
    let refused = app.clone().oneshot(asks("198.51.100.9")?).await?;
    assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(refused.headers().contains_key(header::RETRY_AFTER));

    let (status, html) = post_form(&app, LOGO, &admin, &[("logo_version", "1"), ("remove", "1")]).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(!logo_part(&html)?.contains("<img"), "{html}");
    assert!(!get(&app, "/login", "").await?.2.contains("/logo/"));
    assert_eq!(get(&app, "/logo/1", "").await?.0, StatusCode::NOT_FOUND);
    Ok(())
}

/// D17 pour envoyer, voir et choisir ; le fichier est jugé par son contenu et son poids ; une page périmée n'écrase rien.
#[tokio::test]
async fn ac_p2_t35_logo_refused_without_right_or_image() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = account(&pool, "admin", 1).await?;
    let id = sent_logo(&app, &pool, &admin).await?;
    let own = format!("{LOGO}/{id}");
    let choice = [("logo_version", "0"), ("logo", id.as_str())];
    for (seed, role) in [(2, "agent"), (3, "viewer")] {
        let who = account(&pool, role, seed).await?;
        assert_eq!(upload_logo(&app, &who, "GIF89a".to_owned()).await?.0, StatusCode::NOT_FOUND, "{role}");
        assert_eq!(get(&app, &own, &who).await?.0, StatusCode::NOT_FOUND, "{role}");
        assert_eq!(post_form(&app, LOGO, &who, &choice).await?.0, StatusCode::NOT_FOUND, "{role}");
    }
    // Une autre personne qui a le droit : l'envoi reste à son auteur.
    let owner = account(&pool, "owner", 4).await?;
    assert_eq!(get(&app, &own, &owner).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(post_form(&app, LOGO, &owner, &choice).await?.0, StatusCode::CONFLICT);
    assert_ne!(get(&app, &own, "").await?.0, StatusCode::OK, "sans session");

    for (content, expected) in [
        ("<svg/>".to_owned(), StatusCode::UNSUPPORTED_MEDIA_TYPE),
        (String::new(), StatusCode::UNSUPPORTED_MEDIA_TYPE),
        ("GIF89a".to_owned() + &"x".repeat(limits::LOGO_FILE_MAX_BYTES), StatusCode::PAYLOAD_TOO_LARGE),
    ] {
        assert_eq!(upload_logo(&app, &admin, content).await?.0, expected);
    }
    let largest = "GIF89a".to_owned() + &"x".repeat(limits::LOGO_FILE_MAX_BYTES - 6);
    let (status, _, heavy) = upload_logo(&app, &admin, largest).await?;
    assert_eq!(status, StatusCode::CREATED);
    sqlx::query("UPDATE article_images SET state = 'refused', source = NULL, refusal = 'too_heavy', settled_at = now() WHERE id = $1::uuid")
        .bind(&heavy)
        .execute(&pool)
        .await?;
    let (status, _, why) = get(&app, &format!("{LOGO}/{heavy}"), &admin).await?;
    assert_eq!((status, why.as_str()), (StatusCode::UNPROCESSABLE_ENTITY, "too_heavy"));

    for bad in ["", "x", "../x"] {
        let sent = post_form(&app, LOGO, &admin, &[("logo_version", "0"), ("logo", bad)]).await?;
        assert_eq!(sent.0, StatusCode::BAD_REQUEST, "{bad:?}");
    }
    assert_eq!(get(&app, &format!("{LOGO}/x"), &admin).await?.0, StatusCode::NOT_FOUND);
    // Périmée, ou sans version.
    for form in [vec![("logo_version", "1"), choice[1]], vec![choice[1]]] {
        let (status, html) = post_form(&app, LOGO, &admin, &form).await?;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(logo_part(&html)?.contains(r#"role="alert""#), "{html}");
    }
    assert_eq!(post_form(&app, LOGO, &admin, &choice).await?.0, StatusCode::OK);
    assert_eq!(
        post_form(&app, LOGO, &admin, &[choice[1]]).await?.0,
        StatusCode::CONFLICT,
        "sans version, à la version 1"
    );
    Ok(())
}

/// Chaque page publique qui nomme l'outil montre son logo devant, sauf l'aperçu du bot, enfermé, et le site inventé de la démonstration.
#[test]
fn ac_p2_t35_every_named_page_has_the_logo() -> R {
    let mut seen = 0;
    for file in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/templates"))? {
        let path = file?.path();
        let text = std::fs::read_to_string(&path)?;
        let named = text.lines().filter(|line| line.contains(r#"<p class="marque""#) && line.contains("tr.app_name()"));
        for line in named.filter(|_| !path.ends_with("demo.html")) {
            seen += 1;
            assert!(line.contains(r#"<img class="logo" src="{{ logo }}" alt="">"#), "{}", path.display());
            assert_eq!(line.contains("preview.is_none()"), path.ends_with("parcours.html"), "{}", path.display());
        }
    }
    assert_eq!(seen, 6);
    Ok(())
}

/// Serveur plein : l'envoi est refusé, rien n'est gardé.
#[tokio::test]
async fn ac_p2_t35_logo_upload_refused_when_full() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = account(&pool, "admin", 1).await?;
    sqlx::query(
        "INSERT INTO article_images (state, refusal, author_id, created_at, settled_at)
         SELECT 'refused', 'unreadable', (SELECT id FROM agents), now(), now() FROM generate_series(1, $1)",
    )
    .bind(i32::try_from(limits::ARTICLE_IMAGES_STORED_USUAL)?)
    .execute(&pool)
    .await?;
    let full = upload_logo(&app, &admin, "GIF89a".to_owned()).await?;
    assert_eq!((full.0, full.2), (StatusCode::CONFLICT, String::new()));
    // P2-T58 : de la place en tout, mais plus pour cette personne.
    sqlx::query("UPDATE service_settings SET library_images = 3000").execute(&pool).await?;
    let own = upload_logo(&app, &admin, "GIF89a".to_owned()).await?;
    assert_eq!((own.0, own.2), (StatusCode::CONFLICT, "person".to_owned()));
    Ok(())
}

/// Le formulaire des horaires : les jours cochés et leurs heures.
fn week(version: &'static str, open: &[(usize, &str, &str)]) -> Vec<(String, String)> {
    let mut form = vec![("hours_version".to_owned(), version.to_owned())];
    for rank in 0..7 {
        let day = open.iter().find(|(day, ..)| *day == rank);
        if day.is_some() {
            form.push(("day".to_owned(), rank.to_string()));
        }
        let (from, until) = day.map_or(("", "illisible"), |(_, from, until)| (from, until));
        form.push((format!("from_{rank}"), from.to_owned()));
        form.push((format!("until_{rank}"), until.to_owned()));
    }
    form
}

/// AC-ADMIN-1-14 : rien au départ ; un jour coché se dit au public (formulaire, suivi) ; décocher tout le retire. Refusé, le jour
/// est nommé et la saisie reste.
#[tokio::test]
async fn ac_p2_t32_hours_saved_shown_or_explained() -> R {
    const HOURS: &str = "/admin/organisation/team-hours";
    const FORM: &str = "/w/v1/form?lang=fr";
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_with_form(&pool, PrivacyUrls::parse("https://www.example.org/vie-privee", None, None).ok())?;
    let send = async |who: &str, form: Vec<(String, String)>| {
        let form: Vec<_> = form.iter().map(|(name, value)| (name.as_str(), value.as_str())).collect();
        post_form(&app, HOURS, who, &form).await
    };
    let part = |html: &str| -> R<String> {
        let part = html.split_once(r#"<section id="horaires""#).and_then(|(_, rest)| rest.split_once("</section>"));
        Ok(part.ok_or("partie")?.0.to_owned())
    };
    let agent = account(&pool, "agent", 1).await?;
    assert_eq!(send(&agent, week("0", &[])).await?.0, StatusCode::NOT_FOUND);
    let admin = account(&pool, "admin", 2).await?;
    let first = part(&get(&app, PAGE, &admin).await?.2)?;
    assert!(!first.contains(" checked") && first.contains("Rien n&#39;est affiché au public"), "{first}");
    assert_eq!(first.matches(r#"value="09:00""#).count(), 7, "cocher suffit : {first}");
    assert!(get(&app, "/admin", &admin).await?.2.contains("Non affichés"));
    assert!(!get(&app, FORM, "").await?.2.contains("Notre équipe répond"));

    // Le dernier jour compte aussi : aucun champ du bout n'est perdu.
    let all: Vec<_> = (0..7).map(|rank| (rank, "08:30", "17:00")).collect();
    let (status, html) = send(&admin, week("0", &all)).await?;
    let (saved, said) = (part(&html)?, "Notre équipe répond tous les jours, de 08:30 à 17:00 (fuseau horaire : UTC).");
    assert_eq!(status, StatusCode::OK);
    assert!(saved.contains("Réglages enregistrés.") && saved.contains(said), "{saved}");
    assert_eq!((saved.matches(" checked").count(), saved.matches(r#"value="17:00""#).count()), (7, 7));
    assert!(saved.contains(r#"name="hours_version" value="1""#), "{saved}");
    let form = get(&app, FORM, "").await?.2;
    assert_eq!(form.matches(said).count(), 2, "avant l'envoi et après : {form}");
    assert!(get(&app, "/admin", &admin).await?.2.contains("tous les jours, de 08:30 à 17:00"));
    assert!(part(&send(&admin, week("1", &all)).await?.1)?.contains("Aucun changement"));

    for (from, until) in [("18:00", "09:00"), ("09:00", "09:00"), ("", "09:00"), ("09:00", "soir")] {
        let (status, html) = send(&admin, week("1", &[(0, "09:00", "12:00"), (4, from, until)])).await?;
        let refused = part(&html)?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{from} {until}");
        assert!(refused.contains("Pour vendredi, donnez un début et une fin"), "{refused}");
        assert_eq!(refused.matches(r#"aria-invalid="true""#).count(), 2, "les deux heures de ce jour : {refused}");
        assert!(refused.contains(&format!(r#"name="until_4" value="{until}" aria-invalid"#)), "{refused}");
        assert_eq!(refused.matches(" checked").count(), 2, "la saisie reste : {refused}");
        assert!(refused.contains(said), "ce que lit le public n'a pas changé : {refused}");
    }
    // Périmée, ou sans version lisible.
    for version in ["0", "2", "illisible", ""] {
        assert_eq!(send(&admin, week(version, &[])).await?.0, StatusCode::CONFLICT, "{version}");
    }
    let (status, html) = send(&admin, week("1", &[])).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(part(&html)?.contains("Rien n&#39;est affiché au public"), "{html}");
    assert!(!get(&app, FORM, "").await?.2.contains("Notre équipe répond"));
    assert_eq!(send(&admin, week("illisible", &all)).await?.0, StatusCode::CONFLICT);
    for language in ["en", "ar"] {
        let html = get(&app, PAGE, &format!("{admin}; __Host-waqf-lang={language}")).await?.2;
        assert!(!html.contains("org-hours"), "{language}");
    }
    Ok(())
}

/// Un envoi sans version n'enregistre rien, même sur des réglages jamais touchés ou touchés une fois.
#[tokio::test]
async fn ac_p2_t32_hours_without_version_are_stale() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = account(&pool, "admin", 2).await?;
    let form = [("day", "0"), ("from_0", "09:00"), ("until_0", "10:00")];
    for version in [0, 1] {
        sqlx::query("UPDATE service_settings SET hours_version = $1").bind(version).execute(&pool).await?;
        let (status, _) = post_form(&app, "/admin/organisation/team-hours", &admin, &form).await?;
        assert_eq!(status, StatusCode::CONFLICT, "{version}");
    }
    Ok(())
}
