//! P6-T5b2c : le brouillon de l'IA dans la page d'une demande : demander, relire, insérer. Aucun modèle n'est appelé. Données
//! inventées, domaines `example.*`.

use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::ai_run::{Proposal, Reason, Usage};
use domain::source::SourceId;
use domain::{ArticleId, BulletinId, ResponseId, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use store::ai_runs::{self, Cited, Plan, Written};
use store::sessions;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, IpHashKey, Options, PublicOrigin, Settings, Shared};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;

struct NoTasks;

impl domain::ports::TaskHealth for NoTasks {
    fn stalled(&self, _: Timestamp) -> Vec<&'static str> {
        Vec::new()
    }
}

/// `ai` : un modèle est configuré.
fn app(pool: &PgPool, ai: bool) -> R<Router> {
    app_at(pool, ai.then_some(web::AiPlace::Ours))
}

fn app_at(pool: &PgPool, ai: Option<web::AiPlace>) -> R<Router> {
    let settings = Settings {
        public_origin: PublicOrigin::parse(ORIGIN)?,
        client_ip: ClientIpSource::parse("proxy", &PublicOrigin::parse(ORIGIN)?)?,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: domain::response::AllowedLinks::default(),
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    };
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    let options = Options { ai: ai.map(|place| web::AiModel::new(place, |_| 0)), ..Options::default() };
    Ok(web::router_with_tasks(settings, pool.clone(), clock, Arc::new(NoTasks), Shared::default(), options)?)
}

/// Destination d'une réponse acceptée : `HX-Redirect` (autre page), ou la page relue sans rechargement (`HX-Location`,
/// P1-T20c).
fn destination(headers: &header::HeaderMap) -> Option<String> {
    if let Some(to) = headers.get("hx-redirect") {
        return to.to_str().ok().map(str::to_owned);
    }
    let location: serde_json::Value = serde_json::from_slice(headers.get("hx-location")?.as_bytes()).ok()?;
    location.get("path")?.as_str().map(str::to_owned)
}

/// Session d'un agent de rôle `role` : cookie de session et de CSRF, jeton CSRF.
struct Agent {
    cookies: String,
    token: String,
}

async fn signed_in(app: &Router, pool: &PgPool, email: &str, role: &str) -> R<Agent> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, 'Aïcha', $2::agent_role) RETURNING id::text",
    )
    .bind(email)
    .bind(role)
    .fetch_one(pool)
    .await?;
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &hash, domain::AgentId::parse(&id)?, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    let session = format!("__Host-sid={}", token.as_str());
    let res = app.clone().oneshot(Request::get("/inbox").header(header::COOKIE, &session).body(Body::empty())?).await?;
    let csrf = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let csrf = csrf.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let token = after.split('"').next().ok_or("jeton mal formé")?.to_owned();
    Ok(Agent { cookies: format!("{csrf}; {session}"), token })
}

/// Conversation ouverte d'un contact joignable, dans une boîte ; renvoie son numéro.
async fn conversation(pool: &PgPool) -> R<i64> {
    conversation_of(pool, "nadia@example.net").await
}

async fn conversation_of(pool: &PgPool, email: &str) -> R<i64> {
    Ok(sqlx::query_scalar(
        "WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
                    VALUES ('support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support')
                    ON CONFLICT (address) DO UPDATE SET address = EXCLUDED.address RETURNING id),
              c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT $1, id FROM c)
         INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
         SELECT c.id, b.id, 'email', 'Écran', 'open', now() FROM c, b RETURNING number",
    )
    .bind(email)
    .fetch_one(pool)
    .await?)
}

