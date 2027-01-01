//! P6-T3 : la traduction par l'IA d'un message reçu, dans la page d'une demande. Aucun modèle n'est appelé. Données
//! inventées, domaines `example.*`.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::Timestamp;
use domain::ai_run::{Reason, Usage};
use sqlx::PgPool;
use store::ai_runs::Plan;
use store::ai_texts::{self, Text};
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
    let options = Options { ai: ai.then(|| web::AiModel::new(web::AiPlace::Ours, |_| 0)), ..Options::default() };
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
    Ok(sqlx::query_scalar(
        "WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
                    VALUES ('support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support')
                    ON CONFLICT (address) DO UPDATE SET address = EXCLUDED.address RETURNING id),
              c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'nadia@example.net', id FROM c)
         INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
         SELECT c.id, b.id, 'email', 'Écran', 'open', now() FROM c, b RETURNING number",
    )
    .fetch_one(pool)
    .await?)
}

async fn get(app: &Router, uri: &str, who: &Agent) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(Request::get(uri).header(header::COOKIE, &who.cookies).body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Clic sur « Traduire », avec ou sans jeton CSRF.
async fn post(app: &Router, n: i64, message: &str, who: &Agent, csrf: bool) -> R<(StatusCode, Option<String>, String)> {
    let mut req = Request::post(format!("/c/WS-{n}/m/{message}/translate"))
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8");
    if csrf {
        req = req.header("HX-CSRF", &who.token);
    }
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let status = res.status();
    let redirect = destination(res.headers());
    Ok((status, redirect, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Message reçu du contact ; rend son identifiant.
async fn inbound(pool: &PgPool, n: i64, text: &str) -> R<String> {
    Ok(sqlx::query_scalar(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
         SELECT id, 'inbound', contact_id, $2 FROM conversations WHERE number = $1 RETURNING id::text",
    )
    .bind(n)
    .bind(text)
    .fetch_one(pool)
    .await?)
}

/// Le bloc de traduction de ce message, dans la page de la demande.
async fn block(app: &Router, n: i64, id: &str, who: &Agent) -> R<Option<String>> {
    let (_, html) = get(app, &format!("/c/WS-{n}"), who).await?;
    let start = format!(r#"<div class="traduction" id="tr-{id}">"#);
    Ok(html.split(&start).nth(1).and_then(|rest| rest.split("</article>").next()).map(str::to_owned))
}

/// Une demande avec un message espagnol, l'IA allumée, et un agent ; rend aussi l'identifiant du message.
async fn ready(pool: &PgPool, app: &Router, text: &str) -> R<(i64, String, Agent)> {
    sqlx::query("UPDATE service_settings SET ai_on = true").execute(pool).await?;
    let agent = signed_in(app, pool, "a@example.org", "agent").await?;
    let n = conversation(pool).await?;
    let id = inbound(pool, n, text).await?;
    Ok((n, id, agent))
}

const SPANISH: &str = "Hola, la pantalla está negra desde ayer y no sé qué hacer con ella.";

/// Ce que la tâche de fond noterait pour la plus ancienne traduction demandée.
async fn done(pool: &PgPool, outcome: Result<&Text, Reason>) -> R {
    let (mut conn, now) = (pool.acquire().await?, Timestamp::from_unix_micros(NOW)?);
    let plan = Plan { model: "essai", rules_version: 1, worst: Usage::default() };
    let job = ai_texts::claim(&mut conn, plan, now).await?.ok_or("rien de demandé")?;
    assert!(ai_texts::finish(&mut conn, job.id, outcome, Usage::default(), now).await?);
    Ok(())
}

/// Du clic au texte : l'attente se dit, puis la traduction « non relue » paraît sous l'original, resté tel quel, et sans lien ni balise.
#[tokio::test]
async fn ac_p6_t3_screen_shows_the_translation_beside_the_original() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true)?;
    let (n, id, agent) = ready(&pool, &app, SPANISH).await?;
    assert!(block(&app, n, &id, &agent).await?.is_some_and(|b| b.contains("Traduire</button>")));
    let (status, to, _) = post(&app, n, &id, &agent, true).await?;
    assert_eq!((status, to.as_deref()), (StatusCode::OK, Some(format!("/c/WS-{n}").as_str())));
    let waiting = block(&app, n, &id, &agent).await?.ok_or("pas de bloc")?;
    assert!(waiting.contains("Traduction demandée"), "{waiting}");
    assert_eq!(post(&app, n, &id, &agent, true).await?.0, StatusCode::OK, "un second clic ne redemande rien");
    let body = "Bonjour, <b>l’écran</b> est noir, voyez [ici](https://example.net/x)".to_owned();
    done(&pool, Ok(&Text { body, cut: true, numbers_differ: true })).await?;
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert!(html.contains(SPANISH));
    let shown = block(&app, n, &id, &agent).await?.ok_or("pas de bloc")?;
    for part in
        ["non relue", "&#60;b&#62;l’écran", "fiez-vous à l’original", "la fin n’est pas traduite", r#"lang="fr""#]
    {
        assert!(shown.contains(part), "{part} : {shown}");
    }
    assert!(!shown.contains("<a ") && !shown.contains("<b>") && !shown.contains("<button"), "{shown}");
    let warned = "Un nombre ou une heure";
    assert!(shown.contains(warned));
    Ok(())
}

/// Pas de réponse du modèle : l'agent lit pourquoi, et peut redemander.
#[tokio::test]
async fn ac_p6_t3_screen_says_why_there_is_none() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true)?;
    let (n, id, agent) = ready(&pool, &app, SPANISH).await?;
    for (reason, said) in [
        (Reason::Unreadable, "ne peut pas lire ce message"),
        (Reason::Refused, "n’a pas passé nos vérifications"),
        (Reason::Budget, "la limite du jour est atteinte"),
        (Reason::Unavailable, "l’IA ne répond pas"),
        (Reason::Interrupted, "a été interrompue"),
    ] {
        assert_eq!(post(&app, n, &id, &agent, true).await?.0, StatusCode::OK);
        done(&pool, Err(reason)).await?;
        let shown = block(&app, n, &id, &agent).await?.ok_or("pas de bloc")?;
        assert!(shown.contains(said) && shown.contains("Traduire</button>"), "{reason:?} : {shown}");
    }
    Ok(())
}

/// Éteinte, sans modèle, pour un observateur, ou pour un message déjà dans la langue de l'écran : rien n'en paraît, et demander est refusé.
#[tokio::test]
async fn ac_p6_t3_screen_silent_when_it_cannot_help() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (with, without) = (app(&pool, true)?, app(&pool, false)?);
    let (n, id, agent) = ready(&pool, &with, SPANISH).await?;
    let reader = signed_in(&with, &pool, "lecteur@example.org", "viewer").await?;
    assert!(block(&without, n, &id, &agent).await?.is_none());
    assert!(block(&with, n, &id, &reader).await?.is_none());
    assert_eq!(post(&with, n, &id, &reader, true).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(post(&with, n, &id, &agent, false).await?.0, StatusCode::FORBIDDEN, "sans jeton");
    assert_eq!(post(&without, n, &id, &agent, true).await?.0, StatusCode::CONFLICT);
    let nobody = "0190a8f0-0000-7000-8000-00000000ffff";
    assert_eq!(post(&with, n, nobody, &agent, true).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(post(&with, n, "x", &agent, true).await?.0, StatusCode::NOT_FOUND);
    let french = inbound(&pool, n, "Bonjour, mon écran est noir depuis hier et je ne sais pas quoi faire.").await?;
    let bare = inbound(&pool, n, "12:30").await?;
    for one in [&french, &bare] {
        assert!(block(&with, n, one, &agent).await?.is_none(), "{one}");
    }
    // Un mot, trop court pour en reconnaître la langue : celle de la demande décide.
    let short = inbound(&pool, n, "Ok").await?;
    for (usual, offered) in [("fr", false), ("es", true)] {
        sqlx::query("UPDATE conversations SET language = $1").bind(usual).execute(&pool).await?;
        assert_eq!(block(&with, n, &short, &agent).await?.is_some(), offered, "{usual}");
    }
    sqlx::query("UPDATE service_settings SET ai_on = false").execute(&pool).await?;
    assert!(block(&with, n, &id, &agent).await?.is_none());
    let (status, _, said) = post(&with, n, &id, &agent, true).await?;
    assert_eq!((status, said.as_str()), (StatusCode::CONFLICT, "L’IA vient d’être éteinte."));
    Ok(())
}

/// Trop de demandes en attente : la page le dit au lieu de promettre.
#[tokio::test]
async fn ac_p6_t3_screen_says_when_the_queue_is_full() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true)?;
    let (n, id, agent) = ready(&pool, &app, SPANISH).await?;
    sqlx::query(
        "INSERT INTO ai_texts (kind, conversation_id, message_id, requested_by, requested_at, lang)
         SELECT 'message', m.conversation_id, m.id, a.id, now(), 'a' || chr(96 + i) FROM messages m, agents a, generate_series(1, $1) i",
    )
    .bind(i32::try_from(domain::limits::AI_RUNS_OPEN_MAX)?)
    .execute(&pool)
    .await?;
    let (status, _, said) = post(&app, n, &id, &agent, true).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(said.contains("Trop de textes"), "{said}");
    Ok(())
}

/// Clic sur « Traduire (langue) » dans la barre du champ de réponse.
async fn post_reply(app: &Router, n: i64, body: &str, who: &Agent, csrf: bool) -> R<(StatusCode, String)> {
    let mut req = Request::post(format!("/c/WS-{n}/translate"))
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8");
    if csrf {
        req = req.header("HX-CSRF", &who.token);
    }
    let res = app.clone().oneshot(req.body(Body::from(body.to_owned()))?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// La traduction de sa réponse attend l'agent : montrée à lui seul, « à relire », avec un geste pour la prendre ; rien n'est écrit dans
/// la demande ni envoyé.
#[tokio::test]
async fn ac_p6_t3_outgoing_translation_needs_agent() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true)?;
    let (n, _, agent) = ready(&pool, &app, SPANISH).await?;
    sqlx::query("UPDATE conversations SET language = 'es'").execute(&pool).await?;
    let uri = format!("/c/WS-{n}");
    assert!(get(&app, &uri, &agent).await?.1.contains("Traduire (Espagnol)</button>"));
    assert_eq!(post_reply(&app, n, "body=D%C3%A9branchez+5+minutes.", &agent, true).await?.0, StatusCode::OK);
    assert!(get(&app, &uri, &agent).await?.1.contains("Traduction demandée"));
    let body = "Desenchufe la pantalla **6 minutos**.".to_owned();
    done(&pool, Ok(&Text { body, cut: false, numbers_differ: true })).await?;
    let (_, html) = get(&app, &uri, &agent).await?;
    for part in [
        "Votre réponse traduite par l’IA, à relire",
        "<strong>6 minutos</strong>",
        "corrigez avant d’envoyer",
        r#"id="tr-remplacer""#,
    ] {
        assert!(html.contains(part), "{part} : {html}");
    }
    let colleague = signed_in(&app, &pool, "b@example.org", "agent").await?;
    assert!(!get(&app, &uri, &colleague).await?.1.contains("Desenchufe"), "privée à son auteur");
    let left: (i64, i64) = sqlx::query_as("SELECT (SELECT count(*) FROM messages), (SELECT count(*) FROM outbox)")
        .fetch_one(&pool)
        .await?;
    assert_eq!(left, (1, 0));
    // La langue de la demande change : cette traduction ne sert plus.
    sqlx::query("UPDATE conversations SET language = 'ar'").execute(&pool).await?;
    assert!(!get(&app, &uri, &agent).await?.1.contains("Desenchufe"));
    Ok(())
}

/// Chaque refus dit quoi faire ; sans langue, dans sa propre langue ou IA éteinte, le bouton n'est pas là.
#[tokio::test]
async fn ac_p6_t3_reply_translation_refusals() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true)?;
    let (n, _, agent) = ready(&pool, &app, SPANISH).await?;
    let reader = signed_in(&app, &pool, "lecteur@example.org", "viewer").await?;
    let uri = format!("/c/WS-{n}");
    let offered = async || Ok::<_, Box<dyn Error>>(get(&app, &uri, &agent).await?.1.contains("tr-demander"));
    let (status, said) = post_reply(&app, n, "body=Salam", &agent, true).await?;
    assert_eq!((status, said.as_str()), (StatusCode::CONFLICT, "Choisissez d’abord la langue de la demande."));
    assert!(!offered().await?);
    sqlx::query("UPDATE conversations SET language = 'fr'").execute(&pool).await?;
    assert!(!offered().await?);
    sqlx::query("UPDATE conversations SET language = 'es'").execute(&pool).await?;
    assert!(offered().await?);
    for (body, who, csrf, expected) in [
        ("body=+", &agent, true, StatusCode::UNPROCESSABLE_ENTITY),
        ("text=Salam", &agent, true, StatusCode::BAD_REQUEST),
        ("body=a&body=b", &agent, true, StatusCode::BAD_REQUEST),
        ("body=Salam", &agent, false, StatusCode::FORBIDDEN),
        ("body=Salam", &reader, true, StatusCode::FORBIDDEN),
    ] {
        assert_eq!(post_reply(&app, n, body, who, csrf).await?.0, expected, "{body}");
    }
    let long = format!("body={}", "a".repeat(domain::limits::REPLY_MAX_CHARS + 1));
    assert_eq!(post_reply(&app, n, &long, &agent, true).await?.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(post_reply(&app, n, "body=Salam", &agent, true).await?.0, StatusCode::OK);
    done(&pool, Err(Reason::Unreadable)).await?;
    assert!(get(&app, &uri, &agent).await?.1.contains("Essayez en plusieurs fois."));
    sqlx::query("UPDATE service_settings SET ai_on = false").execute(&pool).await?;
    assert!(!offered().await?);
    assert_eq!(post_reply(&app, n, "body=Salam", &agent, true).await?.0, StatusCode::CONFLICT);
    Ok(())
}

