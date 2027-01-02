//! P5-T4b : version en marche du bot à l'adresse publique (AC-BOT-6, AC-BOT-17, BOT §9), sur une vraie base. Tout ce qui
//! n'est pas une version en marche, saine et comparée au journal d'audit mène au formulaire.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use domain::authz::can_edit_bot;
use domain::bot::graph::Filing;
use domain::bot::graph::{
    AnswerKind, AnswerName, Block, BlockId, BlockKind, Button, Channel, Flow, FlowId, FlowKind, Graph, GraphDraft,
    GraphOp, Skip, Trigger,
};
use domain::contact_form::DisposableDomains;
use domain::ports::Clock;
use domain::proof_of_work::Difficulty;
use domain::response::AllowedLinks;
use domain::{AgentId, ArticleId, BotOpId, EmailAddress, Locale, Role, Timestamp, limits};
use sqlx::PgPool;
use store::{bot, bot_live, bot_review};
use testkit::FakeClock;
use testkit::articles::{Page, publish};
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{BotSource, ContactForm, CsrfKey, HelpCenter, IpHashKey, PrivacyUrls, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const BOT: &str = "/w/v1/bot";
const KB: &str = "0190a8f0-0000-7000-8000-00000000000a";
const NOW: i64 = 1_796_205_600_000_000;
const IMAGE: &str = "0193b5f0-0000-7000-8000-0000000000e1";
const ARTICLE: &str = "0193b5f0-0000-7000-8000-0000000000a1";
const ANSWER: &str = "0190a8f0-0000-7000-8000-0000000000c1";
const TAG: &str = "0190a8f0-0000-7000-8000-000000000077";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\ninvente";

fn app(pool: &PgPool, reports: Option<PgPool>) -> R<Router> {
    app_at(pool, reports, Arc::new(web::SystemClock))
}

fn app_at(pool: &PgPool, reports: Option<PgPool>, clock: Arc<dyn Clock + Send + Sync>) -> R<Router> {
    app_with(pool, clock, true, (BotSource::Live, reports))
}

/// `form` : le formulaire de contact est réglé.
fn app_with(
    pool: &PgPool,
    clock: Arc<dyn Clock + Send + Sync>,
    form: bool,
    (bot, reports): (BotSource, Option<PgPool>),
) -> R<Router> {
    app_serving(pool, clock, form, web::Options { bot: Some(bot), reports, ..web::Options::default() })
}

/// La page du bot n'interroge pas les tâches de fond.
struct Healthy;

impl domain::ports::TaskHealth for Healthy {
    fn stalled(&self, _: Timestamp) -> Vec<&'static str> {
        Vec::new()
    }
}

fn app_serving(pool: &PgPool, clock: Arc<dyn Clock + Send + Sync>, form: bool, options: web::Options) -> R<Router> {
    app_linked(pool, clock, form, (options, AllowedLinks::default()))
}

fn app_linked(
    pool: &PgPool,
    clock: Arc<dyn Clock + Send + Sync>,
    form: bool,
    how: (web::Options, AllowedLinks),
) -> R<Router> {
    app_sharing(pool, clock, form, how, web::Shared::default())
}

fn app_sharing(
    pool: &PgPool,
    clock: Arc<dyn Clock + Send + Sync>,
    form: bool,
    (options, allowed_links): (web::Options, AllowedLinks),
    shared: web::Shared,
) -> R<Router> {
    let origin = PublicOrigin::parse("https://support.example.org")?;
    let settings = Settings {
        client_ip: ClientIpSource::parse("proxy", &origin)?,
        public_origin: origin,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links,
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
    let options = web::Options { contact_form: form.then_some(desk), ..options };
    let tasks = Arc::new(Healthy);
    Ok(web::router_with_tasks(settings, pool.clone(), clock, tasks, shared, options)?)
}

/// L'application telle qu'en service : `app_rw`, et `app_ro` pour le journal d'audit.
async fn in_service(pool: &PgPool) -> R<Router> {
    in_service_with(pool, web::Shared::default()).await
}

async fn in_service_with(pool: &PgPool, shared: web::Shared) -> R<Router> {
    let as_role = async |role: &'static str| {
        let options = pool.connect_options().as_ref().clone().options([("role", role)]);
        sqlx::postgres::PgPoolOptions::new().max_connections(2).connect_with(options).await
    };
    let options =
        web::Options { bot: Some(BotSource::Live), reports: Some(as_role("app_ro").await?), ..web::Options::default() };
    let how = (options, AllowedLinks::default());
    app_sharing(&as_role("app_rw").await?, Arc::new(web::SystemClock), true, how, shared)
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
    running_with(&plan()?).await
}

/// La même, avec ce plan ; l'image `IMAGE` est prête, l'article `ARTICLE` est en ligne.
async fn running_with(plan: &GraphDraft) -> R<(PgPool, testkit::db::TestDb)> {
    running_in(plan, &[Locale::parse("fr")?], &AllowedLinks::default()).await
}

async fn running_in(plan: &GraphDraft, served: &[Locale], links: &AllowedLinks) -> R<(PgPool, testkit::db::TestDb)> {
    let (pool, db) = testkit::db::fresh().await?;
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'kb@example.org', 'A', 'agent')")
        .bind(KB)
        .execute(&pool)
        .await?;
    testkit::bot::stored_image(&pool, IMAGE, KB, PNG, NOW).await?;
    sqlx::query("INSERT INTO bot_lists (id, name, created_at) VALUES ($1::uuid, 'Idées', to_timestamp(0))")
        .bind(testkit::bot::LIST)
        .execute(&pool)
        .await?;
    sqlx::query(
        "WITH r AS (INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at)
                    VALUES ($1::uuid, 'Accès', 'public', $2::uuid, now(), now()) RETURNING id, owner_id)
         INSERT INTO response_revisions (response_id, lang, revision, body, body_links, author_id, created_at)
         SELECT id, 'fr', 1, 'Réponse du jour.', '[]', owner_id, now() FROM r",
    )
    .bind(ANSWER)
    .bind(KB)
    .execute(&pool)
    .await?;
    sqlx::query("INSERT INTO tags (id, slug, label, color) VALUES ($1::uuid, 'recu', '{\"fr\":\"R\",\"ar\":\"ر\",\"en\":\"R\"}', '#336699')")
        .bind(TAG)
        .execute(&pool)
        .await?;
    let body = "## Réglage\n\nPremière <phrase>.";
    publish(&pool, KB, Page { id: ARTICLE, original: ARTICLE, lang: "fr", slug: "veille", title: "L'écran", body })
        .await?;
    let mut conn = pool.acquire().await?;
    let editor = can_edit_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::KbEditor)?)?;
    bot::start(&mut conn, &editor, op(1)?, plan, now()?).await?;
    let seen = bot_review::review(&mut conn, served, links).await?.digest.ok_or("pas prêt")?;
    bot_review::first_version(&mut conn, served, &seen, links, now()?).await?;
    bot_live::check_instance(&mut conn, now()?).await?;
    drop(conn);
    state(&pool, "running").await?;
    Ok((pool, db))
}

