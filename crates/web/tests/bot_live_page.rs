//! P5-T4b : version en marche du bot à l'adresse publique (AC-BOT-6, AC-BOT-17, BOT §9), sur une vraie base. Tout ce qui
//! n'est pas une version en marche, saine et comparée au journal d'audit mène au formulaire.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::authz::can_edit_bot;
use domain::bot::graph::{BlockId, BlockKind, Button, GraphDraft, GraphOp};
use domain::contact_form::DisposableDomains;
use domain::proof_of_work::Difficulty;
use domain::response::AllowedLinks;
use domain::{AgentId, BotOpId, EmailAddress, Locale, Role, Timestamp, limits};
use sqlx::PgPool;
use store::{bot, bot_review};
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{BotSource, ContactForm, CsrfKey, IpHashKey, PrivacyUrls, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const BOT: &str = "/w/v1/bot";
const KB: &str = "0190a8f0-0000-7000-8000-00000000000a";
const NOW: i64 = 1_796_205_600_000_000;

fn app(pool: &PgPool, reports: Option<PgPool>) -> R<Router> {
    let origin = PublicOrigin::parse("https://support.example.org")?;
    let settings = Settings {
        client_ip: ClientIpSource::parse("proxy", &origin)?,
        public_origin: origin,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: AllowedLinks::default(),
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    };
    let desk = ContactForm::new(
        ContactForm::origins(&[])?,
        DisposableDomains::default(),
        Difficulty::default(),
        EmailAddress::parse("aide@example.org")?,
        Some(PrivacyUrls::parse("https://www.example.org/vie-privee", None, None)?),
    );
    let source = (BotSource::Live, reports);
    Ok(web::router_with_bot(settings, pool.clone(), Arc::new(web::SystemClock), Some(desk), source)?)
}

/// L'application telle qu'en service : `app_rw`, et `app_ro` pour le journal d'audit.
async fn in_service(pool: &PgPool) -> R<Router> {
    let as_role = async |role: &'static str| {
        let options = pool.connect_options().as_ref().clone().options([("role", role)]);
        sqlx::postgres::PgPoolOptions::new().max_connections(2).connect_with(options).await
    };
    app(&as_role("app_rw").await?, Some(as_role("app_ro").await?))
}

async fn get(app: &Router, uri: &str) -> R<(StatusCode, String)> {
    let req = Request::get(uri).header(header::ACCEPT_LANGUAGE, "fr").header("x-waqf-client-ip", "192.0.2.7");
    let (parts, body) = app.clone().oneshot(req.body(Body::empty())?).await?.into_parts();
    let text = String::from_utf8(to_bytes(body, 1 << 20).await?.to_vec())?;
    let to = parts.headers.get(header::LOCATION).map(|to| to.to_str().map(str::to_owned)).transpose()?;
    Ok((parts.status, to.unwrap_or(text)))
}

async fn assert_form(app: &Router, why: &str) -> R {
    assert_eq!(get(app, BOT).await?, (StatusCode::SEE_OTHER, "/w/v1/form?lang=fr".to_owned()), "{why}");
    Ok(())
}

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

fn plan() -> R<GraphDraft> {
    let fr = [Locale::parse("fr")?];
    let to = |n| BlockId::new(n).map(Some);
    let tap = |text, next| R::Ok(Button { label: testkit::bot::label(&fr, text)?, next });
    let buttons = vec![tap("Connexion", to(3)?)?, tap("Autre", to(3)?)?];
    testkit::bot::single_flow(vec![
        BlockKind::Start { next: to(2)? },
        BlockKind::Buttons { text: testkit::bot::message(&fr, "Quel souci ?")?, buttons },
        BlockKind::Team,
    ])
}

/// Une base dont la première version, en français, est en marche.
async fn running() -> R<(PgPool, testkit::db::TestDb)> {
    let (pool, db) = testkit::db::fresh().await?;
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'kb@example.org', 'A', 'agent')")
        .bind(KB)
        .execute(&pool)
        .await?;
    let mut conn = pool.acquire().await?;
    let editor = can_edit_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::KbEditor)?)?;
    bot::start(&mut conn, &editor, op(1)?, &plan()?, now()?).await?;
    let (fr, links) = ([Locale::parse("fr")?], AllowedLinks::default());
    let seen = bot_review::review(&mut conn, &fr, &links).await?.digest.ok_or("pas prêt")?;
    bot_review::first_version(&mut conn, &fr, &seen, &links, now()?).await?;
    drop(conn);
    state(&pool, "running").await?;
    Ok((pool, db))
}

fn op(n: u32) -> R<BotOpId> {
    Ok(BotOpId::parse(&format!("0193b5f0-0000-7000-8000-{n:012}"))?)
}

async fn state(pool: &PgPool, state: &str) -> R {
    sqlx::query("UPDATE bot_live SET state = $1, changed_at = clock_timestamp()").bind(state).execute(pool).await?;
    Ok(())
}