async fn get(app: &Router, uri: &str, who: &Agent) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(Request::get(uri).header(header::COOKIE, &who.cookies).body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// POST du formulaire tel que l'envoie htmx (`application/x-www-form-urlencoded`), avec ou sans jeton CSRF.
async fn post(
    app: &Router,
    n: i64,
    route: &str,
    who: &Agent,
    form: String,
    csrf: bool,
) -> R<(StatusCode, Option<String>, String)> {
    let mut req = Request::post(format!("/c/WS-{n}/{route}"))
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8");
    if csrf {
        req = req.header("HX-CSRF", &who.token);
    }
    let res = app.clone().oneshot(req.body(Body::from(form))?).await?;
    let status = res.status();
    let redirect = destination(res.headers());
    Ok((status, redirect, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Message reçu du contact, pour que la file et la recherche aient un texte à montrer.
async fn inbound(pool: &PgPool, n: i64, text: &str) -> R<()> {
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
         SELECT id, 'inbound', contact_id, $2 FROM conversations WHERE number = $1",
    )
    .bind(n)
    .bind(text)
    .execute(pool)
    .await?;
    Ok(())
}

async fn turn(pool: &PgPool, on: bool) -> R {
    sqlx::query("UPDATE service_settings SET ai_on = $1").bind(on).execute(pool).await?;
    Ok(())
}

/// Ce que la tâche de fond noterait pour le plus ancien brouillon demandé ; rend son identifiant.
async fn done(pool: &PgPool, outcome: Result<&Written, Reason>) -> R<String> {
    let (mut conn, now) = (pool.acquire().await?, Timestamp::from_unix_micros(NOW)?);
    let plan = Plan { model: "essai", rules_version: 1, worst: Usage::default() };
    let job = ai_runs::claim(&mut conn, plan, now).await?.ok_or("rien de demandé")?;
    assert!(ai_runs::finish(&mut conn, job.id, outcome, Usage::default(), now).await?);
    Ok(job.id.as_uuid().to_string())
}

fn written(proposal: Proposal, body: &str) -> Written {
    Written { proposal, body: body.to_owned(), question_cut: false, sources: Vec::new() }
}

/// Une demande avec un message, l'IA allumée, et un agent.
async fn ready(pool: &PgPool, app: &Router) -> R<(i64, Agent)> {
    turn(pool, true).await?;
    let agent = signed_in(app, pool, "a@example.org", "agent").await?;
    let n = conversation(pool).await?;
    inbound(pool, n, "Bonjour, mon écran est noir.").await?;
    Ok((n, agent))
}

/// P6-T11d : l'aide du bouton dit où tourne le modèle.
#[tokio::test]
async fn ac_p6_t11_button_help_names_where_the_ai_runs() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (ours, outside) = (app(&pool, true)?, app_at(&pool, Some(web::AiPlace::Outside("Service Essai".to_owned())))?);
    let (n, agent) = ready(&pool, &ours).await?;
    let uri = format!("/c/WS-{n}");
    let named = "title=\"Propose une réponse à relire avant de l’envoyer ; \u{2068}Service Essai\u{2069} ne reçoit";
    let html = get(&outside, &uri, &agent).await?.1;
    assert!(html.contains(named), "{html}");
    let html = get(&ours, &uri, &agent).await?.1;
    assert!(
        html.contains("title=\"L’IA installée sur nos serveurs propose") && !html.contains("Service Essai"),
        "{html}"
    );
    Ok(())
}

/// Éteinte, sans modèle, pour un observateur ou sur une demande fermée : rien n'en paraît, et la demander est refusé.
#[tokio::test]
async fn ac_p6_t5_screen_silent_while_the_ai_is_off() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (with, without) = (app(&pool, true)?, app(&pool, false)?);
    let (n, agent) = ready(&pool, &with).await?;
    let uri = format!("/c/WS-{n}");
    let shown =
        async |app: &Router, who: &Agent| Ok::<_, Box<dyn Error>>(get(app, &uri, who).await?.1.contains("ia-demander"));
    assert!(shown(&with, &agent).await?);
    assert!(!shown(&without, &agent).await?);
    let reader = signed_in(&with, &pool, "lecteur@example.org", "viewer").await?;
    assert!(!shown(&with, &reader).await?);
    assert_eq!(post(&with, n, "ai-draft", &reader, String::new(), true).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(post(&with, n, "ai-draft", &agent, String::new(), false).await?.0, StatusCode::FORBIDDEN, "sans jeton");
    assert_eq!(post(&without, n, "ai-draft", &agent, String::new(), true).await?.0, StatusCode::CONFLICT);
    turn(&pool, false).await?;
    assert!(!shown(&with, &agent).await?);
    let (status, _, said) = post(&with, n, "ai-draft", &agent, String::new(), true).await?;
    assert_eq!((status, said.as_str()), (StatusCode::CONFLICT, "L’IA vient d’être éteinte."));
    turn(&pool, true).await?;
    sqlx::query("UPDATE conversations SET status = 'spam', status_by_kind = 'system'").execute(&pool).await?;
    assert!(!shown(&with, &agent).await?);
    // D'une page pas encore relue.
    assert_eq!(post(&with, n, "ai-draft", &agent, String::new(), true).await?.0, StatusCode::CONFLICT);
    let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM ai_runs").fetch_one(&pool).await?;
    assert_eq!(runs, 0);
    Ok(())
}

/// Demander montre l'attente à toute l'équipe ; la proposition paraît échappée, avec ses fiches et leurs pages, jamais dans le
/// champ, et rien ne part.
#[tokio::test]
async fn ac_p6_t5_screen_from_the_ask_to_the_draft() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true)?;
    let (n, agent) = ready(&pool, &app).await?;
    let uri = format!("/c/WS-{n}");
    let mut heard = PgListener::connect_with(&pool).await?;
    heard.listen("conv_changed").await?;
    for _ in 0..2 {
        let (status, to, _) = post(&app, n, "ai-draft", &agent, String::new(), true).await?;
        assert_eq!((status, to), (StatusCode::OK, Some(uri.clone())), "deux clics, un seul brouillon");
    }
    let conversation: String = sqlx::query_scalar("SELECT id::text FROM conversations").fetch_one(&pool).await?;
    assert_eq!(tokio::time::timeout(Duration::from_secs(10), heard.recv()).await??.payload(), conversation);
    assert!(get(&app, &uri, &agent).await?.1.contains("Demande notée."));
    let plan = Plan { model: "essai", rules_version: 1, worst: Usage::default() };
    let now = Timestamp::from_unix_micros(NOW)?;
    let job = ai_runs::claim(&mut *pool.acquire().await?, plan, now).await?.ok_or("rien de demandé")?;
    assert!(get(&app, &uri, &agent).await?.1.contains("en une à trois minutes"));
    let [response, article, bulletin] =
        ["a1", "a2", "a3"].map(|end| format!("0190a8f0-0000-7000-8000-0000000000{end}"));
    let cited = |source, title: &str| Cited { source, title: title.to_owned() };
    let article_id = SourceId::Article {
        id: ArticleId::parse(&article)?,
        version: domain::article::ArticleVersion::new(1)?,
        section: None,
    };
    let draft = Written {
        question_cut: true,
        sources: vec![
            cited(SourceId::Response(ResponseId::parse(&response)?), "Écran <noir>"),
            cited(article_id, "Brancher"),
            cited(SourceId::Bulletin(BulletinId::parse(&bulletin)?), "Panne"),
        ],
        ..written(Proposal::Answer, "Bonjour <b>Nadia</b>,\n**débranchez** l'écran.")
    };
    assert!(ai_runs::finish(&mut *pool.acquire().await?, job.id, Ok(&draft), Usage::default(), now).await?);
    let (_, html) = get(&app, &uri, &agent).await?;
    for said in [
        "Réponse proposée par l’IA, à relire",
        "Bonjour &#60;b&#62;Nadia&#60;/b&#62;,",
        "<strong>débranchez</strong>",
        "data-text=\"Bonjour &#60;b&#62;Nadia&#60;/b&#62;,\n**débranchez** l&#39;écran.\"",
        "l’IA n’en a pas lu la fin",
        "Écran &#60;noir&#62;</bdi></a>",
        &format!("href=\"/responses/{response}\""),
        "<bdi>Brancher</bdi>, <bdi>Panne</bdi>",
    ] {
        assert!(html.contains(said), "{said} : {html}");
    }
    assert!(!html.contains("<b>Nadia") && !html.contains(&article) && !html.contains("Demande notée."), "{html}");
    let field =
        html.split("<textarea id=\"reply-body\"").nth(1).and_then(|t| t.split("</textarea>").next()).ok_or("champ")?;
    assert!(!field.contains("Nadia"), "jamais dans le champ sans un geste : {field}");
    let sent: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox").fetch_one(&pool).await?;
    assert_eq!(sent, 0);
    // Qui écrit le centre d'aide ouvre aussi l'article et le bulletin.
    let admin = signed_in(&app, &pool, "admin@example.org", "admin").await?;
    let (_, html) = get(&app, &uri, &admin).await?;
    assert!(html.contains(&format!("href=\"/kb/{article}\"")) && html.contains("href=\"/kb/bulletins\""), "{html}");
    // La personne écrit de nouveau : dit à l'agent.
    assert!(!html.contains("a écrit depuis"));
    inbound(&pool, n, "Toujours noir.").await?;
    assert!(get(&app, &uri, &agent).await?.1.contains("La personne a écrit depuis"));
    Ok(())
}

