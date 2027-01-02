//! Règles du bot vues du public (AC-BOT-1, AC-BOT-3, AC-BOT-6, BOT §1), de bout en bout : un geste de l'équipe fait depuis
//! l'écran, puis la page que le visiteur ouvre. Textes inventés ; rien ici ne dépend de la mise en page.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use data_encoding::BASE64URL_NOPAD;
use domain::authz::can_edit_bot;
use domain::bot::graph::{BlockId, BlockKind, Button, GraphDraft};
use domain::contact_form::DisposableDomains;
use domain::proof_of_work::Difficulty;
use domain::response::AllowedLinks;
use domain::{AgentId, BotOpId, EmailAddress, Locale, ResponseId, Role, Timestamp};
use sqlx::PgPool;
use store::bot_review::{self, ContentDigest};
use store::sessions::{ReauthPurpose, ReauthTokenHash};
use store::{bot, bot_live, sessions};
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{BotSource, ContactForm, CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const BOT: &str = "/w/v1/bot";
const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_205_600_000_000;
const TOKEN: [u8; 32] = [9; 32];
const ANSWER: &str = "0190a8f0-0000-7000-8000-0000000000c1";

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

/// `reports` : le lecteur du journal d'audit, sans lequel aucune version ne se montre.
fn app(pool: &PgPool, bot: BotSource, reports: Option<PgPool>) -> R<Router> {
    let origin = PublicOrigin::parse(ORIGIN)?;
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
    let from = EmailAddress::parse("aide@example.org")?;
    let desk =
        ContactForm::new(ContactForm::origins(&[])?, DisposableDomains::default(), Difficulty::default(), from, None);
    let clock = Arc::new(FakeClock::new(now()?));
    Ok(web::router_with_bot(settings, pool.clone(), clock, Some(desk), (bot, reports))?)
}

/// Le site en service : la version en marche, contrôlée.
fn live(pool: &PgPool) -> R<Router> {
    app(pool, BotSource::Live, Some(pool.clone()))
}

async fn get(app: &Router, uri: &str, cookie: &str) -> R<(StatusCode, String)> {
    let req = Request::get(uri)
        .header(header::ACCEPT_LANGUAGE, "fr")
        .header(header::COOKIE, cookie)
        .header("x-waqf-client-ip", "192.0.2.7");
    let (parts, body) = app.clone().oneshot(req.body(Body::empty())?).await?.into_parts();
    let text = String::from_utf8(to_bytes(body, 1 << 22).await?.to_vec())?;
    let to = parts.headers.get(header::LOCATION).map(|to| to.to_str().map(str::to_owned)).transpose()?;
    Ok((parts.status, to.unwrap_or(text)))
}

/// Ce que trouve un visiteur ; `None` : le formulaire de contact à la place du bot.
async fn visitor(app: &Router) -> R<Option<String>> {
    match get(app, BOT, "").await? {
        (StatusCode::OK, page) => Ok(Some(page)),
        (StatusCode::SEE_OTHER, to) if to.starts_with("/w/v1/form") => Ok(None),
        other => Err(format!("{other:?}").into()),
    }
}

/// Un administrateur au compte ancien, et sa session.
struct Admin {
    id: AgentId,
    cookie: String,
    session: Vec<u8>,
}

impl Admin {
    async fn new(pool: &PgPool, name: &str) -> R<Self> {
        let id: String = sqlx::query_scalar(
            "INSERT INTO agents (email, display_name, role, security_changed_at)
             VALUES ($1 || '@example.org', $1, 'admin', to_timestamp(0)) RETURNING id::text",
        )
        .bind(name)
        .fetch_one(pool)
        .await?;
        let id = AgentId::parse(&id)?;
        let (token, hash) = web::session::new_session_token()?;
        let mut tx = pool.begin().await?;
        sessions::create(&mut tx, &hash, id, now()?).await?;
        tx.commit().await?;
        Ok(Self { id, cookie: format!("__Host-sid={}", token.as_str()), session: hash.as_bytes().to_vec() })
    }

    /// Un geste fait depuis l'écran ; `signed` : la clé d'accès vient de signer pour ce geste.
    async fn post(&self, app: &Router, pool: &PgPool, path: &str, body: String, signed: Option<ReauthPurpose>) -> R {
        if let Some(purpose) = signed {
            let token = ReauthTokenHash::of(&TOKEN, purpose);
            testkit::bot::signed(pool, &self.id.to_string(), &self.session, token.as_bytes(), NOW).await?;
        }
        let login = Request::get("/login").header(header::COOKIE, &self.cookie).body(Body::empty())?;
        let res = app.clone().oneshot(login).await?;
        let cookie = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
        let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
        let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
        let csrf = between(&html, r#"<meta name="csrf-token" content=""#, "\"")?;
        let mut req = Request::post(path)
            .header(header::COOKIE, format!("{cookie}; {}", self.cookie))
            .header("HX-CSRF", csrf)
            .header(header::ORIGIN, ORIGIN)
            .header(header::CONTENT_TYPE, "application/json");
        if signed.is_some() {
            req = req.header("X-Waqf-Reauth", BASE64URL_NOPAD.encode(&TOKEN));
        }
        let res = app.clone().oneshot(req.body(Body::from(body))?).await?;
        assert_eq!(res.status(), StatusCode::NO_CONTENT, "{path} : {:?}", res.headers().get("X-Waqf-Refused"));
        Ok(())
    }

    /// Relit les changements en attente, puis les met en ligne.
    async fn publish(&self, app: &Router, pool: &PgPool, op: u8) -> R {
        let (_, html) = get(app, "/bot/review", &self.cookie).await?;
        let field = |name| between(&html, &format!(r#"name="{name}" value=""#), "\"");
        let (content, revision, languages) = (field("content")?, field("revision")?, field("languages")?);
        let body = format!(
            r#"{{"op":"0193b5f0-0000-7000-8000-0000000001{op:02x}","content":"{content}","revision":"{revision}","languages":"{languages}","note":"Relu."}}"#
        );
        let purpose = ReauthPurpose::BotPublish(ContentDigest::parse_hex(content)?);
        self.post(app, pool, "/bot/publish", body, Some(purpose)).await
    }

    /// Revient à la version `target`.
    async fn back(&self, app: &Router, pool: &PgPool, target: u8, op: u8) -> R {
        let (_, html) = get(app, &format!("/bot/history/{target}/back"), &self.cookie).await?;
        let field = |name| between(&html, &format!(r#"name="{name}" value=""#), "\"");
        let (live, content) = (field("live")?, field("content")?);
        let body = format!(
            r#"{{"op":"0193b5f0-0000-7000-8000-0000000002{op:02x}","target":"{target}","live":"{live}","content":"{content}","note":"Retour."}}"#
        );
        let purpose = ReauthPurpose::BotRollback(ContentDigest::parse_hex(content)?);
        self.post(app, pool, "/bot/rollback", body, Some(purpose)).await
    }
}

fn between<'a>(html: &'a str, before: &str, after: &str) -> R<&'a str> {
    let rest = html.split_once(before).ok_or_else(|| format!("{before} absent"))?.1;
    Ok(rest.split_once(after).ok_or_else(|| format!("{after} absent"))?.0)
}

fn op(n: u32) -> R<BotOpId> {
    Ok(BotOpId::parse(&format!("0193b5f0-0000-7000-8000-{n:012}"))?)
}

/// Une question, dont un bouton mène à la réponse `ANSWER` et l'autre à l'équipe.
fn plan() -> R<GraphDraft> {
    let fr = [Locale::parse("fr")?];
    let to = |n| BlockId::new(n).map(Some);
    let tap = |text, next| R::Ok(Button { label: testkit::bot::label(&fr, text)?, next });
    testkit::bot::single_flow(vec![
        BlockKind::Start { next: to(2)? },
        BlockKind::Buttons {
            text: testkit::bot::message(&fr, "Quel souci ?")?,
            buttons: vec![tap("Connexion", to(3)?)?, tap("Autre", to(4)?)?],
        },
        BlockKind::Answer(ResponseId::parse(ANSWER)?),
        BlockKind::Team,
    ])
}

async fn revised(pool: &PgPool, author: &Admin, revision: i32, body: &str) -> R {
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, author_id, created_at)
         VALUES ($1::uuid, 'fr', $2, $3, '[]', $4::uuid, now())",
    )
    .bind(ANSWER)
    .bind(revision)
    .bind(body)
    .bind(author.id.to_string())
    .execute(pool)
    .await?;
    Ok(())
}

/// La première version, en français, en marche.
async fn running(pool: &PgPool) -> R<Admin> {
    let admin = Admin::new(pool, "amina").await?;
    sqlx::query(
        "INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at)
         VALUES ($1::uuid, 'Accès', 'public', $2::uuid, now(), now())",
    )
    .bind(ANSWER)
    .bind(admin.id.to_string())
    .execute(pool)
    .await?;
    revised(pool, &admin, 1, "Texte en ligne.").await?;
    let (fr, links) = ([Locale::parse("fr")?], AllowedLinks::default());
    let mut conn = pool.acquire().await?;
    let editor = can_edit_bot(&testkit::active_principal(admin.id, Role::Admin)?)?;
    bot::start(&mut conn, &editor, op(1)?, &plan()?, now()?).await?;
    let seen = bot_review::review(&mut conn, &fr, &links).await?.digest.ok_or("pas prêt")?;
    bot_review::first_version(&mut conn, &fr, &seen, &links, now()?).await?;
    bot_live::check_instance(&mut conn, now()?).await?;
    sqlx::query("UPDATE bot_live SET state = 'running'").execute(&mut *conn).await?;
    Ok(admin)
}

/// Un geste de l'éditeur : le premier bouton change de texte.
async fn reword(pool: &PgPool, admin: &Admin, n: u32, text: &str) -> R {
    let editor = can_edit_bot(&testkit::active_principal(admin.id, Role::Admin)?)?;
    let change = testkit::bot::relabel(&plan()?, 2, 0, text)?;
    let revision: i64 = sqlx::query_scalar("SELECT revision FROM bot_draft").fetch_one(pool).await?;
    bot::apply(&mut *pool.acquire().await?, &editor, op(n)?, u64::try_from(revision)?, change, now()?).await?;
    Ok(())
}

/// AC-BOT-1 : « Écrire à l'équipe » est sur chaque écran servi, dans la langue de la page, et mène au formulaire. Le bot
/// d'exemple a des questions, des thèmes, des réponses, l'écran « C'est réglé » et l'équipe.
#[tokio::test]
async fn ac_p5_t4_every_served_screen_offers_the_team() -> R {
    let nowhere = sqlx::postgres::PgPoolOptions::new().acquire_timeout(std::time::Duration::from_millis(50));
    let nowhere = nowhere.connect_lazy("postgres://inutilisee@127.0.0.1:1/aucune")?;
    let app = app(&nowhere, BotSource::Example, None)?;
    for (lang, team, restart) in [
        ("fr", "Écrire à l’équipe", "Retour au début"),
        ("ar", "راسلوا الفريق", "العودة إلى البداية"),
        ("en", "Write to the team", "Back to the start"),
    ] {
        let (status, html) = get(&app, &format!("{BOT}?lang={lang}"), "").await?;
        assert_eq!(status, StatusCode::OK);
        let mut seen = 0;
        for section in html.split("<section ").skip(1) {
            let section = section.split("</section>").next().ok_or("écran")?;
            let id = between(section, " id=\"", "\"")?;
            if id.strip_prefix('e').is_none_or(|rank| rank.parse::<usize>().is_err()) {
                continue;
            }
            seen += 1;
            let links: Vec<(&str, &str)> = section
                .split("<a ")
                .skip(1)
                .filter_map(|link| {
                    let (attributes, rest) = link.split_once('>')?;
                    Some((attributes, rest.split_once("</a>")?.0))
                })
                .collect();
            let leads = |to: &str, said: &str| {
                links.iter().any(|(attributes, text)| attributes.contains(&format!("href=\"{to}\"")) && *text == said)
            };
            assert!(leads("#ecrire", team), "{lang}, {id} : {section}");
            assert_eq!(leads("#e0", restart), id != "e0", "{lang}, {id} : {section}");
        }
        assert!(seen >= 14, "{lang} : {seen} écrans");
        assert!(html.contains(r#"id="ecrire""#), "{lang}");
    }
    Ok(())
}

/// AC-BOT-6 : la session d'un administrateur, vraie et ouverte, ne change rien aux pages publiques, même avec des changements en
/// attente.
#[tokio::test]
async fn ac_p5_t4_public_page_same_for_an_open_session() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = running(&pool).await?;
    reword(&pool, &admin, 2, "Pas encore relu").await?;
    let app = live(&pool)?;
    let (_, editor) = get(&app, "/bot", &admin.cookie).await?;
    assert!(editor.contains("Pas encore relu"), "la session est bien ouverte : {editor}");
    for uri in [BOT, "/w/v1/home?lang=fr", "/w/v1/form?lang=fr"] {
        let (status, unknown) = get(&app, uri, "").await?;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(!unknown.contains("Pas encore relu"), "{uri}");
        let (status, known) = get(&app, uri, &admin.cookie).await?;
        assert!(status == StatusCode::OK && unknown == known, "{uri} : même page pour tous");
    }
    Ok(())
}

/// AC-BOT-3 : une réponse réécrite puis archivée dans la bibliothèque ne change pas ce que lit le public, que la version soit déjà
/// en mémoire ou qu'elle se charge après ; la mise en ligne, elle, montre le nouveau texte.
#[tokio::test]
async fn ac_p5_t3_response_edit_not_live_until_published() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = running(&pool).await?;
    let app = live(&pool)?;
    let before = visitor(&app).await?.ok_or("bot absent")?;
    assert!(before.contains("Texte en ligne."), "{before}");
    revised(&pool, &admin, 2, "Texte corrigé.").await?;
    for (archived, why) in [(false, "réécrite"), (true, "archivée")] {
        sqlx::query("UPDATE responses SET archived_at = CASE WHEN $1 THEN now() END")
            .bind(archived)
            .execute(&pool)
            .await?;
        for app in [&app, &live(&pool)?] {
            assert_eq!(visitor(app).await?.as_ref(), Some(&before), "{why}");
        }
    }
    sqlx::query("UPDATE responses SET archived_at = NULL").execute(&pool).await?;
    admin.publish(&app, &pool, 1).await?;
    let after = visitor(&app).await?.ok_or("bot absent")?;
    assert!(after.contains("Texte corrigé.") && !after.contains("Texte en ligne."), "{after}");
    Ok(())
}

/// Ce que la palette propose et insère pour `ANSWER` dans la demande `number` ; `None` : pas proposée, ou archivée.
async fn inserted(app: &Router, admin: &Admin, number: i64) -> R<Option<String>> {
    let (status, list) = get(app, &format!("/c/WS-{number}/responses"), &admin.cookie).await?;
    assert_eq!(status, StatusCode::OK, "{list}");
    let list: serde_json::Value = serde_json::from_str(&list)?;
    let offered = list.get("rows").and_then(|rows| rows.as_array()).ok_or("liste")?;
    let offered = offered.iter().any(|row| row.get("id").is_some_and(|id| id == ANSWER));
    let (status, got) = get(app, &format!("/c/WS-{number}/responses/{ANSWER}"), &admin.cookie).await?;
    assert_eq!(status == StatusCode::OK, offered, "proposée et insérée, ou ni l'un ni l'autre : {got}");
    let got: serde_json::Value = serde_json::from_str(&got)?;
    Ok(got.get("text").and_then(|text| text.as_str()).map(str::to_owned))
}

/// Une demande par email d'un contact sans nom, en `lang`.
async fn asked(pool: &PgPool, lang: &str) -> R<i64> {
    Ok(sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES (NULL) RETURNING id)
         INSERT INTO conversations (contact_id, channel, subject, status, status_since, language)
         SELECT id, 'email', 'Accès', 'open', now(), $1 FROM c RETURNING number",
    )
    .bind(lang)
    .fetch_one(pool)
    .await?)
}