/// Clic sur « Résumer ».
async fn post_summary(app: &Router, n: i64, who: &Agent, csrf: bool) -> R<(StatusCode, String)> {
    let mut req = Request::post(format!("/c/WS-{n}/summary"))
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8");
    if csrf {
        req = req.header("HX-CSRF", &who.token);
    }
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Proposé sur un échange long seulement ; écrit, il est « non relu », commun à l'équipe, dit ce qui manque et quand il est dépassé.
#[tokio::test]
async fn ac_p6_t3_screen_shows_the_summary() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true)?;
    let (n, _, agent) = ready(&pool, &app, SPANISH).await?;
    let uri = format!("/c/WS-{n}");
    assert!(!get(&app, &uri, &agent).await?.1.contains("rs-demander"));
    let (status, said) = post_summary(&app, n, &agent, true).await?;
    assert_eq!((status, said.as_str()), (StatusCode::CONFLICT, "Échange trop court pour un résumé."));
    let more = "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
                SELECT conversation_id, 'inbound', author_contact_id, 'Encore', $1::text::timestamptz FROM messages LIMIT 1";
    sqlx::query("UPDATE messages SET created_at = '2020-01-01'").execute(&pool).await?;
    for _ in 0..3 {
        sqlx::query(more).bind("2020-01-02").execute(&pool).await?;
    }
    assert!(get(&app, &uri, &agent).await?.1.contains("Résumer</button>"));
    let reader = signed_in(&app, &pool, "lecteur@example.org", "viewer").await?;
    assert_eq!(post_summary(&app, n, &reader, true).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(post_summary(&app, n, &agent, false).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(post_summary(&app, n, &agent, true).await?.0, StatusCode::OK);
    assert!(get(&app, &uri, &agent).await?.1.contains("Résumé demandé"));
    let body = "- Écran noir\n- <b>18:30</b>".to_owned();
    done(&pool, Ok(&Text { body, cut: true, numbers_differ: true })).await?;
    let colleague = signed_in(&app, &pool, "b@example.org", "agent").await?;
    let (_, html) = get(&app, &uri, &colleague).await?;
    for part in [
        "Résumé par l’IA, non relu",
        "<li>Écran noir</li>",
        "&#60;b&#62;18:30",
        "fiez-vous à l’échange",
        "une partie n’a pas été lue",
    ] {
        assert!(html.contains(part), "{part} : {html}");
    }
    assert!(!html.contains("rs-demander") && !html.contains("depuis ce résumé"), "à jour");
    let others = "un expéditeur non vérifié, a écrit";
    assert!(!html.contains(others));
    sqlx::query(
        "INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category, attached_unverified)
         SELECT id, sha256('m'), sha256('r'), 'autre@example.org', '{}', 'human', true FROM messages ORDER BY created_at DESC LIMIT 1",
    )
    .execute(&pool)
    .await?;
    assert!(get(&app, &uri, &agent).await?.1.contains(others), "un tiers a écrit : l'agent le lit");
    sqlx::query(more).bind("2030-01-01").execute(&pool).await?;
    let (_, html) = get(&app, &uri, &agent).await?;
    assert!(html.contains("rs-demander") && html.contains("depuis ce résumé"));
    assert_eq!(post_summary(&app, n, &agent, true).await?.0, StatusCode::OK);
    done(&pool, Err(Reason::Budget)).await?;
    let (_, html) = get(&app, &uri, &agent).await?;
    assert!(
        html.contains("Pas de résumé : la limite du jour") && html.contains("<li>Écran noir</li>"),
        "l'ancien reste"
    );
    // Et chaque raison a sa phrase.
    for (reason, told) in [
        (Reason::Unreadable, "ne peut pas lire cet échange"),
        (Reason::Interrupted, "L’IA a été interrompue"),
        (Reason::Unavailable, "l’IA ne répond pas"),
        (Reason::Refused, "n’a pas passé nos vérifications"),
    ] {
        assert_eq!(post_summary(&app, n, &agent, true).await?.0, StatusCode::OK);
        done(&pool, Err(reason)).await?;
        assert!(get(&app, &uri, &agent).await?.1.contains(told), "{told}");
    }
    sqlx::query("UPDATE service_settings SET ai_on = false").execute(&pool).await?;
    assert!(!get(&app, &uri, &agent).await?.1.contains("Écran noir</li>"));
    assert_eq!(post_summary(&app, n, &agent, true).await?.0, StatusCode::CONFLICT);
    Ok(())
}

/// P6-T12a : une fonction éteinte retire son bouton et refuse le geste ; les deux autres restent.
#[tokio::test]
async fn ac_p6_t12_a_use_turned_off_leaves_the_others() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true)?;
    let (n, id, agent) = ready(&pool, &app, SPANISH).await?;
    let more = "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                SELECT id, 'inbound', contact_id, 'Bonjour, mon écran est noir.' FROM conversations, generate_series(1, 5)";
    sqlx::query(more).execute(&pool).await?;
    let ask = format!("/m/{id}/translate");
    let buttons = [r#"id="ia-demander""#, ask.as_str(), r#"id="rs-demander""#];
    for (off, shown) in [
        ("{}", [true, true, true]),
        ("{drafts:off}", [false, true, true]),
        ("{translate:off}", [true, false, true]),
        ("{summary:off}", [true, true, false]),
        ("{drafts:off,translate:off,summary:off}", [false; 3]),
    ] {
        sqlx::query("UPDATE service_settings SET ai_uses = $1::text[]").bind(off).execute(&pool).await?;
        let (status, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
        assert_eq!((status, buttons.map(|one| html.contains(one))), (StatusCode::OK, shown), "{off} : {html}");
        if !shown[1] {
            assert_eq!(post(&app, n, &id, &agent, true).await?.0, StatusCode::CONFLICT, "{off}");
        }
        if !shown[2] {
            assert_eq!(post_summary(&app, n, &agent, true).await?.0, StatusCode::CONFLICT, "{off}");
        }
    }
    Ok(())
}

/// Un email montré dans sa mise en page : la traduction vient de sa version texte, l'agent le lit.
#[tokio::test]
async fn ac_p6_t3_translation_of_a_letter_says_what_was_read() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true)?;
    let (n, id, agent) = ready(&pool, &app, "El curso empieza pronto. Ver en el navegador").await?;
    assert_eq!(post(&app, n, &id, &agent, true).await?.0, StatusCode::OK);
    done(&pool, Ok(&Text { body: "Le cours commence bientôt.".into(), cut: false, numbers_differ: false })).await?;
    let warning = "Traduit d’après la version texte de cet email";
    assert!(!block(&app, n, &id, &agent).await?.ok_or("pas de bloc")?.contains(warning), "texte seul : rien à dire");
    sqlx::query("UPDATE messages SET body_html_clean = '<h1>El curso empieza pronto</h1><p>Ver en el navegador. El curso está anulado.</p>'")
        .execute(&pool)
        .await?;
    assert!(block(&app, n, &id, &agent).await?.ok_or("pas de bloc")?.contains(warning));
    Ok(())
}