/// Chaque raison de ne rien proposer est dite, dans chaque langue, et l'agent peut redemander.
#[tokio::test]
async fn ac_p6_t5_screen_says_why_there_is_nothing() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true)?;
    let (n, agent) = ready(&pool, &app).await?;
    let mut said = std::collections::HashSet::new();
    for reason in Reason::ALL {
        assert_eq!(post(&app, n, "ai-draft", &agent, String::new(), true).await?.0, StatusCode::OK, "{reason:?}");
        done(&pool, Err(reason)).await?;
        for lang in ["fr", "en", "ar"] {
            let who =
                Agent { cookies: format!("{}; __Host-waqf-lang={lang}", agent.cookies), token: agent.token.clone() };
            let (_, html) = get(&app, &format!("/c/WS-{n}"), &who).await?;
            let line = html.split("id=\"ia-etat\"").nth(1).and_then(|t| t.split('>').nth(1)).ok_or("état")?.to_owned();
            assert!(html.contains("ia-demander") && !html.contains("ia-inserer"));
            assert!(said.insert(line.clone()), "{reason:?} {lang} : {line}");
        }
        sqlx::query("DELETE FROM ai_runs").execute(&pool).await?;
    }
    // Une question à poser n'est pas une réponse.
    post(&app, n, "ai-draft", &agent, String::new(), true).await?;
    done(&pool, Ok(&written(Proposal::Question, "Quel modèle d'écran ?"))).await?;
    assert!(get(&app, &format!("/c/WS-{n}"), &agent).await?.1.contains("Question proposée par l’IA"));
    Ok(())
}