/// AC-BOT-3, F-MACRO-4 : tant que la version en ligne cite une réponse, sa macro garde le texte en ligne, qu'on la réécrive ou
/// l'archive, bot arrêté compris ; la mise en ligne lui donne le nouveau. Ce que le bot ne montre pas suit tout de suite.
#[tokio::test]
async fn ac_p5_t3_macro_of_cited_response_uses_live_text() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = running(&pool).await?;
    let app = live(&pool)?;
    let waits = "Changement pas encore en ligne";
    let page = async |lang| R::Ok(get(&app, &format!("/responses/{ANSWER}?lang={lang}"), &admin.cookie).await?.1);
    let (french, arabic) = (asked(&pool, "fr").await?, asked(&pool, "ar").await?);
    let online = Some("Texte en ligne.".to_owned());
    assert_eq!(inserted(&app, &admin, french).await?, online);
    assert!(!page("fr").await?.contains(waits), "rien n'attend");
    for (revision, body) in [(2, "Brouillon."), (3, "Texte corrigé.")] {
        revised(&pool, &admin, revision, body).await?;
        assert_eq!(inserted(&app, &admin, french).await?, online, "{body}");
    }
    assert!(page("fr").await?.contains(waits));
    // Une langue que le bot ne sert pas : son dernier texte, tout de suite.
    let own = "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, origin_lang, origin_revision, author_id, created_at)
               SELECT id, 'ar', 1, 'نص.', '[]', 'fr', 1, owner_id, now() FROM responses";
    sqlx::query(own).execute(&pool).await?;
    assert_eq!(inserted(&app, &admin, arabic).await?.as_deref(), Some("نص."));
    assert!(!page("ar").await?.contains(waits), "l'arabe sert déjà");
    // Archivée : toujours proposée et comptée, et la page le dit ; bot arrêté : pareil, il peut être relancé.
    sqlx::query("UPDATE responses SET archived_at = now()").execute(&pool).await?;
    sqlx::query("UPDATE bot_live SET state = 'stopped'").execute(&pool).await?;
    assert_eq!(inserted(&app, &admin, french).await?, online, "archivée");
    assert!(page("fr").await?.contains(waits) && page("ar").await?.contains(waits));
    admin.post(&app, &pool, &format!("/c/WS-{french}/responses/{ANSWER}/inserted"), "lang=fr".to_owned(), None).await?;
    sqlx::query("UPDATE responses SET archived_at = NULL").execute(&pool).await?;
    sqlx::query("UPDATE bot_live SET state = 'running'").execute(&pool).await?;
    admin.publish(&app, &pool, 1).await?;
    assert_eq!(inserted(&app, &admin, french).await?.as_deref(), Some("Texte corrigé."));
    assert!(!page("fr").await?.contains(waits));
    // Le texte d'email, que le bot ne montre jamais, n'attend pas.
    revised(&pool, &admin, 4, "Texte corrigé.").await?;
    sqlx::query("UPDATE response_revisions SET email_body = 'Bonjour.', email_links = '[]' WHERE revision = 4")
        .execute(&pool)
        .await?;
    assert_eq!(inserted(&app, &admin, french).await?.as_deref(), Some("Bonjour."));
    assert!(!page("fr").await?.contains(waits));
    Ok(())
}