/// Le cookie d'une session de `KB`.
async fn signed_in(pool: &PgPool) -> R<String> {
    let (token, hash) = web::session::new_session_token()?;
    let mut tx = pool.begin().await?;
    let at = Timestamp::from_unix_micros(i64::try_from(std::time::UNIX_EPOCH.elapsed()?.as_micros())?)?;
    store::sessions::create(&mut tx, &hash, AgentId::parse(KB)?, at).await?;
    tx.commit().await?;
    Ok(format!("__Host-sid={}", token.as_str()))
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

/// AC-BOT-22 : une version mise en ligne et les mêmes changements en attente donnent les mêmes écrans, image et article compris.
/// Seuls diffèrent, exprès, l'adresse de l'image (écrite dans l'aperçu) et la marque de version du lien vers le formulaire.
#[tokio::test]
async fn ac_p5_t5_preview_same_as_the_running_version() -> R {
    let fr = [Locale::parse("fr")?];
    let to = |n| BlockId::new(n).map(Some);
    let plan = testkit::bot::single_flow(vec![
        BlockKind::Start { next: to(2)? },
        testkit::bot::image(&fr, IMAGE, "Écran d'accueil", 3)?,
        BlockKind::Article { article: ArticleId::parse(ARTICLE)?, next: to(4)? },
        BlockKind::Buttons {
            text: testkit::bot::message(&fr, "Quel <b>souci</b> ?")?,
            buttons: ["Compte", "Autre"]
                .into_iter()
                .map(|text| R::Ok(Button { label: testkit::bot::label(&fr, text)?, next: to(5)? }))
                .collect::<R<_>>()?,
        },
        BlockKind::Team,
    ])?;
    let (pool, _db) = running_with(&plan).await?;
    let app = in_service(&pool).await?;
    let cookie = signed_in(&pool).await?;
    let flow = plan.graph().flows().first().ok_or("parcours")?.id.get();
    let request = Request::get(format!("/bot/preview?flow={flow}&lang=fr"))
        .header(header::COOKIE, cookie)
        .header("x-waqf-client-ip", "192.0.2.7");
    let preview = app.clone().oneshot(request.body(Body::empty())?).await?;
    assert_eq!(preview.status(), StatusCode::OK);
    let preview = String::from_utf8(to_bytes(preview.into_body(), 1 << 20).await?.to_vec())?;
    let (_, public) = get(&app, BOT).await?;
    let without = |html: &str, attribute: &str| -> String {
        let mut parts = html.split(attribute);
        let first = parts.next().unwrap_or_default().to_owned();
        parts.fold(first, |kept, part| kept + part.split_once('"').map_or("", |(_, rest)| rest))
    };
    let screens = |html: &str| -> Vec<String> {
        let screens =
            html.split(r#"<section class="ecran" id=""#).skip(1).filter(|screen| !screen.starts_with("ecrire"));
        let screens = screens.map(|screen| screen.split("</section>").next().unwrap_or_default());
        screens
            .map(|screen| without(&without(&without(screen, r#"<img src=""#), r#" data-from=""#), r#" data-blocs=""#))
            .collect()
    };
    assert!(public.contains(" data-from=") && !preview.contains(" data-from="));
    // Les blocs de chaque écran sont pour l'équipe seule.
    assert!(preview.contains(r#"id="e0" data-blocs="2 3 4 ""#) && !public.contains("data-blocs"), "{preview}");
    assert!(screens(&preview).iter().any(|screen| screen.contains("Quel &#60;b&#62;souci")), "{preview}");
    assert_eq!(screens(&public), screens(&preview));
    Ok(())
}

/// F-BOT-4 : chaque lien vers le formulaire dit la version suivie, par une empreinte, et le dernier bloc ; jamais le numéro.
#[tokio::test]
async fn ac_p5_t4_form_link_carries_the_trail() -> R {
    let (pool, _db) = running().await?;
    let mark: String =
        sqlx::query_scalar("SELECT left(encode(record_digest, 'hex'), 16) FROM bot_versions").fetch_one(&pool).await?;
    let (_, page) = get(&in_service(&pool).await?, BOT).await?;
    for from in ["1.3.0.b", "1.2.0.d", "1.2.0.w"] {
        let link = format!(r##"href="#ecrire" data-from="{mark}.{from}" data-tap=""##);
        assert!(page.contains(&link), "{from} : {page}");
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

/// Empreintes justes, mais journal d'audit qui ne concorde pas (deux premières mises en ligne) : jamais montrée non plus.
#[tokio::test]
async fn ac_p5_t4_version_compared_to_the_audit_log() -> R {
    let (pool, _db) = running().await?;
    sqlx::query(
        "SELECT audit.audit_append('system', NULL, 'bot.version.first', NULL, NULL,
                (SELECT details FROM audit.audit_log WHERE action = 'bot.version.first'))",
    )
    .execute(&pool)
    .await?;
    assert_form(&in_service(&pool).await?, "journal ambigu").await?;
    let now: String = sqlx::query_scalar("SELECT state FROM bot_live").fetch_one(&pool).await?;
    assert_eq!(now, "stopped");
    Ok(())
}

/// X39 : une base servie par une autre instance (restaurée) ne montre rien, même la version déjà en mémoire.
#[tokio::test]
async fn ac_p5_t4_restored_database_shows_nothing() -> R {
    let (pool, _db) = running().await?;
    let app = in_service(&pool).await?;
    assert_eq!(get(&app, BOT).await?.0, StatusCode::OK);
    for instance in [Some("1/1/1"), None] {
        sqlx::query("UPDATE bot_live SET instance = $1").bind(instance).execute(&pool).await?;
        assert_form(&app, "restaurée").await?;
    }
    Ok(())
}

/// Un échec de chargement ne se retente pas à chaque visite : le formulaire sert `BOT_LOAD_RETRY`.
#[tokio::test]
async fn ac_p5_t4_failed_load_not_retried_at_once() -> R {
    let (pool, _db) = running().await?;
    let clock = Arc::new(FakeClock::new(now()?));
    let locked = app_at(&pool, Some(pool.clone()), clock.clone())?;
    sqlx::query("ALTER TABLE audit.audit_log RENAME TO parti").execute(&pool).await?;
    assert_form(&locked, "journal illisible").await?;
    sqlx::query("ALTER TABLE audit.parti RENAME TO audit_log").execute(&pool).await?;
    clock.advance(limits::BOT_LOAD_RETRY - std::time::Duration::from_micros(1))?;
    assert_form(&locked, "trop tôt").await?;
    clock.advance(std::time::Duration::from_micros(1))?;
    assert_eq!(get(&locked, BOT).await?.0, StatusCode::OK);
    Ok(())
}

/// Sans journal d'audit, base muette ou trop de visites : le formulaire, sans rien arrêter.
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

/// L'accueil du cadre montre l'entrée du bot seulement quand il est en marche, et lui passe la page et le canal déclarés.
#[tokio::test]
async fn ac_p5_t4_home_offers_the_running_bot() -> R {
    let (pool, _db) = running().await?;
    let clock = Arc::new(FakeClock::new(now()?));
    let app = app_at(&pool, Some(pool.clone()), clock.clone())?;
    let home = "/w/v1/home?lang=fr&page=/aide/app&channel=app";
    let entry = r#"<a href="/w/v1/bot?lang=fr&#38;page=%2Faide%2Fapp&#38;channel=app"><span>Poser une question<small>"#;
    let (_, page) = get(&app, home).await?;
    assert!(
        page.contains(entry) && page.contains(r#"href="?lang=ar&#38;page=%2Faide%2Fapp&#38;channel=app""#),
        "{page}"
    );
    assert!(page.contains(r#"href="/w/v1/form?lang=fr""#));
    let (_, bot) = get(&app, &format!("{BOT}?lang=fr&page=/aide/app&channel=app")).await?;
    assert!(bot.contains(r#"href="/w/v1/home?lang=fr&#38;page=%2Faide%2Fapp&#38;channel=app""#), "{bot}");
    state(&pool, "stopped").await?;
    clock.advance(limits::HELP_LISTS_KEPT)?;
    assert!(!get(&app, home).await?.1.contains("/w/v1/bot"));
    Ok(())
}

/// Un bot lent à charger ne fait perdre ni les bulletins ni le formulaire : l'accueil part sans son entrée.
#[tokio::test]
async fn ac_p5_t4_slow_bot_keeps_the_home() -> R {
    let (pool, _db) = running().await?;
    sqlx::query(
        "WITH b AS (INSERT INTO bulletins (severity, status, published_at, ends_at, created_by, created_at)
                    VALUES (3, 'identified', to_timestamp($1), to_timestamp($1 + 3600), $2::uuid, to_timestamp($1)) RETURNING id)
         INSERT INTO bulletin_texts (bulletin_id, locale, title, message) SELECT id, 'fr', 'Coupure du service', 'Ce soir.' FROM b",
    )
    .bind(NOW / 1_000_000)
    .bind(KB)
    .execute(&pool)
    .await?;
    // Le lecteur du journal n'a plus de connexion : le chargement attend.
    let options = pool.connect_options().as_ref().clone();
    let reader = sqlx::postgres::PgPoolOptions::new().max_connections(1).connect_with(options).await?;
    let held = reader.acquire().await?;
    let app = app_at(&pool, Some(reader.clone()), Arc::new(FakeClock::new(now()?)))?;
    let (status, page) = get(&app, "/w/v1/home?lang=fr").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        page.contains("Coupure du service") && page.contains("/w/v1/form") && !page.contains("/w/v1/bot"),
        "{page}"
    );
    drop(held);
    Ok(())
}

/// Le bouton du site ne dit la page visitée que si un bot est réglé, et seulement son chemin.
#[tokio::test]
async fn ac_p5_t4_button_says_the_page_only_with_a_bot() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (_, with) = get(&app(&pool, Some(pool.clone()))?, "/w/v1/button.js").await?;
    assert!(with.contains("const saysPage = true;") && with.contains("encodeURIComponent(location.pathname)"));
    assert!(!with.contains("location.href") && !with.contains("location.search") && !with.contains("document.title"));
    let without = include_str!("../static/waqf-bouton.js");
    assert_eq!(with.replace("const saysPage = true;", "const saysPage = false;"), without);
    Ok(())
}

/// P5-T9 : un bot servi dans une seule langue n'a rien à demander.
#[tokio::test]
async fn ac_p5_t9_single_language_is_not_asked() -> R {
    let (pool, _db) = running().await?;
    let app = in_service(&pool).await?;
    let (status, page) = get(&app, &format!("{BOT}?lang=fr")).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains(r#"id="e0""#) && page.contains("Quel souci"), "{page}");
    assert!(!page.contains(r#"id="langue""#) && !page.contains("Choisissez votre langue"), "{page}");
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
        page.contains(r#"<a href="?lang=fr&#38;page=%2Faide#e0" lang="fr" hreflang="fr" dir="ltr">Français</a>"#),
        "{page}"
    );
    assert!(page.contains(r#"href="/w/v1/form?lang=ar""#));
    assert!(!page.contains("English") && !page.contains("Quel souci") && !page.contains("<section"), "{page}");
    Ok(())
}

/// P5-T15f : la page n'admet les images de l'outil que si elle en montre une, et l'image sort alors même centre d'aide
/// éteint, hors des moteurs de recherche ; le bot arrêté la cache.
#[tokio::test]
async fn ac_p5_t15_image_shown_with_the_running_bot() -> R {
    let head = async |app: &Router, uri: &str| -> R<axum::http::response::Parts> {
        let req = Request::get(uri).header(header::ACCEPT_LANGUAGE, "fr").header("x-waqf-client-ip", "192.0.2.7");
        Ok(app.clone().oneshot(req.body(Body::empty())?).await?.into_parts().0)
    };
    let allows = |parts: &axum::http::response::Parts| -> R<String> {
        let policy = parts.headers.get("content-security-policy").ok_or("csp")?.to_str()?;
        Ok(policy.split("; ").find(|rule| rule.starts_with("img-src")).ok_or("img-src")?.to_owned())
    };
    let uri = format!("/media/{IMAGE}");
    let (plain, _db) = running().await?;
    let app = in_service(&plain).await?;
    assert_eq!(allows(&head(&app, BOT).await?)?, "img-src data:");
    assert_eq!(head(&app, &uri).await?.status, StatusCode::NOT_FOUND, "aucun bloc ne la montre");
    // Le logo de l'organisation (P2-T35b), lui aussi servi par l'outil.
    sqlx::query("UPDATE service_settings SET logo = 'x', logo_version = 1").execute(&plain).await?;
    let live = store::service_settings::Live::new(domain::service_settings::ServiceSettings::default());
    live.reload(&plain).await?;
    let shared = web::Shared { service: Some(live), ..web::Shared::default() };
    let app = in_service_with(&plain, shared).await?;
    assert_eq!(allows(&head(&app, BOT).await?)?, "img-src 'self' data:");
    let html = get(&app, BOT).await?.1;
    assert!(html.contains(r#"<img class="logo" src="/logo/1" alt="">"#), "{html}");

    let shows = testkit::bot::image(&[Locale::parse("fr")?], IMAGE, "Écran d'accueil", 3)?;
    let start = BlockKind::Start { next: Some(BlockId::new(2)?) };
    let (pool, _db) = running_with(&testkit::bot::single_flow(vec![start, shows, BlockKind::Team])?).await?;
    let app = in_service(&pool).await?;
    let page = head(&app, BOT).await?;
    assert_eq!((page.status, allows(&page)?), (StatusCode::OK, "img-src 'self' data:".to_owned()));
    assert!(
        get(&app, BOT)
            .await?
            .1
            .contains(&format!(r#"<img src="{uri}" alt="Écran d&#39;accueil" width="3" height="2""#))
    );
    let image = head(&app, &uri).await?;
    let header = |name: &str| image.headers.get(name).and_then(|v| v.to_str().ok());
    assert_eq!((image.status, header("content-type")), (StatusCode::OK, Some("image/png")));
    assert_eq!(
        (header("x-robots-tag"), header("cache-control")),
        (Some("noindex, nofollow"), Some("public, max-age=300"))
    );
    // La page ne montre pas cette version : sans formulaire réglé, ou avec le bot d'exemple, l'image reste cachée.
    for (form, source) in [(false, BotSource::Live), (true, BotSource::Example)] {
        let other = app_with(&pool, Arc::new(web::SystemClock), form, (source, None))?;
        assert_eq!(head(&other, &uri).await?.status, StatusCode::NOT_FOUND, "formulaire : {form}");
    }
    state(&pool, "stopped").await?;
    assert_eq!(head(&app, &uri).await?.status, StatusCode::NOT_FOUND, "bot arrêté");
    Ok(())
}

/// P5-T15g : la carte suit l'article en ligne, relu à part, `HELP_LISTS_KEPT` après au plus ; dépublié, illisible ou centre d'aide
/// éteint, elle seule disparaît.
#[tokio::test]
async fn ac_p5_t15_unpublished_article_card_hidden() -> R {
    let to = |n| BlockId::new(n).map(Some);
    let reads = BlockKind::Article { article: ArticleId::parse(ARTICLE)?, next: to(3)? };
    let plan = testkit::bot::single_flow(vec![BlockKind::Start { next: to(2)? }, reads, BlockKind::Team])?;
    let (pool, _db) = running_with(&plan).await?;
    let clock = Arc::new(FakeClock::new(now()?));
    let serving = |help| {
        let options =
            web::Options { bot: Some(BotSource::Live), reports: Some(pool.clone()), help, ..web::Options::default() };
        app_serving(&pool, clock.clone(), true, options)
    };
    let app = serving(HelpCenter::Preview)?;
    let shown = async |app: &Router| -> R<String> {
        let (status, html) = get(app, BOT).await?;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("Pour cette question, écrivez à l’équipe"), "{html}");
        Ok(html.split(r#"<div id="s0"><p>"#).nth(1).and_then(|rest| rest.split("</p>").next()).unwrap_or("").to_owned())
    };
    let card = |title: &str| {
        let to = r#"<a href="/fr/ecran/veille" target="_blank" rel="noopener noreferrer">"#;
        format!("{to}{title}</a><br><small>Première .</small>")
    };
    assert_eq!(shown(&app).await?, card("L&#39;écran"));
    assert_eq!(shown(&serving(HelpCenter::Off)?).await?, "", "centre d'aide éteint");
    assert_eq!(get(&app, "/fr/ecran/veille").await?.0, StatusCode::OK, "l'adresse de la carte");
    let sql = async |query: &'static str| sqlx::query(query).execute(&pool).await;
    sql("UPDATE article_versions SET title = 'Corrigé'").await?;
    assert_eq!(shown(&app).await?, card("L&#39;écran"), "gardée");
    clock.advance(limits::HELP_LISTS_KEPT)?;
    assert_eq!(shown(&app).await?, card("Corrigé"));
    sql("UPDATE articles SET status = 'draft', live_version = NULL").await?;
    clock.advance(limits::HELP_LISTS_KEPT)?;
    assert_eq!(shown(&app).await?, "", "dépublié");
    sql("UPDATE articles SET status = 'published', live_version = 1").await?;
    clock.advance(limits::HELP_LISTS_KEPT)?;
    assert_eq!(shown(&app).await?, card("Corrigé"), "republié");
    // Base qui ne répond pas : le parcours part au bout du délai, sans carte, puis elle revient.
    let mut busy = pool.begin().await?;
    sqlx::query("LOCK TABLE kb_collections").execute(&mut *busy).await?;
    clock.advance(limits::HELP_LISTS_KEPT)?;
    assert_eq!(shown(&app).await?, "", "base muette");
    busy.rollback().await?;
    assert_eq!(shown(&app).await?, card("Corrigé"), "base revenue");
    sql("ALTER TABLE kb_collections RENAME TO ailleurs").await?;
    clock.advance(limits::HELP_LISTS_KEPT)?;
    assert_eq!(shown(&app).await?, "", "centre d'aide illisible");
    Ok(())
}

/// AC-BOT-11 : pour chaque visite, « Qui voit quoi ? » nomme le parcours que la page publique montre, ou dit le formulaire.
#[tokio::test]
async fn ac_p5_t12_who_sees_what_agrees_with_the_public_page() -> R {
    let blocks = |first: u32, text: &str| {
        let texts = serde_json::json!({ "fr": text, "ar": text });
        serde_json::json!([{"id": first, "type": "start", "next": first + 1},
            {"id": first + 1, "type": "message", "text": texts, "next": first + 2}, {"id": first + 2, "type": "team"}])
    };
    let file = serde_json::json!({"format": 3, "responses": [], "flows": [
        {"id": 1, "name": "Mobile", "kind": "main", "trigger": {"channels": ["app"], "paths": [], "locales": []}, "blocks": blocks(1, "Écran mobile")},
        {"id": 2, "name": "Compte", "kind": "main", "trigger": {"channels": [], "paths": ["/fr/compte"], "locales": []}, "blocks": blocks(4, "Écran compte")},
        {"id": 3, "name": "Arabe", "kind": "main", "trigger": {"channels": ["site"], "paths": [], "locales": ["ar"]}, "blocks": blocks(7, "Écran arabe")},
        {"id": 4, "name": "Accueil", "kind": "default", "blocks": blocks(10, "Écran accueil")}]});
    let links = AllowedLinks::parse(&["site.example.org/fr"])?;
    let exchange =
        kb::bot_format::read_graph(file.to_string().as_bytes(), &links, &domain::bot::Label::parse("Essai")?)
            .map_err(|e| format!("{e:?}"))?;
    let (pool, _db) = running_in(exchange.draft(), &[Locale::parse("fr")?, Locale::parse("ar")?], &links).await?;
    let options = web::Options { bot: Some(BotSource::Live), reports: Some(pool.clone()), ..web::Options::default() };
    let app = app_linked(&pool, Arc::new(web::SystemClock), true, (options, links))?;
    let cookie = signed_in(&pool).await?;
    let who = async |asked: &str| -> R<String> {
        let request = Request::get(format!("/bot/flows?{asked}"))
            .header(header::COOKIE, &cookie)
            .header(header::ACCEPT_LANGUAGE, "fr")
            .header("x-waqf-client-ip", "192.0.2.7");
        let res = app.clone().oneshot(request.body(Body::empty())?).await?;
        assert_eq!(res.status(), StatusCode::OK);
        let html = String::from_utf8(to_bytes(res.into_body(), 1 << 20).await?.to_vec())?;
        let today = html.split_once("<dt>Aujourd’hui</dt>").ok_or("sans réponse")?.1;
        Ok(today.split("<dt>").next().unwrap_or_default().to_owned())
    };
    let names = ["mobile", "compte", "arabe", "accueil"];
    let mut met = Vec::new();
    // Le dernier chemin, comme le navigateur l'encode : le public n'en lit que le début.
    let encoded = "/fr/compte/%D8%B9%D9%86";
    for lang in ["fr", "ar"] {
        for channel in ["site", "app"] {
            for page in ["", "/fr/comptes", encoded] {
                let query = url::form_urlencoded::Serializer::new(format!("channel={channel}&"))
                    .append_pair("page", page)
                    .finish();
                let (_, public) = get(&app, &format!("{BOT}?lang={lang}&{query}")).await?;
                let shown: Vec<_> = names.into_iter().filter(|n| public.contains(&format!("Écran {n}"))).collect();
                let said = who(&format!("language={lang}&{query}")).await?.to_lowercase();
                let told: Vec<_> = names.into_iter().filter(|n| said.contains(&format!("<bdi>{n}</bdi>"))).collect();
                assert_eq!((shown.len(), &shown), (1, &told), "{lang} {query} : {said}");
                assert!(!said.contains("href="), "la version en ligne ne s'ouvre pas dans l'éditeur : {said}");
                met.extend(shown);
            }
        }
    }
    let app_only = ["mobile"; 3];
    let site = [["accueil", "accueil", "compte"], ["arabe", "arabe", "compte"]];
    assert_eq!(met, [site[0], app_only, site[1], app_only].concat());
    // Une langue que cette version ne sert pas, puis un bot arrêté.
    let (status, public) = get(&app, &format!("{BOT}?lang=en")).await?;
    assert!(status == StatusCode::OK && names.iter().all(|name| !public.contains(&format!("Écran {name}"))));
    assert!(who("language=en&channel=site&page=").await?.contains("le bot ne parle pas sa langue"));
    state(&pool, "stopped").await?;
    assert_form(&app, "arrêté").await?;
    assert!(who("language=fr&channel=site&page=").await?.contains("Le bot est arrêté ou indisponible"));
    Ok(())
}

/// P2-T36a : la page « Réglages » dit « Allumé » seulement quand le public a vraiment le bot.
#[tokio::test]
async fn ac_p2_t36_bot_state_is_what_the_public_gets() -> R {
    let (pool, _db) = running().await?;
    sqlx::query("UPDATE agents SET role = 'owner'").execute(&pool).await?;
    let cookie = signed_in(&pool).await?;
    let app = in_service(&pool).await?;
    let shown = async || -> R<String> {
        let page = Request::get("/admin?q=bot").header(header::ACCEPT_LANGUAGE, "fr").header(header::COOKIE, &cookie);
        let res = app.clone().oneshot(page.body(Body::empty())?).await?;
        Ok(String::from_utf8(to_bytes(res.into_body(), 1 << 20).await?.to_vec())?)
    };
    let page = shown().await?;
    assert!(page.contains("<bdi>Allumé</bdi>"), "{page}");
    // En marche, il n'est pas dans « À regarder » : la page ne le cite qu'une fois, à sa place (P1-T29).
    assert_eq!(page.matches(r##"href="/admin/public#bot""##).count(), 1, "{page}");
    state(&pool, "stopped").await?;
    let page = shown().await?;
    assert!(page.contains("<bdi>Arrêté</bdi>"), "{page}");
    // P1-T29 : illisible, l'outil l'arrête lui-même : ce n'est pas un arrêt voulu ; et c'est redit dans « À regarder ».
    sqlx::query("ALTER TABLE bot_versions DISABLE TRIGGER USER").execute(&pool).await?;
    sqlx::query("UPDATE bot_versions SET texts = ''").execute(&pool).await?;
    state(&pool, "running").await?;
    let page = shown().await?;
    let first = page.split_once(r#"class="a-regarder""#).and_then(|(_, rest)| rest.split("</section>").next());
    assert!(first.is_some_and(|first| first.contains("<bdi>En panne</bdi>")), "{page}");
    // Rien n'a encore été mis en ligne.
    sqlx::query("UPDATE bot_live SET version = NULL, state = 'stopped'").execute(&pool).await?;
    let page = shown().await?;
    assert!(page.contains("<bdi>Jamais mis en ligne</bdi>"), "{page}");
    Ok(())
}

/// Ce que la page envoie quand le visiteur la quitte (P5-T8a), depuis `from`.
async fn tell(app: &Router, body: String, from: &str, ip: &str) -> R<(StatusCode, HeaderMap, usize)> {
    let req = Request::post(EVENTS).header(header::ORIGIN, from).header("x-waqf-client-ip", ip);
    let (parts, body) = app.clone().oneshot(req.body(Body::from(body))?).await?.into_parts();
    Ok((parts.status, parts.headers, to_bytes(body, 1 << 10).await?.len()))
}

async fn counted(pool: &PgPool) -> R<Vec<String>> {
    let rows = "SELECT concat_ws(' ', version, lang, channel, block, event, count) FROM bot_stats_daily ORDER BY block, event, channel";
    Ok(sqlx::query_scalar(rows).fetch_all(pool).await?)
}

const EVENTS: &str = "/w/v1/bot/events";
const OURS: &str = "https://support.example.org";

/// La page dit la version que les chiffres désignent ; ce qu'elle envoie se compte, au rôle de l'application.
#[tokio::test]
async fn ac_p5_t8_page_events_are_counted() -> R {
    let (pool, _db) = running().await?;
    let app = in_service(&pool).await?;
    let (_, page) = get(&app, &format!("{BOT}?lang=fr&channel=app")).await?;
    let version = page.split_once(r#" data-version=""#).and_then(|(_, rest)| rest.split_once('"')).ok_or("version")?.0;
    assert!(page.contains(r#" data-canal="app">"#) && page.contains(r#"id="e0" data-bloc="2""#), "{page}");
    let body =
        serde_json::json!({ "version": version, "lang": "fr", "channel": "app", "events": ["2.shown", "2.team"] });
    for _ in 0..2 {
        let (status, headers, size) = tell(&app, body.to_string(), OURS, "192.0.2.7").await?;
        assert_eq!((status, size), (StatusCode::NO_CONTENT, 0));
        assert_eq!(headers.get(header::CACHE_CONTROL).map(|v| v.as_bytes()), Some(&b"no-store"[..]));
        assert!(!headers.contains_key(header::SET_COOKIE));
    }
    assert_eq!(counted(&pool).await?, ["1 fr app 2 shown 2", "1 fr app 2 team 2"]);
    Ok(())
}

/// AC-BOT-8 : ce qui ne compte pas reçoit la réponse de ce qui compte, au mot près.
#[tokio::test]
async fn ac_p5_t8_bad_event_ignored_same_reply() -> R {
    let (pool, _db) = running().await?;
    let app = in_service(&pool).await?;
    let mark: String =
        sqlx::query_scalar("SELECT left(encode(record_digest, 'hex'), 16) FROM bot_versions").fetch_one(&pool).await?;
    let body = |version: &str, events: &[&str]| {
        serde_json::json!({ "version": version, "lang": "fr", "channel": "site", "events": events }).to_string()
    };
    let good = tell(&app, body(&mark, &["2.shown"]), OURS, "192.0.2.7").await?;
    let heavy = format!("{}{}", body(&mark, &["2.shown"]), " ".repeat(limits::BOT_EVENTS_MAX_BYTES));
    let many = vec!["2.shown"; limits::BOT_EVENTS_MAX + 1];
    let extra = body(&mark, &["2.shown"]).replacen('{', r#"{"email":"a@example.org","#, 1);
    for (why, sent, from) in [
        ("hors liste", body(&mark, &["2.clicked"]), OURS),
        ("incohérent", body(&mark, &["2.solved", "1.shown"]), OURS),
        ("version inconnue", body("00000000000000ff", &["2.shown"]), OURS),
        ("version illisible", body("'; DROP", &["2.shown"]), OURS),
        ("trop d'événements", body(&mark, &many), OURS),
        ("trop lourd", heavy, OURS),
        ("champ en plus", extra, OURS),
        ("illisible", "{".to_owned(), OURS),
        ("autre site", body(&mark, &["2.shown"]), "https://www.example.org"),
    ] {
        assert_eq!(tell(&app, sent, from, "192.0.2.7").await?, good, "{why}");
    }
    assert_eq!(counted(&pool).await?, ["1 fr site 2 shown 1"]);
    // Une adresse seule ne compte pas sans fin ; une autre compte encore.
    for _ in 0..limits::BOT_EVENTS_PER_IP {
        assert_eq!(tell(&app, body(&mark, &["2.next"]), OURS, "198.51.100.7").await?, good);
    }
    assert_eq!(tell(&app, body(&mark, &["2.next"]), OURS, "198.51.100.7").await?, good);
    assert_eq!(tell(&app, body(&mark, &["2.next"]), OURS, "203.0.113.7").await?, good);
    let next = format!("1 fr site 2 next {}", limits::BOT_EVENTS_PER_IP + 1);
    assert_eq!(counted(&pool).await?, [next.as_str(), "1 fr site 2 shown 1"]);
    Ok(())
}

/// Le bot d'exemple et le formulaire éteint ne comptent rien, même pour une version en marche dans la base.
#[tokio::test]
async fn ac_p5_t8_example_bot_counts_nothing() -> R {
    let (pool, _db) = running().await?;
    let mark: String =
        sqlx::query_scalar("SELECT left(encode(record_digest, 'hex'), 16) FROM bot_versions").fetch_one(&pool).await?;
    let body =
        serde_json::json!({ "version": mark, "lang": "fr", "channel": "site", "events": ["2.shown"] }).to_string();
    let clock = Arc::new(web::SystemClock);
    let example = app_with(&pool, clock.clone(), true, (BotSource::Example, None))?;
    let (_, page) = get(&example, &format!("{BOT}?lang=fr")).await?;
    assert!(page.contains(r#"id="e0""#) && !page.contains("data-version"), "{page}");
    assert_eq!(tell(&example, body.clone(), OURS, "192.0.2.7").await?.0, StatusCode::NO_CONTENT);
    let off = app_with(&pool, clock, false, (BotSource::Live, None))?;
    assert_eq!(tell(&off, body, OURS, "192.0.2.7").await?.0, StatusCode::NOT_FOUND);
    assert_eq!(counted(&pool).await?, Vec::<String>::new());
    Ok(())
}

/// `/bot/figures` lue par un observateur, dans cette langue.
async fn figures(app: &Router, cookie: &str, query: &str, lang: &str) -> R<String> {
    let request = Request::get(format!("/bot/figures{query}"))
        .header(header::COOKIE, cookie)
        .header(header::ACCEPT_LANGUAGE, lang)
        .header("x-waqf-client-ip", "192.0.2.7");
    let res = app.clone().oneshot(request.body(Body::empty())?).await?;
    assert_eq!(res.status(), StatusCode::OK);
    Ok(String::from_utf8(to_bytes(res.into_body(), 1 << 20).await?.to_vec())?)
}

/// Les cases d'un écran, texte seul.
fn row(html: &str, block: u32) -> R<Vec<String>> {
    let table = html.split_once("<h3 id=\"parcours-").ok_or("tableau")?.1;
    let line = table.split("</tr>").find(|line| line.contains(&format!("#ouvrir-{block}\""))).ok_or("ligne")?;
    let text = |cell: &str| {
        let parts = cell.split('<').map(|part| part.split_once('>').map_or(part, |(_, text)| text));
        parts.collect::<String>().trim().to_owned()
    };
    Ok(line.split("<td>").map(text).collect())
}

/// Compteurs du bloc 2, `days` jours avant le lundi de cette semaine (UTC).
async fn counters(pool: &PgPool, days: i32, counts: &[(&str, i32)]) -> R {
    for (event, count) in counts {
        sqlx::query(
            "INSERT INTO bot_stats_daily VALUES (date_trunc('week', now() AT TIME ZONE 'UTC')::date - $1, 1, 'fr', 'site', 2, $2, $3)",
        )
        .bind(days)
        .bind(event)
        .bind(count)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// AC-BOT-8 : l'observateur lit les chiffres de la version en ligne, petits nombres masqués, sur la période choisie.
#[tokio::test]
async fn ac_p5_t8_figures_screen() -> R {
    let (pool, _db) = running().await?;
    let app = in_service(&pool).await?;
    let cookie = signed_in(&pool).await?;
    sqlx::query("UPDATE agents SET role = 'viewer'").execute(&pool).await?;
    let html = figures(&app, &cookie, "?weeks=4", "fr").await?;
    assert!(
        html.contains("Aucune visite n’est comptée") && html.contains("La semaine en cours s’affichera ici"),
        "{html}"
    );
    assert!(!html.contains("<table"));
    counters(&pool, 0, &[("shown", 1_000)]).await?;
    counters(&pool, 1, &[("shown", 60), ("next", 30)]).await?;
    counters(&pool, 28, &[("shown", 40), ("next", 10), ("team", 3)]).await?;
    counters(&pool, 29, &[("shown", 100), ("next", 100)]).await?;
    let html = figures(&app, &cookie, "?weeks=4", "fr").await?;
    let title = "Boutons : Quel souci ?";
    // 3 passages au formulaire se masquent, et la plus petite des autres issues avec eux.
    let masked = "moins de 5 ou masqué";
    let not_offered = "—sans objet";
    let few = "moins de 5";
    assert_eq!(row(&html, 2)?, [title, "100", masked, not_offered, masked, "57 (57 %)", few]);
    assert_eq!(row(&html, 3)?, ["Écrire à l’équipe", few, masked, not_offered, masked, masked, few]);
    assert_eq!(html.matches("<th scope=\"row\"><a").count(), 2, "les écrans, une fois chacun : {html}");
    let watched = html
        .split_once("<ol class=\"a-regarder\">")
        .and_then(|(_, rest)| rest.split_once("</ol>"))
        .ok_or("à regarder")?
        .0;
    assert!(
        watched.contains("<bdi>Quel souci ?</bdi>") && watched.contains("57 visites parties sans suite"),
        "{watched}"
    );
    assert!(!html.contains("Un chiffre « douteux »") && !html.contains(">douteux<"));
    assert!(html.contains(r#"href="/bot?version=live&#38;flow=1#ouvrir-2""#), "{html}");
    let long = figures(&app, &cookie, "", "fr").await?;
    assert_eq!(row(&long, 2)?[1..3], ["200", "140"]);
    assert_eq!(long.matches(r#"?weeks=13" class="ici" aria-current="true""#).count(), 1);
    // Une période inconnue rend la première.
    assert_eq!(row(&figures(&app, &cookie, "?weeks=2", "fr").await?, 2)?[1], "200");
    Ok(())
}

/// Le premier jour, le dernier, et celui où la semaine en cours se verra.
#[tokio::test]
async fn ac_p5_t8_figures_name_their_days() -> R {
    let (pool, _db) = running().await?;
    let app = in_service(&pool).await?;
    let cookie = signed_in(&pool).await?;
    let html = figures(&app, &cookie, "", "fr").await?;
    let days: Vec<(i32, i32, i32)> = sqlx::query_as(
        "SELECT extract(day FROM d)::int, extract(month FROM d)::int, extract(year FROM d)::int
         FROM (SELECT date_trunc('week', now() AT TIME ZONE 'UTC') + n * interval '1 day' AS d FROM unnest(ARRAY[-91, -1, 7]) AS n) AS days",
    )
    .fetch_all(&pool)
    .await?;
    let months = "janvier février mars avril mai juin juillet août septembre octobre novembre décembre";
    let said = |(day, month, year): &(i32, i32, i32)| {
        let month = months.split(' ').nth(usize::try_from(month - 1).unwrap_or_default()).unwrap_or_default();
        format!("{} {month} {year}", if *day == 1 { "1er".to_owned() } else { day.to_string() })
    };
    let [first, last, next] = days.iter().map(said).collect::<Vec<_>>().try_into().map_err(|_| "jours")?;
    assert!(html.contains(&format!("{first} – {last}.")), "{first} {last} {html}");
    assert!(html.contains(&next), "{next} {html}");
    Ok(())
}

/// Les courbes, le schéma et la barre d'un écran disent les mêmes nombres que les tableaux.
#[tokio::test]
async fn ac_p5_t8_figures_are_drawn() -> R {
    let (pool, _db) = running().await?;
    let app = in_service(&pool).await?;
    let cookie = signed_in(&pool).await?;
    counters(&pool, 1, &[("shown", 100), ("next", 60), ("team", 10)]).await?;
    counters(&pool, 8, &[("shown", 50), ("next", 20), ("team", 20)]).await?;
    let html = figures(&app, &cookie, "?weeks=4", "fr").await?;
    assert!(html.contains("<h2>150 visites</h2>"), "{html}");
    let tile = html.split_once("<ul class=\"mesures\">").ok_or("mesures")?.1;
    let numbers: Vec<_> = tile.split("<b>").skip(1).take(2).filter_map(|t| t.split_once('<')).map(|(n, _)| n).collect();
    assert_eq!(numbers, ["30", "120"], "rien à terminer : {html}");
    assert_eq!(html.matches("80 %").count(), 1, "part des départs");
    // Deux semaines vides, puis 30 et 90 départs sur une échelle de 200.
    assert!(html.contains(r#"d="M250 85L350 55""#), "{html}");
    assert!(
        html.contains("aria-label=\"Vers le formulaire : 30 ; Parties sans suite : 120\""),
        "toutes les visites : {html}"
    );
    let scheme =
        html.split_once("<svg class=\"chemin\"").and_then(|(_, rest)| rest.split_once("</section>")).ok_or("schéma")?.0;
    assert_eq!(scheme.matches("class=\"etape\"").count(), 2, "{scheme}");
    assert!(scheme.contains("150 visites") && scheme.contains("moins de 5 visites"), "{scheme}");
    assert!(scheme.contains("Continuent : 80 ; Vont au formulaire : 30 ; Partent sans suite : 40\""), "{scheme}");
    assert!(scheme.contains(r#"<rect class="part-equipe" x="533" width="200""#), "{scheme}");
    assert!(scheme.contains("<bdi>Quel souci ?</bdi>"), "{scheme}");
    assert_eq!(html.matches("<ul class=\"legende\">").count(), 1, "une seule légende");
    assert!(html.contains("<th scope=\"col\">Vers le formulaire</th>") && !html.contains("Terminées dans le bot<"));
    let arabic = figures(&app, &cookie, "?weeks=4", "ar").await?;
    let first = |html: &str| {
        html.split_once("<foreignObject x=\"").and_then(|(_, r)| r.split_once('"')).map(|(x, _)| x.to_owned())
    };
    assert_eq!(
        (first(&html), first(&arabic)),
        (Some("0".to_owned()), Some("312".to_owned())),
        "en arabe, le chemin part de la droite"
    );
    // Le bloc 3 aussi : 90 des 150 visites y vont, dont 3 au formulaire.
    let third = "INSERT INTO bot_stats_daily VALUES (date_trunc('week', now() AT TIME ZONE 'UTC')::date - 1, 1, 'fr', 'site', 3, $1, $2)";
    for (event, count) in [("shown", 90), ("next", 40), ("team", 3)] {
        sqlx::query(third).bind(event).bind(count).execute(&pool).await?;
    }
    let html = figures(&app, &cookie, "?weeks=4", "fr").await?;
    assert!(html.contains(r#"stroke-width="33""#) && html.contains(" ; Masqué\""), "{html}");
    assert!(!html.contains("(douteux)") && !html.contains(">douteux<"));
    // Un nombre douteux se dit aussi dans le schéma.
    counters(&pool, 2, &[("shown", limits::BOT_COUNT_DAY_MAX)]).await?;
    let html = figures(&app, &cookie, "?weeks=4", "fr").await?;
    assert!(
        html.contains("5150 visites (douteux)") && html.contains(r#"stroke-width="56""#),
        "sans écraser les autres : {html}"
    );
    assert_eq!(html.matches("<span class=\"mark\">douteux</span>").count(), 2, "sa semaine et son écran");
    Ok(())
}

/// Un bot qui finit par ranger une idée dans une liste, sans réponse à lire, offre de terminer.
#[tokio::test]
async fn ac_p5_t8_a_list_is_a_way_to_end() -> R {
    let fr = [Locale::parse("fr")?];
    let to = |n| BlockId::new(n).map(Some);
    let (pool, _db) = running_with(&testkit::bot::single_flow(vec![
        BlockKind::Start { next: to(2)? },
        BlockKind::Question {
            text: testkit::bot::message(&fr, "Votre idée ?")?,
            name: AnswerName::parse("Idée")?,
            answer: AnswerKind::LongText,
            fallback: domain::bot::Texts::new(Vec::new())?,
            received: to(3)?,
            skipped: Skip::Never,
        },
        BlockKind::List {
            thanks: testkit::bot::message(&fr, "Merci")?,
            list: domain::BotListId::parse(testkit::bot::LIST)?,
        },
    ])?)
    .await?;
    let app = in_service(&pool).await?;
    let cookie = signed_in(&pool).await?;
    counters(&pool, 1, &[("shown", 100), ("team", 60)]).await?;
    let html = figures(&app, &cookie, "", "fr").await?;
    // La courbe des visites a son échelle (200), les autres la leur (80).
    assert!(html.contains(r#"d="M1250 50""#) && html.contains(r#"d="M1250 25""#), "{html}");
    assert_eq!(html.matches("<th scope=\"col\">Terminées dans le bot</th>").count(), 1, "{html}");
    Ok(())
}

/// Une perte masquée dans le tableau : la liste la dit sans nombre.
#[tokio::test]
async fn ac_p5_t8_watch_list_hides_masked_numbers() -> R {
    let (pool, _db) = running().await?;
    let app = in_service(&pool).await?;
    let cookie = signed_in(&pool).await?;
    counters(&pool, 1, &[("shown", 100), ("next", 75), ("team", 3)]).await?;
    let html = figures(&app, &cookie, "", "fr").await?;
    let watched = html
        .split_once("<ol class=\"a-regarder\">")
        .and_then(|(_, rest)| rest.split_once("</ol>"))
        .ok_or("à regarder")?
        .0;
    assert!(watched.contains("Souvent quitté sans suite (nombre masqué)") && !watched.contains("visites"), "{watched}");
    Ok(())
}

/// Un compteur au plafond se dit douteux, et n'est pas « à regarder ».
#[tokio::test]
async fn ac_p5_t8_doubtful_figures_are_said() -> R {
    let (pool, _db) = running().await?;
    let app = in_service(&pool).await?;
    let cookie = signed_in(&pool).await?;
    counters(&pool, 1, &[("shown", limits::BOT_COUNT_DAY_MAX)]).await?;
    let html = figures(&app, &cookie, "", "fr").await?;
    assert_eq!(row(&html, 2)?[..2], ["Boutons : Quel souci ? douteux", "5000"]);
    assert!(html.contains("un robot, sans doute") && html.contains("Rien à signaler"), "{html}");
    let ar = figures(&app, &cookie, "", "ar").await?;
    assert!(ar.contains(r#"dir="rtl""#) && ar.contains("مشكوك فيه") && !ar.contains("figures-"), "{ar}");
    Ok(())
}

/// Ce qui empêche de lire les chiffres se dit : pas de version, ou pas d'accès au journal des imports.
#[tokio::test]
async fn ac_p5_t8_missing_figures_are_explained() -> R {
    let (pool, _db) = running().await?;
    counters(&pool, 1, &[("shown", 50)]).await?;
    let cookie = signed_in(&pool).await?;
    let clock = Arc::new(web::SystemClock);
    let blind = app_with(&pool, clock.clone(), true, (BotSource::Live, None))?;
    let html = figures(&blind, &cookie, "", "fr").await?;
    assert!(html.contains("ne sont pas disponibles") && !html.contains("<table"), "{html}");
    // Un bot arrêté garde ses chiffres.
    state(&pool, "stopped").await?;
    let app = app_with(&pool, clock, true, (BotSource::Live, Some(pool.clone())))?;
    let html = figures(&app, &cookie, "", "fr").await?;
    assert!(html.contains("Le bot est arrêté") && row(&html, 2)?[1] == "50", "{html}");
    sqlx::query("UPDATE bot_live SET version = NULL").execute(&pool).await?;
    let html = figures(&app, &cookie, "", "fr").await?;
    assert!(html.contains("Aucune version n’a encore été mise en ligne") && !html.contains("<table"), "{html}");
    Ok(())
}

/// Une page de l'équipe, en français.
async fn staff(app: &Router, cookie: &str, uri: &str) -> R<String> {
    let request = Request::get(uri).header(header::COOKIE, cookie).header(header::ACCEPT_LANGUAGE, "fr");
    let res = app.clone().oneshot(request.header("x-waqf-client-ip", "192.0.2.7").body(Body::empty())?).await?;
    assert_eq!(res.status(), StatusCode::OK, "{uri}");
    Ok(String::from_utf8(to_bytes(res.into_body(), 1 << 21).await?.to_vec())?)
}

/// Ce que la couche écrit sur un bloc : à regarder ou non, et sa phrase.
fn layer(html: &str, block: u32) -> Option<(bool, String)> {
    let card = html.split_once(&format!("id=\"bloc-{block}\""))?.1.split_once("</li>")?.0;
    let mark = card.split_once("<p class=\"bloc-couche\"")?.1;
    let text = mark.split_once("<span>")?.1.split_once("</span>")?.0;
    Some((mark.starts_with(" data-reste"), text.to_owned()))
}

/// P5-T8b5 : les visites se lisent sur le dessin, en ligne et en préparation, et dans le panneau du bloc ; petits nombres masqués.
#[tokio::test]
async fn ac_p5_t8_figures_layer_on_the_drawing() -> R {
    let (pool, _db) = running().await?;
    let app = in_service(&pool).await?;
    let cookie = signed_in(&pool).await?;
    let (draft, live) = ("/bot?layer=figures", "/bot?version=live&layer=figures");
    for uri in [draft, live] {
        let html = staff(&app, &cookie, uri).await?;
        assert!(html.contains("Aucune visite n’est comptée") && layer(&html, 2).is_none(), "{html}");
        assert!(!html.contains("reglage-chiffres"), "{html}");
    }
    counters(&pool, 1, &[("shown", 100), ("next", 40), ("team", 3)]).await?;
    // Cinq semaines plus tôt : hors des quatre dernières.
    counters(&pool, 29, &[("shown", 500)]).await?;
    // Les mêmes jours que la page des chiffres.
    let page = figures(&app, &cookie, "?weeks=4", "fr").await?;
    let days = page
        .split_once("<h1>")
        .and_then(|(_, r)| r.split_once("<p>"))
        .and_then(|(_, r)| r.split_once(". "))
        .ok_or("jours")?
        .0;
    for uri in [draft, live] {
        let html = staff(&app, &cookie, uri).await?;
        assert!(html.contains(&format!("Visites de chaque écran, {days}.")), "{days} : {html}");
        assert_eq!(layer(&html, 1), None, "le début n'est pas un écran");
        assert_eq!(layer(&html, 2), Some((true, "100 visites · 57 sans suite".to_owned())), "{uri}");
        assert_eq!(layer(&html, 3), Some((false, "moins de 5 visites".to_owned())), "{uri}");
        let sheet = html.split_once("id=\"fiche-2\"").and_then(|(_, rest)| rest.split_once("</dl>")).ok_or("fiche")?.0;
        let told: Vec<&str> =
            sheet.split("<dd>").skip(1).filter_map(|cell| cell.split_once('<')).map(|(n, _)| n).collect();
        assert_eq!(told, ["moins de 5 ou masqué", "moins de 5 ou masqué", "57 (57 %)", "moins de 5"], "{sheet}");
        assert!(sheet.contains("<p>100 visites</p>") && sheet.contains("class=\"barre\""), "{sheet}");
        assert!(html.contains(r#"<a href="/bot/figures?weeks=4">"#), "{html}");
    }
    // Les textes seuls se retrouvent, dans la même version.
    let html = staff(&app, &cookie, live).await?;
    assert!(html.contains(r#"href="/bot?flow=1&#38;version=live&#38;layer=texts""#), "{html}");
    let plain = staff(&app, &cookie, "/bot").await?;
    assert!(layer(&plain, 2).is_none() && !plain.contains("reglage-chiffres"), "{plain}");
    // L'observateur les lit aussi, sur la version en ligne.
    sqlx::query("UPDATE agents SET role = 'viewer'").execute(&pool).await?;
    let html = staff(&app, &cookie, draft).await?;
    assert_eq!(layer(&html, 2), Some((true, "100 visites · 57 sans suite".to_owned())));
    // Un nombre douteux se dit, et n'est pas à regarder.
    counters(&pool, 2, &[("shown", limits::BOT_COUNT_DAY_MAX)]).await?;
    let html = staff(&app, &cookie, draft).await?;
    assert_eq!(layer(&html, 2), Some((false, "5100 visites (douteux)".to_owned())));
    assert!(html.contains("un robot, sans doute"), "{html}");
    Ok(())
}

/// Ce qui empêche de lire les chiffres se dit, sans cacher le dessin ; un import renumérote les blocs en préparation.
#[tokio::test]
async fn ac_p5_t8_figures_layer_says_what_is_missing() -> R {
    let (pool, _db) = running().await?;
    let cookie = signed_in(&pool).await?;
    counters(&pool, 1, &[("shown", 100)]).await?;
    let blind = app(&pool, None)?;
    let html = staff(&blind, &cookie, "/bot?layer=figures").await?;
    assert!(html.contains("ne sont pas disponibles") && html.contains("id=\"bloc-2\"") && layer(&html, 2).is_none());
    assert!(!staff(&blind, &cookie, "/bot/flows").await?.contains("Sur 4 semaines"));
    let app = in_service(&pool).await?;
    sqlx::query("SELECT audit.audit_append('system', NULL, 'bot.imported', NULL, NULL, '{}')").execute(&pool).await?;
    let html = staff(&app, &cookie, "/bot?layer=figures").await?;
    assert!(html.contains("Un import a eu lieu depuis la mise en ligne") && layer(&html, 2).is_none(), "{html}");
    assert!(!staff(&app, &cookie, "/bot/flows").await?.contains("Sur 4 semaines"));
    let html = staff(&app, &cookie, "/bot/todo").await?;
    assert!(html.contains("<h2>Écrans à regarder</h2>\n<p>Un import a eu lieu"), "pas « rien à regarder » : {html}");
    let html = staff(&app, &cookie, "/bot?version=live&layer=figures").await?;
    assert_eq!(layer(&html, 2).map(|(_, text)| text), Some("100 visites · 100 sans suite".to_owned()));
    // Une panne des chiffres seuls : le dessin et la liste restent.
    sqlx::query("ALTER TABLE bot_stats_daily RENAME TO ailleurs").execute(&pool).await?;
    let html = staff(&app, &cookie, "/bot?version=live&layer=figures").await?;
    assert!(html.contains("ne répondent pas pour le moment") && html.contains("id=\"bloc-2\""), "{html}");
    let html = staff(&app, &cookie, "/bot/flows").await?;
    assert!(html.contains("<bdi>Accueil</bdi>") && !html.contains("Sur 4 semaines"), "{html}");
    Ok(())
}

/// La liste des parcours dit les visites de chacun, et mène à ses écrans à regarder ; un parcours presque vide masque aussi le plus petit
/// des autres.
#[tokio::test]
async fn ac_p5_t8_flows_list_says_the_visits() -> R {
    // Trois parcours : boutons (2, 5, 8), puis équipe.
    let fr = [Locale::parse("fr")?];
    let flow = |n: u32, kind| -> R<_> {
        let id = |rank| BlockId::new(3 * (n - 1) + rank);
        let tap = |text| R::Ok(Button { label: testkit::bot::label(&fr, text)?, next: Some(id(3)?) });
        let ask = BlockKind::Buttons {
            text: testkit::bot::message(&fr, "Quel souci ?")?,
            buttons: vec![tap("A")?, tap("B")?],
        };
        let kinds = [BlockKind::Start { next: Some(id(2)?) }, ask, BlockKind::Team];
        let blocks = (1..).zip(kinds).map(|(rank, kind)| Ok(Block { id: id(rank)?, kind })).collect::<R<_>>()?;
        Ok(Flow { id: FlowId::new(n)?, name: domain::bot::Label::parse(&format!("P{n}"))?, kind, blocks })
    };
    let from = |channel| FlowKind::Main(Trigger { channels: [channel].into(), locales: Vec::new(), paths: Vec::new() });
    let flows = vec![flow(1, from(Channel::App))?, flow(2, from(Channel::Site))?, flow(3, FlowKind::Default)?];
    let (pool, _db) = running_with(&GraphDraft::new(Graph::new(flows)?, 0, 10, 4)?).await?;
    let app = in_service(&pool).await?;
    let cookie = signed_in(&pool).await?;
    // Une version sans aucune visite comptée ne dit rien.
    assert!(!staff(&app, &cookie, "/bot/flows").await?.contains("Sur 4 semaines"));
    let count = async |block: i64, event: &str, count: i32| {
        let row = "INSERT INTO bot_stats_daily VALUES (date_trunc('week', now() AT TIME ZONE 'UTC')::date - 1, 1, 'fr', 'site', $1, $2, $3)";
        sqlx::query(row).bind(block).bind(event).bind(count).execute(&pool).await
    };
    for (block, event, n) in [(2, "shown", 100), (2, "next", 95), (5, "shown", 40), (8, "shown", 30), (8, "next", 30)] {
        count(block, event, n).await?;
    }
    let told = async || -> R<Vec<(String, bool)>> {
        let html = staff(&app, &cookie, "/bot/flows").await?;
        let line = |(flow, line): (usize, &str)| {
            let visits = line.split_once("<span>Sur 4 semaines : ").and_then(|(_, rest)| rest.split_once("</span>"));
            let watch = format!("<a href=\"/bot?flow={}&#38;layer=figures\">Écrans à regarder : 1 ", flow + 1);
            assert_eq!(line.contains(&watch), line.contains("Écrans à regarder"), "{line}");
            Ok((visits.ok_or("visites")?.0.to_owned(), line.contains(&watch)))
        };
        html.split("<li id=\"parcours-").skip(1).enumerate().map(line).collect()
    };
    let said = |visits: &str, watch| (visits.to_owned(), watch);
    assert_eq!(told().await?, [said("100 visites", false), said("40 visites", true), said("30 visites", false)]);
    sqlx::query("UPDATE bot_stats_daily SET count = 3 WHERE block = 8").execute(&pool).await?;
    let few = "moins de 5 ou masqué";
    assert_eq!(told().await?, [said("100 visites", false), said(few, true), said(few, false)]);
    Ok(())
}

/// L'export des chiffres, tel que reçu.
async fn export(app: &Router, cookie: &str, query: &str, lang: &str) -> R<(StatusCode, HeaderMap, String)> {
    let request = Request::get(format!("/bot/figures/csv{query}"))
        .header(header::COOKIE, cookie)
        .header(header::ACCEPT_LANGUAGE, lang)
        .header("x-waqf-client-ip", "192.0.2.7");
    let res = app.clone().oneshot(request.body(Body::empty())?).await?;
    let (status, headers) = (res.status(), res.headers().clone());
    Ok((status, headers, String::from_utf8(to_bytes(res.into_body(), 1 << 20).await?.to_vec())?))
}

/// Les lignes d'audit de ces exports : leur auteur et leurs détails.
async fn exports_audited(pool: &PgPool) -> R<Vec<(String, serde_json::Value)>> {
    let lines =
        "SELECT actor_id::text, details FROM audit.audit_log WHERE action = 'bot.figures.exported' ORDER BY seq";
    Ok(sqlx::query_as(lines).fetch_all(pool).await?)
}

/// P5-T8b4 : les mêmes nombres que la page, masqués de même, par écran ou par semaine, et une ligne d'audit sans aucun chiffre.
#[tokio::test]
async fn ac_p5_t8_figures_export_is_masked_and_audited() -> R {
    let (pool, _db) = running().await?;
    let app = in_service(&pool).await?;
    let cookie = signed_in(&pool).await?;
    counters(&pool, 1, &[("shown", 60), ("next", 30)]).await?;
    counters(&pool, 22, &[("shown", 40), ("next", 10), ("team", 3)]).await?;
    counters(&pool, 29, &[("shown", 100), ("next", 100)]).await?;
    let (status, headers, csv) = export(&app, &cookie, "?table=screens&weeks=4", "fr").await?;
    assert_eq!(status, StatusCode::OK, "{csv}");
    let lines: Vec<&str> = csv.strip_prefix('\u{feff}').ok_or("marque")?.lines().collect();
    let few = "\"moins de 5\"";
    let masked = "\"moins de 5 ou masqué\"";
    assert_eq!(
        lines,
        [
            "\"Parcours\";\"Numéro du bloc\";\"Écran\";\"Visites\";\"Continuent\";\"Terminent\";\"Vont au formulaire\";\"Partent sans suite\";\
             \"Part des visites sans suite\";\"Demandes reçues\";\"Remarque\""
                .to_owned(),
            format!(
                "\"Accueil\";2;\"Boutons : Quel souci ?\";100;{masked};\"sans objet\";{masked};57;\"57 %\";{few};\"\""
            ),
            format!(
                "\"Accueil\";3;\"Écrire à l’équipe\";{few};{masked};\"sans objet\";{masked};{masked};\"\";{few};\"\""
            ),
        ]
    );
    let monday: String = sqlx::query_scalar("SELECT (date_trunc('week', now() AT TIME ZONE 'UTC')::date - 28)::text")
        .fetch_one(&pool)
        .await?;
    let named = |table: &str| format!("attachment; filename=\"waqf-bot-{table}-4-{monday}.csv\"");
    assert_eq!(headers.get(header::CONTENT_DISPOSITION).ok_or("nom")?, &named("screens"));
    assert_eq!(headers.get(header::CONTENT_TYPE).ok_or("type")?, "text/csv; charset=utf-8");
    assert_eq!(headers.get(header::CACHE_CONTROL).ok_or("cache")?, "no-store");

    let (_, headers, csv) = export(&app, &cookie, "?table=weeks&weeks=4", "en").await?;
    assert_eq!(headers.get(header::CONTENT_DISPOSITION).ok_or("nom")?, &named("weeks"));
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(lines.len(), 5, "un titre et quatre semaines : {csv}");
    let first = lines.get(1).ok_or("semaine")?;
    assert!(first.starts_with(&format!("\"{monday}\",40,")), "la plus ancienne d'abord : {csv}");
    assert!(first.contains("fewer than 5 or hidden"), "3 passages au formulaire : {csv}");
    assert!(lines.get(4).ok_or("semaine")?.contains(",60,"), "{csv}");

    let end: i64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM date_trunc('week', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC')::bigint",
    )
    .fetch_one(&pool)
    .await?;
    let line = |table: &str| (KB.to_owned(), serde_json::json!({ "table": table, "weeks": 4, "end": end }));
    assert_eq!(exports_audited(&pool).await?, [line("screens"), line("weeks")]);
    Ok(())
}

/// Exporter demande D8 : l'observateur lit la page, sans lien, et l'adresse n'existe pas pour lui.
#[tokio::test]
async fn ac_p5_t8_figures_export_is_for_who_follows_the_bot() -> R {
    let (pool, _db) = running().await?;
    let app = in_service(&pool).await?;
    let cookie = signed_in(&pool).await?;
    let links = ["screens", "weeks"].map(|table| format!("href=\"/bot/figures/csv?table={table}&#38;weeks=13\""));
    let html = figures(&app, &cookie, "", "fr").await?;
    assert!(!html.contains("/bot/figures/csv"), "rien à exporter : {html}");
    counters(&pool, 1, &[("shown", 60)]).await?;
    for (role, allowed) in [("agent", true), ("viewer", false)] {
        sqlx::query("UPDATE agents SET role = $1::agent_role").bind(role).execute(&pool).await?;
        let html = figures(&app, &cookie, "", "fr").await?;
        assert_eq!(links.each_ref().map(|link| html.contains(link)), [allowed; 2], "{role} : {html}");
        let (status, ..) = export(&app, &cookie, "?table=weeks&weeks=13", "fr").await?;
        assert_eq!(status, if allowed { StatusCode::OK } else { StatusCode::NOT_FOUND }, "{role}");
    }
    assert_eq!(exports_audited(&pool).await?.len(), 1, "un refus n'écrit rien");
    Ok(())
}

/// Rien à exporter, demande mal formée, pas de lecture du journal ou trop d'exports : dit, sans fichier ni ligne d'audit.
#[tokio::test]
async fn ac_p5_t8_figures_export_refusals_leave_no_line() -> R {
    let (pool, _db) = running().await?;
    let clock = Arc::new(web::SystemClock);
    let app = in_service(&pool).await?;
    let cookie = signed_in(&pool).await?;
    let asked = "?table=weeks&weeks=4";
    let (status, headers, text) = export(&app, &cookie, asked, "fr").await?;
    assert_eq!((status, text.as_str()), (StatusCode::NOT_FOUND, "Aucune visite n’est comptée sur ces semaines."));
    assert_eq!(headers.get(header::CONTENT_DISPOSITION), None);
    counters(&pool, 1, &[("shown", 60)]).await?;
    for bad in ["", "?table=weeks", "?weeks=4", "?table=other&weeks=4", "?table=weeks&weeks=5"] {
        assert_eq!(export(&app, &cookie, bad, "fr").await?.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    let blind = app_with(&pool, clock.clone(), true, (BotSource::Live, None))?;
    let (status, _, text) = export(&blind, &cookie, asked, "fr").await?;
    assert!(status == StatusCode::SERVICE_UNAVAILABLE && text.contains("ne sont pas disponibles"), "{text}");
    assert_eq!(exports_audited(&pool).await?, []);

    let app = app_with(&pool, clock.clone(), true, (BotSource::Live, Some(pool.clone())))?;
    // Un seul compte d'exports avec les chiffres de l'équipe.
    staff(&app, &cookie, "/reports/csv?table=weeks").await?;
    for n in 2..=limits::REPORT_EXPORT_MAX_PER_WINDOW {
        assert_eq!(export(&app, &cookie, asked, "fr").await?.0, StatusCode::OK, "export {n}");
    }
    let (status, _, text) = export(&app, &cookie, asked, "fr").await?;
    assert!(status == StatusCode::TOO_MANY_REQUESTS && text.starts_with("Trop d'exports"), "{text}");
    assert_eq!(exports_audited(&pool).await?.len(), usize::try_from(limits::REPORT_EXPORT_MAX_PER_WINDOW)? - 1);

    // La vraie raison, comme la page : sans version en ligne, on ne dit pas « aucune visite ».
    let app = app_with(&pool, clock, true, (BotSource::Live, Some(pool.clone())))?;
    state(&pool, "stopped").await?;
    sqlx::query("UPDATE bot_live SET version = NULL").execute(&pool).await?;
    let (status, _, text) = export(&app, &cookie, asked, "fr").await?;
    assert_eq!((status, text.as_str()), (StatusCode::NOT_FOUND, "Aucune version n’a encore été mise en ligne."));
    Ok(())
}

/// Une ligne d'audit impossible à écrire : pas de fichier.
#[tokio::test]
async fn ac_p5_t8_no_figures_export_without_its_line() -> R {
    let (pool, _db) = running().await?;
    let app = in_service(&pool).await?;
    let cookie = signed_in(&pool).await?;
    counters(&pool, 1, &[("shown", 60)]).await?;
    sqlx::query(
        "ALTER TABLE audit.audit_log ADD CONSTRAINT no_export CHECK (action <> 'bot.figures.exported') NOT VALID",
    )
    .execute(&pool)
    .await?;
    let (status, headers, text) = export(&app, &cookie, "?table=weeks&weeks=4", "fr").await?;
    assert_eq!((status, text.as_str()), (StatusCode::INTERNAL_SERVER_ERROR, ""));
    assert_eq!(headers.get(header::CONTENT_DISPOSITION), None);
    Ok(())
}

/// Des comptes illisibles se disent en panne, à l'écran comme au fichier : jamais une réponse vide qui passe pour bonne.
#[tokio::test]
async fn ac_p5_t8_figures_say_when_they_cannot_be_read() -> R {
    let (pool, _db) = running().await?;
    let app = in_service(&pool).await?;
    let cookie = signed_in(&pool).await?;
    sqlx::query("ALTER TABLE bot_stats_daily RENAME TO ailleurs").execute(&pool).await?;
    let (status, _, text) = export(&app, &cookie, "?table=weeks&weeks=4", "fr").await?;
    assert_eq!((status, text.as_str()), (StatusCode::INTERNAL_SERVER_ERROR, ""));
    assert_eq!(exports_audited(&pool).await?, []);
    let page = Request::get("/bot/figures?weeks=4").header(header::COOKIE, &cookie).body(Body::empty())?;
    assert_eq!(app.oneshot(page).await?.status(), StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}

/// Un nom qu'un tableur lirait comme une formule reste du texte, et un compteur au plafond se dit douteux.
#[tokio::test]
async fn ac_p5_t8_figures_export_is_safe_in_a_spreadsheet() -> R {
    let plan = plan()?;
    let flows = plan.graph().flows().iter().cloned();
    let named = |flow: Flow| R::Ok(Flow { name: domain::bot::Label::parse("=1+1")?, ..flow });
    let plan = GraphDraft::new(Graph::new(flows.map(named).collect::<R<_>>()?)?, 0, 4, 2)?;
    let (pool, _db) = running_with(&plan).await?;
    let app = in_service(&pool).await?;
    let cookie = signed_in(&pool).await?;
    counters(&pool, 1, &[("shown", limits::BOT_COUNT_DAY_MAX)]).await?;
    let (_, _, csv) = export(&app, &cookie, "?table=screens&weeks=4", "fr").await?;
    let line = csv.lines().nth(1).ok_or("ligne")?;
    assert!(line.starts_with("\"'=1+1\";") && line.ends_with(";\"douteux\""), "{csv}");
    let (_, _, arabic) = export(&app, &cookie, "?table=screens&weeks=4", "ar").await?;
    assert!(arabic.starts_with("\u{feff}\"المسار\",\"رقم") && !arabic.contains("figures-"), "{arabic}");
    let (_, _, csv) = export(&app, &cookie, "?table=weeks&weeks=4", "fr").await?;
    assert_eq!(csv.lines().filter(|line| line.ends_with(";\"douteux\"")).count(), 1, "{csv}");
    Ok(())
}

/// P5-T8b3 : « À faire » nomme les écrans que beaucoup quittent sans suite et les réponses qui mènent souvent à l'équipe, avec les mêmes
/// masques que la page des chiffres ; il se tait quand rien n'est à regarder, et dit une panne.
#[tokio::test]
async fn ac_p5_t8_todo_names_the_screens_to_look_at() -> R {
    let (pool, _db) = running().await?;
    let app = in_service(&pool).await?;
    let cookie = signed_in(&pool).await?;
    let title = "<h2>Écrans à regarder</h2>";
    let watched = |html: &str| -> R<String> {
        let part = html.split_once(title).ok_or("à regarder")?.1;
        Ok(part.split_once("</ul>").ok_or("liste")?.0.to_owned())
    };
    // Aucune visite encore : rien à dire, et surtout pas qu'un import a eu lieu.
    assert!(!staff(&app, &cookie, "/bot/todo").await?.contains(title));
    // Chacun est quitté moins d'une fois sur cinq.
    counters(&pool, 1, &[("shown", 100), ("next", 90)]).await?;
    assert!(!staff(&app, &cookie, "/bot/todo").await?.contains(title));
    counters(&pool, 8, &[("shown", 100), ("next", 40)]).await?;
    let html = watched(&staff(&app, &cookie, "/bot/todo").await?)?;
    assert!(html.contains("70 visites parties sans suite") && html.contains("Sur quatre semaines"), "{html}");
    assert!(html.contains(r#"<a href="/bot?flow=1#ouvrir-2"><bdi>Boutons : Quel souci ?</bdi></a>"#), "{html}");
    assert!(html.contains(r#"href="/bot/figures?weeks=4""#) && html.matches("<li>").count() == 1, "{html}");
    // 3 passages au formulaire cachent aussi le nombre des départs.
    counters(&pool, 8, &[("team", 3)]).await?;
    let html = watched(&staff(&app, &cookie, "/bot/todo").await?)?;
    assert!(html.contains("Souvent quitté sans suite (nombre masqué)") && !html.contains("67"), "{html}");
    sqlx::query("ALTER TABLE bot_stats_daily RENAME TO away").execute(&pool).await?;
    let html = staff(&app, &cookie, "/bot/todo").await?;
    assert!(html.contains("<h2>Signalements</h2>") && html.contains("Les chiffres ne répondent pas"), "{html}");
    Ok(())
}

/// Une demande d'écriture de l'équipe : son code et où elle mène.
async fn send(app: &Router, cookie: &str, uri: &str, form: &str) -> R<(StatusCode, String, String)> {
    let request = Request::get("/login").header(header::COOKIE, cookie).header("x-waqf-client-ip", "192.0.2.7");
    let res = app.clone().oneshot(request.body(Body::empty())?).await?;
    let seed = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let seed = seed.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 20).await?.to_vec())?;
    let token = html.split_once(r#"<meta name="csrf-token" content=""#).ok_or("pas de jeton")?.1;
    let request = Request::post(uri)
        .header(header::COOKIE, format!("{seed}; {cookie}"))
        .header("HX-CSRF", token.split('"').next().ok_or("jeton mal formé")?)
        .header(header::ORIGIN, "https://support.example.org")
        .header(header::ACCEPT_LANGUAGE, "fr")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header("x-waqf-client-ip", "192.0.2.7");
    let res = app.clone().oneshot(request.body(Body::from(form.to_owned()))?).await?;
    let to = res.headers().get("hx-redirect").and_then(|to| to.to_str().ok()).unwrap_or_default().to_owned();
    Ok((res.status(), to, String::from_utf8(to_bytes(res.into_body(), 1 << 20).await?.to_vec())?))
}

/// P5-T8b3b : la revue se dit faite par qui modifie le bot, se rappelle en retard jusque dans l'éditeur, et suit l'intervalle de
/// l'organisation, jusqu'à « jamais ».
#[tokio::test]
async fn ac_p5_t8_monthly_review_of_the_bot() -> R {
    let (pool, _db) = running().await?;
    let app = in_service(&pool).await?;
    let cookie = signed_in(&pool).await?;
    let part = |html: &str| html.split_once("<h2 id=\"revue\">").map(|(_, part)| part.to_owned());
    sqlx::query("UPDATE agents SET role = 'agent'").execute(&pool).await?;
    let html = part(&staff(&app, &cookie, "/bot/todo").await?).ok_or("revue")?;
    assert!(html.contains("n’a encore été faite") && !html.contains("Revue faite"), "un agent lit : {html}");
    assert_eq!(send(&app, &cookie, "/bot/todo/review", "").await?.0, StatusCode::NOT_FOUND);
    sqlx::query("UPDATE agents SET role = 'admin'").execute(&pool).await?;
    // Jamais faite : comptée depuis la première mise en ligne, trois semaines plus tôt au moins.
    sqlx::query("UPDATE service_settings SET bot_review_days = 7").execute(&pool).await?;
    let html = staff(&app, &cookie, "/bot/todo").await?;
    assert!(html.contains(">Revue faite</button>") && html.contains("Plus de 14 jours de retard"), "{html}");
    assert!(staff(&app, &cookie, "/bot").await?.contains("Revue du bot : Plus de 14 jours"));
    sqlx::query("UPDATE service_settings SET bot_review_days = NULL").execute(&pool).await?;
    let (status, to, _) = send(&app, &cookie, "/bot/todo/review", "").await?;
    assert_eq!((status, to.as_str()), (StatusCode::OK, "/bot/todo?reviewed=1"));
    assert!(
        staff(&app, &cookie, &to)
            .await?
            .contains("role=\"status\" tabindex=\"-1\" autofocus>Revue du bot enregistrée.")
    );
    let html = part(&staff(&app, &cookie, "/bot/todo").await?).ok_or("revue")?;
    assert!(
        html.contains("La prochaine revue est à faire à partir du") && html.contains("Dernière revue le"),
        "{html}"
    );
    for (days, said) in [(31, ""), (38, "Plus de 7 jours de retard"), (45, "Plus de 14 jours de retard")] {
        sqlx::query("UPDATE bot_reviews SET reviewed_at = now() - $1 * interval '1 day'")
            .bind(days)
            .execute(&pool)
            .await?;
        let html = part(&staff(&app, &cookie, "/bot/todo").await?).ok_or("revue")?;
        assert!(html.contains("La revue est à faire depuis le") && html.contains(said), "{days} : {html}");
        let editor = staff(&app, &cookie, "/bot").await?;
        assert_eq!(html.contains("class=\"mark\""), !said.is_empty(), "{days} : {html}");
        assert_eq!(editor.contains("Revue du bot : Plus de"), !said.is_empty(), "{days}");
        assert!(editor.contains(said));
    }
    // L'intervalle est un réglage ; vide : jamais.
    let set = "/admin/settings/bot-review";
    for wrong in ["6", "367", "x"] {
        let (status, _, html) = send(&app, &cookie, set, &format!("bot_review_days={wrong}")).await?;
        assert!(
            status == StatusCode::UNPROCESSABLE_ENTITY && html.contains("Revoir le bot tous les"),
            "{wrong} : {html}"
        );
        assert!(html.contains(&format!("value=\"{wrong}\"")), "la saisie reste à corriger : {html}");
    }
    assert_eq!(send(&app, &cookie, set, "bot_review_days=90").await?.0, StatusCode::OK);
    let html = part(&staff(&app, &cookie, "/bot/todo").await?).ok_or("revue")?;
    assert!(html.contains("La prochaine revue"), "{html}");
    assert!(staff(&app, &cookie, "/admin").await?.contains("90 jours"));
    assert_eq!(send(&app, &cookie, set, "bot_review_days=").await?.0, StatusCode::OK);
    assert_eq!(part(&staff(&app, &cookie, "/bot/todo").await?), None);
    sqlx::query("UPDATE agents SET role = 'agent'").execute(&pool).await?;
    assert_eq!(send(&app, &cookie, set, "bot_review_days=30").await?.0, StatusCode::NOT_FOUND);
    Ok(())
}

/// Une demande venue du bot il y a `days` jours ; `tagged` : le bot lui a posé une étiquette.
async fn came(pool: &PgPool, days: i32, from: &str, said: &str, tagged: bool) -> R {
    sqlx::query(
        "WITH p AS (INSERT INTO contacts DEFAULT VALUES RETURNING id),
              c AS (INSERT INTO conversations (contact_id, channel, status, status_since, created_at, bot_version, bot_from)
                    SELECT id, 'widget', 'open', now(), now() - $1 * interval '1 day', 1, $2 FROM p RETURNING id, contact_id),
              m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                    SELECT id, 'inbound', contact_id, $3 FROM c),
              opened AS (INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
                         SELECT id, 'ConversationOpened', '{}', 'system', now() FROM c)
         INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
         SELECT id, 'Tagged', '{}', 'system', now() FROM c WHERE $4",
    )
    .bind(days)
    .bind(from)
    .bind(said)
    .bind(tagged)
    .execute(pool)
    .await?;
    Ok(())
}

/// Un parcours où un choix mène à une réponse de la bibliothèque, un autre droit à l'équipe.
fn answering() -> R<GraphDraft> {
    let fr = [Locale::parse("fr")?];
    let to = |n| BlockId::new(n).map(Some);
    let tap = |text, next| R::Ok(Button { label: testkit::bot::label(&fr, text)?, next });
    let buttons = vec![tap("Connexion", to(3)?)?, tap("Autre demande", to(4)?)?];
    testkit::bot::single_flow(vec![
        BlockKind::Start { next: to(2)? },
        BlockKind::Buttons { text: testkit::bot::message(&fr, "Quel souci ?")?, buttons },
        BlockKind::Answer(domain::ResponseId::parse(ANSWER)?),
        BlockKind::Team,
    ])
}

/// Le morceau de page de l'endroit `block`.
fn gap(html: &str, block: u32) -> Option<&str> {
    let mut parts = html.split("<li><div>");
    parts
        .find(|part| part.contains(&format!("#ouvrir-{block}\"")))
        .and_then(|part| part.split_once("</ul></li>"))
        .map(|p| p.0)
}

/// P6-T8, AC-AI-2 : les demandes que le bot aurait pu régler, par écran, le plus grand nombre d'abord, avec les messages et le
/// chemin ; celles qui voulaient l'équipe, ou que le bot lui réserve, sont comptées à part.
#[tokio::test]
async fn ac_p6_t8_uncovered_topics_screen() -> R {
    let (pool, _db) = running_with(&answering()?).await?;
    let app = in_service(&pool).await?;
    let cookie = signed_in(&pool).await?;
    let html = staff(&app, &cookie, "/bot/uncovered").await?;
    assert!(html.contains("Rien à signaler") && !html.contains("Ce qui n’est pas compté"), "{html}");
    for (days, from, said, tagged) in [
        (1, "1.2.0.d", "Une <b>mosquée</b> absente", false),
        (2, "1.4.0.b", "Un prêt de tapis", false),
        (3, "1.4.0.b", "Une autre idée", false),
        (4, "1.4.0.b", "Reçu fiscal", true),
        (5, "1.3.0.w", "Le lien ne marche pas", false),
        (6, "1.2.0.w", "Je veux quelqu'un", false),
        (7, "1.3.0.s", "Merci encore", false),
        (8, "1.9.0.d", "Écran disparu", false),
        (30, "1.2.0.d", "Il y a un mois", false),
    ] {
        came(&pool, days, from, said, tagged).await?;
    }
    let html = staff(&app, &cookie, "/bot/uncovered").await?;
    let [unknown, team, answer] = [2, 4, 3].map(|block| gap(&html, block).unwrap_or_default());
    assert!(
        unknown.contains("<b>1 demande.</b> « Je ne sais pas »") && unknown.contains("ajoutez-lui un choix"),
        "{html}"
    );
    assert!(unknown.contains("Une &#60;b&#62;mosquée&#60;/b&#62; absente"), "{unknown}");
    assert!(
        unknown.contains(r#"href="/bot?version=live&#38;flow=1#ouvrir-2"><bdi>Boutons : Quel souci ?</bdi>"#),
        "{unknown}"
    );
    assert!(
        unknown.contains(r#"<bdi lang="fr">Je ne sais pas</bdi>"#) && !unknown.contains("/responses/"),
        "{unknown}"
    );
    assert!(
        team.contains("<b>2 demandes.</b> Le bot a passé ces demandes") && team.contains("Classer la demande"),
        "{html}"
    );
    assert!(team.contains(r#"<bdi lang="fr">Autre demande</bdi>"#) && !team.contains("Reçu fiscal"), "{team}");
    let (first, second) = (team.find("Un prêt de tapis"), team.find("Une autre idée"));
    assert!(first.is_some() && first < second, "la dernière d'abord : {team}");
    assert!(
        answer.contains("<b>1 demande.</b> Le visiteur a écrit juste après")
            && answer.contains("Le lien ne marche pas"),
        "{html}"
    );
    assert!(answer.contains(&format!("href=\"/responses/{ANSWER}\"")), "{answer}");
    assert_eq!(html.matches("<li><div>").count(), 3);
    assert!(html.find("#ouvrir-4\"") < html.find("#ouvrir-2\""), "le plus grand nombre d'abord : {html}");
    let numbers: Vec<i64> =
        sqlx::query_scalar("SELECT number FROM conversations ORDER BY number LIMIT 1").fetch_all(&pool).await?;
    let link = format!("<a href=\"/c/WS-{}\">", numbers.first().ok_or("numéro")?);
    assert!(unknown.contains(&link), "{link} {unknown}");
    for said in ["préféré écrire à l’équipe : 2", "confiées à l’équipe : 1", "que le bot n’a plus : 1"] {
        assert!(html.contains(said), "{said} {html}");
    }
    for apart in ["Je veux quelqu", "Merci encore", "Écran disparu", "Il y a un mois", "Autres écrans concernés"] {
        assert!(!html.contains(apart), "{apart} {html}");
    }
    assert!(html.contains(r#"?weeks=4" class="ici" aria-current="true""#), "{html}");
    let long = staff(&app, &cookie, "/bot/uncovered?weeks=13").await?;
    assert!(
        long.contains("Il y a un mois") && long.contains(r#"?weeks=13" class="ici" aria-current="true""#),
        "{long}"
    );
    for from in ["/bot", "/bot/todo"] {
        assert!(staff(&app, &cookie, from).await?.contains(r#"<a href="/bot/uncovered">"#), "{from}");
    }
    Ok(())
}

/// Un écran ne compte qu'une fois, qu'on y arrive étiqueté ou non : ses demandes s'additionnent avant le tri, les dernières restent. Une
/// étiquette du chemin, archivée depuis, dit encore que l'équipe attend ce sujet. Sans chemin en ligne, rien n'est inventé.
#[tokio::test]
async fn ac_p6_t8_uncovered_topics_add_up_by_screen() -> R {
    let fr = [Locale::parse("fr")?];
    let to = |n| BlockId::new(n).map(Some);
    let tap = |text, next| R::Ok(Button { label: testkit::bot::label(&fr, text)?, next });
    let tag = Filing::Tag(domain::TagId::parse(TAG)?);
    let graph = testkit::bot::single_flow(vec![
        BlockKind::Start { next: to(2)? },
        BlockKind::Buttons {
            text: testkit::bot::message(&fr, "Quel souci ?")?,
            buttons: vec![tap("Reçu", to(3)?)?, tap("Autre", to(5)?)?],
        },
        BlockKind::Mark { set: tag, next: to(4)? },
        BlockKind::Team,
        BlockKind::Team,
    ])?;
    let (pool, _db) = running_with(&graph).await?;
    let app = in_service(&pool).await?;
    let cookie = signed_in(&pool).await?;
    for (days, from, said, tagged) in [
        (6, "1.2.0.d", "Six", false),
        (5, "1.2.0.d", "Cinq", true),
        (4, "1.2.0.d", "Quatre", false),
        (3, "1.2.0.d", "Trois", true),
        (1, "1.5.0.b", "Autre un", false),
        (2, "1.5.0.b", "Autre deux", false),
        (3, "1.5.0.b", "Autre trois", false),
        (1, "1.4.0.b", "Sans étiquette", false),
        (1, "1.2.9.d", "Autre appel", false),
    ] {
        came(&pool, days, from, said, tagged).await?;
    }
    let html = staff(&app, &cookie, "/bot/uncovered").await?;
    assert_eq!(html.matches("<li><div>").count(), 2, "{html}");
    let menu = gap(&html, 2).unwrap_or_default();
    assert!(menu.contains("<b>5 demandes.</b>"), "{menu}");
    let places = ["Autre appel", "Trois", "Quatre"].map(|said| menu.find(said));
    assert!(places.iter().all(Option::is_some) && places.is_sorted(), "les dernières d'abord : {menu}");
    assert!(!menu.contains("Cinq") && !menu.contains("Six"), "{menu}");
    assert!(html.find("#ouvrir-2\"") < html.find("#ouvrir-5\""), "{html}");
    assert!(html.contains("confiées à l’équipe : 1") && !html.contains("Sans étiquette"), "{html}");
    Ok(())
}

/// Au plus `BOT_GAPS_MAX` endroits ; les autres sont comptés.
#[tokio::test]
async fn ac_p6_t8_uncovered_topics_are_bounded() -> R {
    let fr = [Locale::parse("fr")?];
    let screens = u32::try_from(limits::BOT_GAPS_MAX)? + 1;
    // Des écrans côte à côte, sous trois menus : un chemin reste court.
    let menus = screens.div_ceil(9);
    let mut blocks = vec![BlockKind::Start { next: Some(BlockId::new(2)?) }];
    let menu = |text: String, next: std::ops::Range<u32>| {
        let tap =
            |n| R::Ok(Button { label: testkit::bot::label(&fr, &format!("Choix {n}"))?, next: Some(BlockId::new(n)?) });
        R::Ok(BlockKind::Buttons {
            text: testkit::bot::message(&fr, &text)?,
            buttons: next.map(tap).collect::<R<_>>()?,
        })
    };
    blocks.push(menu("Accueil".to_owned(), 3..3 + menus)?);
    let (first, team) = (3 + menus, 3 + menus + screens);
    for n in 0..menus {
        let start = first + n * 7;
        blocks.push(menu(format!("Menu {n}"), start..(start + 7).min(team))?);
    }
    for n in first..team {
        blocks.push(menu(format!("Écran {n}"), team..team + 2)?);
    }
    blocks.extend([BlockKind::Team, BlockKind::Team]);
    let (pool, _db) = running_with(&testkit::bot::single_flow(blocks)?).await?;
    let app = in_service(&pool).await?;
    let cookie = signed_in(&pool).await?;
    for n in first..team {
        came(&pool, 1, &format!("1.{n}.0.d"), "Bonjour", false).await?;
    }
    let html = staff(&app, &cookie, "/bot/uncovered").await?;
    assert_eq!(html.matches("<li><div>").count(), limits::BOT_GAPS_MAX);
    assert!(html.contains("non affichés : 1<"), "{html}");
    Ok(())
}

/// Des messages s'y lisent : page réservée à qui suit le bot. Sans lecteur du journal, ou sans version, elle dit pourquoi elle est
/// vide ; une panne n'est pas « rien à signaler ».
#[tokio::test]
async fn ac_p6_t8_uncovered_topics_need_the_right_and_say_what_is_missing() -> R {
    let (pool, _db) = running().await?;
    let cookie = signed_in(&pool).await?;
    came(&pool, 1, "1.2.0.d", "Bonjour", false).await?;
    let html = staff(&app(&pool, None)?, &cookie, "/bot/uncovered").await?;
    assert!(html.contains("<p>Les chiffres ne sont pas disponibles") && !html.contains("Rien à signaler"), "{html}");
    let app = in_service(&pool).await?;
    let status = async |uri: &str| {
        let request = Request::get(uri).header(header::COOKIE, &cookie).header("x-waqf-client-ip", "192.0.2.7");
        R::Ok(app.clone().oneshot(request.body(Body::empty())?).await?.status())
    };
    assert_eq!(status("/bot/uncovered").await?, StatusCode::OK);
    counters(&pool, 1, &[("shown", 60)]).await?;
    let link = r#"href="/bot/uncovered?weeks=13""#;
    assert!(staff(&app, &cookie, "/bot/figures").await?.contains(link));
    sqlx::query("UPDATE agents SET role = 'viewer'").execute(&pool).await?;
    assert_eq!(status("/bot/uncovered").await?, StatusCode::NOT_FOUND);
    assert!(!staff(&app, &cookie, "/bot/figures").await?.contains(link), "un observateur n'y va pas");
    sqlx::query("UPDATE agents SET role = 'agent'").execute(&pool).await?;
    state(&pool, "stopped").await?;
    sqlx::query("UPDATE bot_live SET version = NULL").execute(&pool).await?;
    let html = staff(&app, &cookie, "/bot/uncovered").await?;
    assert!(!html.contains("Rien à signaler") && !html.contains("Bonjour"), "aucune version en ligne : {html}");
    sqlx::query("ALTER TABLE conversation_events RENAME TO away").execute(&pool).await?;
    assert_eq!(status("/bot/uncovered").await?, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}

/// Un bot en marche qui mène à `aide.example.org`, sur un serveur qui le permet.
async fn linking() -> R<(PgPool, testkit::db::TestDb, Router)> {
    let file = serde_json::json!({"format": 3, "responses": [], "flows": [{"id": 1, "name": "Accueil", "kind": "default", "blocks": [
        {"id": 1, "type": "start", "next": 2},
        {"id": 2, "type": "link", "text": {"fr": "Voir l'aide"}, "url": "https://aide.example.org/a", "next": 3},
        {"id": 3, "type": "team"}]}]});
    let links = AllowedLinks::parse(&["aide.example.org/"])?;
    let exchange =
        kb::bot_format::read_graph(file.to_string().as_bytes(), &links, &domain::bot::Label::parse("Essai")?)
            .map_err(|e| format!("{e:?}"))?;
    let (pool, db) = running_in(exchange.draft(), &[Locale::parse("fr")?], &links).await?;
    let options = web::Options { bot: Some(BotSource::Live), reports: Some(pool.clone()), ..web::Options::default() };
    let app = app_linked(&pool, Arc::new(web::SystemClock), true, (options, links))?;
    Ok((pool, db, app))
}

async fn bot_state(pool: &PgPool) -> R<String> {
    Ok(sqlx::query_scalar("SELECT state FROM bot_live").fetch_one(pool).await?)
}

/// P2-T37c : le bot déjà en mémoire relit la liste à chaque visite ; un site ajouté ne change rien, un site retiré l'arrête, même
/// si le contrôle de l'enregistrement n'a pas eu lieu.
#[tokio::test]
async fn ac_p2_t37_removed_link_never_served_again() -> R {
    let (pool, _db, app) = linking().await?;
    assert!(get(&app, BOT).await?.1.contains("https://aide.example.org/a"));
    let set = async |entries: &[&str]| {
        let sql = "UPDATE service_settings SET links_version = links_version + 1, allowed_links = $1";
        sqlx::query(sql).bind(entries).execute(&pool).await
    };
    set(&["aide.example.org/", "autre.example.org/"]).await?;
    assert!(get(&app, BOT).await?.1.contains("https://aide.example.org/a"));
    assert_eq!(bot_state(&pool).await?, "running");
    set(&["autre.example.org/"]).await?;
    assert_form(&app, "site retiré").await?;
    assert_eq!(bot_state(&pool).await?, "stopped");
    Ok(())
}

/// P2-T37c : la page de confirmation annonce l'arrêt du bot ; l'enregistrement l'arrête tout de suite, avec une alerte.
#[tokio::test]
async fn ac_p2_t37_removing_a_link_of_the_bot_is_announced() -> R {
    const TOKEN: [u8; 32] = [7; 32];
    let (pool, _db, app) = linking().await?;
    let cookie = signed_in(&pool).await?;
    sqlx::query("UPDATE agents SET role = 'owner'").execute(&pool).await?;
    let warns = async |links: &str| -> R<bool> {
        let html = staff(&app, &cookie, &format!("/admin/links/confirm?links={links}")).await?;
        Ok(html.contains(r#"id="bot-arrete""#))
    };
    assert!(warns("autre.example.org").await?);
    assert!(!warns("autre.example.org%0Aaide.example.org/a").await?);
    let save = async |version: i64, links: &str| -> R<StatusCode> {
        use store::sessions::{ReauthPurpose, ReauthTokenHash};
        let signed = ReauthTokenHash::of(&TOKEN, ReauthPurpose::SensitiveSettings);
        sqlx::query("UPDATE sessions SET reauth_at = now(), reauth_token_hash = $1")
            .bind(signed.as_bytes().as_slice())
            .execute(&pool)
            .await?;
        let request = Request::get("/login").header(header::COOKIE, &cookie).header("x-waqf-client-ip", "192.0.2.7");
        let res = app.clone().oneshot(request.body(Body::empty())?).await?;
        let seed = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
        let seed = seed.split(';').next().ok_or("cookie vide")?.to_owned();
        let html = String::from_utf8(to_bytes(res.into_body(), 1 << 20).await?.to_vec())?;
        let token = html.split_once(r#"<meta name="csrf-token" content=""#).ok_or("pas de jeton")?.1;
        let request = Request::post("/admin/links/confirm")
            .header(header::COOKIE, format!("{seed}; {cookie}"))
            .header("HX-CSRF", token.split('"').next().ok_or("jeton mal formé")?)
            .header("X-Waqf-Reauth", data_encoding::BASE64URL_NOPAD.encode(&TOKEN))
            .header(header::ORIGIN, "https://support.example.org")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-waqf-client-ip", "192.0.2.7");
        let body = serde_json::json!({"version": version.to_string(), "links": links}).to_string();
        Ok(app.clone().oneshot(request.body(Body::from(body))?).await?.status())
    };
    assert_eq!(save(0, "aide.example.org/ autre.example.org/").await?, StatusCode::NO_CONTENT);
    assert_eq!(bot_state(&pool).await?, "running");
    assert_eq!(save(1, "autre.example.org/").await?, StatusCode::NO_CONTENT);
    assert_eq!(bot_state(&pool).await?, "stopped", "sans attendre une visite");
    let told = "SELECT count(*) FROM outbox WHERE payload->>'template' = 'bot_load_refused'";
    assert_eq!(sqlx::query_scalar::<_, i64>(told).fetch_one(&pool).await?, 1);
    assert!(!warns("").await?, "déjà arrêté");
    // Un bot arrêté n'est pas contrôlé : aucune alerte de plus.
    assert_eq!(save(2, "").await?, StatusCode::NO_CONTENT);
    assert_eq!(sqlx::query_scalar::<_, i64>(told).fetch_one(&pool).await?, 1);
    Ok(())
}

/// P2-T37d : la version en ligne se montre et se cache à l'écran, sans redémarrer ; ce que le serveur impose l'emporte, et une
/// base muette au démarrage n'ouvre rien.
#[tokio::test]
async fn ac_p2_t37_public_bot_follows_the_screen() -> R {
    let (pool, _db) = running().await?;
    let cookie = signed_in(&pool).await?;
    sqlx::query("UPDATE agents SET role = 'admin' WHERE id = $1::uuid").bind(KB).execute(&pool).await?;
    let serve = |bot: Option<BotSource>, held: bool| -> R<Router> {
        let options = web::Options { bot, reports: Some(pool.clone()), ..web::Options::default() };
        let service = store::service_settings::Live::new(domain::service_settings::ServiceSettings::default());
        if held {
            service.hold();
        }
        app_sharing(
            &pool,
            Arc::new(web::SystemClock),
            true,
            (options, AllowedLinks::default()),
            web::Shared { service: Some(service), ..web::Shared::default() },
        )
    };
    let shown = async |app: &Router| -> R<bool> {
        let (status, page) = get(app, BOT).await?;
        // Base muette, le formulaire est fermé lui aussi : rien du tout.
        assert!([StatusCode::OK, StatusCode::SEE_OTHER, StatusCode::NOT_FOUND].contains(&status), "{status}");
        Ok(status == StatusCode::OK && page.contains("Quel souci ?"))
    };
    let (screen, live) = (serve(None, false)?, serve(Some(BotSource::Live), false)?);
    let (off, example) = (serve(Some(BotSource::Off), false)?, serve(Some(BotSource::Example), false)?);
    assert_eq!((shown(&screen).await?, shown(&live).await?), (false, true), "jamais enregistré : le serveur vaut");
    assert!(!shown(&serve(Some(BotSource::Live), true)?).await?, "réglages pas encore lus");
    for (version, state) in [(1, "live"), (2, "off"), (3, "live")] {
        sqlx::query("UPDATE service_settings SET public_bot = $1, public_bot_version = $2")
            .bind(state)
            .bind(version)
            .execute(&pool)
            .await?;
        for app in [&screen, &live, &off, &example] {
            // La page des réglages relit la base, comme le fait chaque copie de l'application.
            staff(app, &cookie, "/admin/public").await?;
        }
        assert_eq!((shown(&screen).await?, shown(&live).await?), (state == "live", state == "live"), "{state}");
        assert!(!shown(&off).await? && !shown(&example).await?, "{state} : le serveur l'emporte");
    }
    // Choisi, mais arrêté : le formulaire.
    self::state(&pool, "stopped").await?;
    assert!(!shown(&screen).await?);
    Ok(())
}

/// P2-T37d : caché à l'écran, le bot ne laisse rien derrière lui (images, entrée de l'accueil, page dite par le bouton,
/// chiffres) ; montré de nouveau, tout revient. Sans le lecteur du journal, rien non plus.
#[tokio::test]
async fn ac_p2_t37_hidden_bot_leaves_nothing_public() -> R {
    let shows = testkit::bot::image(&[Locale::parse("fr")?], IMAGE, "Écran d'accueil", 3)?;
    let start = BlockKind::Start { next: Some(BlockId::new(2)?) };
    let (pool, _db) = running_with(&testkit::bot::single_flow(vec![start, shows, BlockKind::Team])?).await?;
    let cookie = signed_in(&pool).await?;
    sqlx::query("UPDATE agents SET role = 'admin' WHERE id = $1::uuid").bind(KB).execute(&pool).await?;
    let mark: String =
        sqlx::query_scalar("SELECT left(encode(record_digest, 'hex'), 16) FROM bot_versions").fetch_one(&pool).await?;
    let event =
        serde_json::json!({ "version": mark, "lang": "fr", "channel": "site", "events": ["3.shown"] }).to_string();
    let clock = Arc::new(FakeClock::new(now()?));
    let serve = |reports: Option<PgPool>| {
        let options = web::Options { bot: None, reports, ..web::Options::default() };
        app_serving(&pool, clock.clone(), true, options)
    };
    let (app, blind) = (serve(Some(pool.clone()))?, serve(None)?);
    let count = async || -> R<i64> {
        Ok(sqlx::query_scalar("SELECT coalesce(sum(count), 0)::bigint FROM bot_stats_daily").fetch_one(&pool).await?)
    };
    for (version, chosen) in [(1, "off"), (2, "live"), (3, "off")] {
        let set = "UPDATE service_settings SET public_bot = $1, public_bot_version = $2";
        sqlx::query(set).bind(chosen).bind(version).execute(&pool).await?;
        clock.advance(limits::HELP_LISTS_KEPT)?;
        for (app, reader) in [(&app, true), (&blind, false)] {
            staff(app, &cookie, "/admin/public").await?;
            let open = chosen == "live" && reader;
            let case = format!("{chosen}, lecteur : {reader}");
            // Le corps d'une image ne se finit que lu morceau par morceau : son statut suffit.
            let image = Request::get(format!("/media/{IMAGE}")).header("x-waqf-client-ip", "192.0.2.7");
            assert_eq!(
                app.clone().oneshot(image.body(Body::empty())?).await?.status() == StatusCode::OK,
                open,
                "{case}"
            );
            assert_eq!(get(app, "/w/v1/home?lang=fr").await?.1.contains("/w/v1/bot"), open, "{case}");
            let (_, button) = get(app, "/w/v1/button.js").await?;
            assert_eq!(button.contains("const saysPage = true;"), open, "{case}");
            let before = count().await?;
            tell(app, event.clone(), OURS, "192.0.2.7").await?;
            assert_eq!(count().await? - before, i64::from(open), "{case}");
        }
    }
    Ok(())
}