/// Rien à lire, ou trop de demandes en attente : dit sous le bouton, rien n'est ajouté.
#[tokio::test]
async fn ac_p6_t5_screen_refuses_with_a_reason() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true)?;
    let (_, agent) = ready(&pool, &app).await?;
    let empty = conversation_of(&pool, "vide@example.net").await?;
    let (status, _, said) = post(&app, empty, "ai-draft", &agent, String::new(), true).await?;
    assert_eq!((status, said.as_str()), (StatusCode::CONFLICT, "Aucun message reçu : l’IA n’a rien à lire."));
    for i in 0..=limits::AI_RUNS_OPEN_MAX {
        let n = conversation_of(&pool, &format!("p{i}@example.net")).await?;
        inbound(&pool, n, "Bonjour").await?;
        let (status, _, said) = post(&app, n, "ai-draft", &agent, String::new(), true).await?;
        let full = i == limits::AI_RUNS_OPEN_MAX;
        assert_eq!(status, if full { StatusCode::CONFLICT } else { StatusCode::OK }, "{i} : {said}");
        assert_eq!(said.starts_with("Trop de réponses"), full, "{said}");
    }
    assert_eq!(post(&app, 999_999, "ai-draft", &agent, String::new(), true).await?.0, StatusCode::NOT_FOUND);
    Ok(())
}

/// Redemander garde le brouillon qu'un collègue relit, sous l'attente, puis sous la raison de ne rien proposer.
#[tokio::test]
async fn ac_p6_t5_screen_keeps_the_draft_while_another_is_asked() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true)?;
    let (n, agent) = ready(&pool, &app).await?;
    let ask = async || post(&app, n, "ai-draft", &agent, String::new(), true).await;
    let page = async || Ok::<_, Box<dyn Error>>(get(&app, &format!("/c/WS-{n}"), &agent).await?.1);
    ask().await?;
    done(&pool, Ok(&written(Proposal::Question, "Quel modèle d'écran ?"))).await?;
    assert!(page().await?.contains("class=\"ia-etat visually-hidden\""), "déjà dit par le titre du bloc");
    sqlx::query("UPDATE ai_runs SET requested_at = requested_at - interval '1 minute'").execute(&pool).await?;
    ask().await?;
    let kept = |html: &str| {
        html.contains("<summary>Question proposée")
            && html.contains("Quel modèle")
            && !html.contains("ia-etat visually-")
    };
    let html = page().await?;
    assert!(kept(&html) && html.contains("Demande notée."), "{html}");
    done(&pool, Err(Reason::NotCovered)).await?;
    let html = page().await?;
    assert!(kept(&html) && html.contains("ne traite ce sujet"), "{html}");
    Ok(())
}