/// La macro d'une réponse que le bot ne cite plus redevient ordinaire : archivée, elle n'est plus proposée.
#[tokio::test]
async fn ac_p5_t3_macro_no_longer_cited_follows_the_library() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = running(&pool).await?;
    let app = live(&pool)?;
    let french = asked(&pool, "fr").await?;
    sqlx::query("UPDATE bot_live SET version = NULL, state = 'stopped'").execute(&pool).await?;
    revised(&pool, &admin, 2, "Texte corrigé.").await?;
    assert_eq!(inserted(&app, &admin, french).await?.as_deref(), Some("Texte corrigé."));
    sqlx::query("UPDATE responses SET archived_at = now()").execute(&pool).await?;
    assert_eq!(inserted(&app, &admin, french).await?, None);
    Ok(())
}

/// BOT §1 : chaque geste signé se voit à la visite suivante, sur le même serveur : mise en ligne, retour arrière, arrêt. Arrêté, un
/// retour ne remontre pas le bot.
#[tokio::test]
async fn ac_p5_t6_visitors_follow_each_signed_gesture() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = running(&pool).await?;
    let app = live(&pool)?;
    let reads = async |said: &str, never: &str| -> R {
        let page = visitor(&app).await?.ok_or("bot absent")?;
        assert!(page.contains(said) && !page.contains(never), "« {said} » attendu, jamais « {never} » : {page}");
        Ok(())
    };
    reads("Connexion", "Mon compte").await?;
    reword(&pool, &admin, 2, "Mon compte").await?;
    reads("Connexion", "Mon compte").await?;
    admin.publish(&app, &pool, 1).await?;
    reads("Mon compte", "Connexion").await?;
    admin.back(&app, &pool, 1, 1).await?;
    reads("Connexion", "Mon compte").await?;
    admin.post(&app, &pool, "/bot/stop", r#"{"reason":"other"}"#.to_owned(), None).await?;
    assert_eq!(visitor(&app).await?, None, "arrêté");
    admin.back(&app, &pool, 2, 2).await?;
    assert_eq!(visitor(&app).await?, None, "un retour ne relance pas");
    let state: (i64, String) = sqlx::query_as("SELECT version, state FROM bot_live").fetch_one(&pool).await?;
    assert_eq!(state, (4, "stopped".to_owned()));
    Ok(())
}