/// AC-BOT-6 : le public lit la version en marche, jamais les changements en attente ; aucun paramètre ne choisit la version.
#[tokio::test]
async fn ac_p5_t4_public_never_serves_pending() -> R {
    let (pool, _db) = running().await?;
    let app = in_service(&pool).await?;
    let (status, before) = get(&app, BOT).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(before.contains("Quel souci ?") && before.contains("Connexion"), "{before}");
    let editor = can_edit_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::KbEditor)?)?;
    let change: GraphOp = testkit::bot::relabel(&plan()?, 2, 0, "Pas encore relu")?;
    bot::apply(&mut *pool.acquire().await?, &editor, op(2)?, 1, change, now()?).await?;
    for app in [&app, &in_service(&pool).await?] {
        for asked in ["", "?version=2", "?lang=fr&draft=1&preview=1"] {
            let (status, page) = get(app, &format!("{BOT}{asked}")).await?;
            assert_eq!(status, StatusCode::OK, "{asked}");
            assert!(page == before && !page.contains("Pas encore relu"), "{asked}");
        }
    }
    Ok(())
}

/// Un arrêt se voit à la visite suivante, malgré la version gardée en mémoire ; une relance aussi.
#[tokio::test]
async fn ac_p5_t4_stopped_bot_leads_to_the_form() -> R {
    let (pool, _db) = running().await?;
    let app = in_service(&pool).await?;
    assert_eq!(get(&app, BOT).await?.0, StatusCode::OK);
    state(&pool, "stopped").await?;
    assert_form(&app, "arrêté").await?;
    state(&pool, "running").await?;
    assert_eq!(get(&app, BOT).await?.0, StatusCode::OK);
    Ok(())
}

/// Une version réécrite en base ne s'affiche pas : le bot s'arrête, avec son motif. Déjà en mémoire, elle est recontrôlée dès
/// que le pointeur change.
#[tokio::test]
async fn ac_p5_t4_tampered_version_never_shown() -> R {
    let (pool, _db) = running().await?;
    let app = in_service(&pool).await?;
    assert_eq!(get(&app, BOT).await?.0, StatusCode::OK);
    sqlx::query("UPDATE bot_versions SET texts = replace(texts, 'Quel souci', 'Quel piège')").execute(&pool).await?;
    let (_, kept) = get(&app, BOT).await?;
    assert!(kept.contains("Quel souci ?"), "la mémoire garde le texte contrôlé");
    state(&pool, "running").await?;
    assert_form(&app, "réécrite").await?;
    let now: (String, Option<String>) =
        sqlx::query_as("SELECT state, stop_reason FROM bot_live").fetch_one(&pool).await?;
    assert_eq!(now, ("stopped".to_owned(), Some("broken".to_owned())));
    Ok(())
}

/// Sans journal d'audit, base muette, pointeur illisible ou trop de visites : le formulaire, sans rien arrêter.
#[tokio::test]
async fn ac_p5_t4_live_fails_closed_to_form() -> R {
    let (pool, _db) = running().await?;
    assert_form(&app(&pool, None)?, "sans journal d'audit").await?;
    let nowhere = sqlx::postgres::PgPoolOptions::new().acquire_timeout(std::time::Duration::from_millis(50));
    let nowhere = nowhere.connect_lazy("postgres://inutilisee@127.0.0.1:1/aucune")?;
    assert_form(&app(&pool, Some(nowhere.clone()))?, "journal muet").await?;
    assert_form(&app(&nowhere, Some(pool.clone()))?, "base muette").await?;
    let limited = in_service(&pool).await?;
    for visit in 0..limits::HELP_PAGES_MAX_PER_IP {
        assert_eq!(get(&limited, BOT).await?.0, StatusCode::OK, "{visit}");
    }
    assert_form(&limited, "trop de visites").await?;
    let running: String = sqlx::query_scalar("SELECT state FROM bot_live").fetch_one(&pool).await?;
    assert_eq!(running, "running");
    Ok(())
}

/// Langue non servie : la personne choisit parmi les langues servies, ou écrit à l'équipe ; le menu ne montre qu'elles.
#[tokio::test]
async fn ac_p5_t4_language_not_served_offers_the_others() -> R {
    let (pool, _db) = running().await?;
    let app = in_service(&pool).await?;
    let (status, page) = get(&app, &format!("{BOT}?lang=ar&page=/aide")).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains(r#"<html lang="ar" dir="rtl">"#));
    assert!(
        page.contains(r#"<a href="?lang=fr&#38;page=%2Faide" lang="fr" hreflang="fr" dir="ltr">Français</a>"#),
        "{page}"
    );
    assert!(page.contains(r#"href="/w/v1/form?lang=ar""#));
    assert!(!page.contains("English") && !page.contains("Quel souci") && !page.contains("<section"), "{page}");
    Ok(())
}