/// Ce que l'équipe lit de l'état du bot est ce que trouve le visiteur : en marche mais caché du site, l'historique, la relecture et
/// l'éditeur le disent ; en marche et montré, aucun ne dit le contraire.
#[tokio::test]
async fn ac_p5_t5_running_but_hidden_bot_is_said_everywhere() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = running(&pool).await?;
    reword(&pool, &admin, 2, "Mon compte").await?;
    for (source, shown) in [(BotSource::Live, true), (BotSource::Off, false)] {
        let app = app(&pool, source, Some(pool.clone()))?;
        assert_eq!(visitor(&app).await?.is_some(), shown, "{source:?}");
        for uri in ["/bot/history", "/bot/review"] {
            let (status, html) = get(&app, uri, &admin.cookie).await?;
            assert_eq!(status, StatusCode::OK, "{uri}");
            assert!(html.contains("Le bot est en marche."), "{uri} : {html}");
            let hidden = html.contains("Ce site ne montre pas encore cette version aux visiteurs, même en marche.");
            assert_eq!(hidden, !shown, "{uri}, {source:?} : {html}");
        }
        let (_, html) = get(&app, "/bot?version=live", &admin.cookie).await?;
        assert_eq!(html.contains("La version en ligne : ce que voient les visiteurs."), shown, "{source:?} : {html}");
    }
    Ok(())
}
