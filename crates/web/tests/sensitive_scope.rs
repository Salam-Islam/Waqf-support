//! P1-T8a : portée de lecture d'une conversation sensible, route par route (admin et personne assignée seulement).
//! Données inventées, domaines example.*.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::Timestamp;
use sqlx::PgPool;
use store::sessions;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;

fn app(pool: &PgPool) -> R<Router> {
    let settings = Settings {
        public_origin: PublicOrigin::parse(ORIGIN)?,
        client_ip: ClientIpSource::parse("proxy", &PublicOrigin::parse(ORIGIN)?)?,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
    };
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router(settings, pool.clone(), clock)?)
}

/// Session d'un agent de rôle `role` : cookie de session et de CSRF, jeton CSRF.
struct Agent {
    id: String,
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
    Ok(Agent { id, cookies: format!("{csrf}; {session}"), token })
}

async fn sensitive(pool: &PgPool, assignee: Option<&str>) -> R<i64> {
    Ok(sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id)
         INSERT INTO conversations (contact_id, channel, subject, status, status_since, sensitive, assignee_id)
         SELECT c.id, 'email', 'Confidentiel', 'open', now(), true, $1::uuid FROM c RETURNING number",
    )
    .bind(assignee)
    .fetch_one(pool)
    .await?)
}

async fn get(app: &Router, uri: &str, who: &Agent) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(Request::get(uri).header(header::COOKIE, &who.cookies).body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

async fn post_status(app: &Router, pool: &PgPool, n: i64, who: &Agent) -> R<StatusCode> {
    let version: i64 = sqlx::query_scalar("SELECT coalesce((SELECT version FROM conversations WHERE number = $1), 1)")
        .bind(n)
        .fetch_one(pool)
        .await?;
    let res = app
        .clone()
        .oneshot(
            Request::post(format!("/c/WS-{n}/status"))
                .header(header::COOKIE, &who.cookies)
                .header(header::ORIGIN, ORIGIN)
                .header("HX-CSRF", &who.token)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
                .body(Body::from(format!("version={version}&value=snooze")))?,
        )
        .await?;
    Ok(res.status())
}

async fn status_of(pool: &PgPool, n: i64) -> R<String> {
    Ok(sqlx::query_scalar("SELECT status::text FROM conversations WHERE number = $1").bind(n).fetch_one(pool).await?)
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8a_unassigned_agent_gets_404_like_unknown(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let owner = signed_in(&app, &pool, "owner@example.org", "agent").await?;
    let other = signed_in(&app, &pool, "other@example.org", "agent").await?;
    let n = sensitive(&pool, Some(&owner.id)).await?;
    let unknown = get(&app, "/c/WS-99999", &other).await?;
    let page = get(&app, &format!("/c/WS-{n}"), &other).await?;
    assert_eq!(page.0, StatusCode::NOT_FOUND);
    assert_eq!((page.0, &page.1), (unknown.0, &unknown.1), "même réponse qu'un numéro inconnu");
    let frame = get(&app, &format!("/c/WS-{n}/m/0190a8f0-0000-7000-8000-000000000001/html"), &other).await?;
    assert_eq!(frame.0, StatusCode::NOT_FOUND);
    let (_, list) = get(&app, "/inbox?view=sensitive", &other).await?;
    assert!(!list.contains("Nadia") && !list.contains(&format!("WS-{n}")), "{list}");
    // Écriture : même 404 qu'une conversation inconnue, et rien n'a changé.
    assert_eq!(post_status(&app, &pool, n, &other).await?, post_status(&app, &pool, 99999, &other).await?);
    assert_eq!(status_of(&pool, n).await?, "open");
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8a_assigned_agent_and_admin_see_sensitive(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let owner = signed_in(&app, &pool, "owner@example.org", "agent").await?;
    let admin = signed_in(&app, &pool, "admin@example.org", "admin").await?;
    let n = sensitive(&pool, Some(&owner.id)).await?;
    for who in [&owner, &admin] {
        assert_eq!(get(&app, &format!("/c/WS-{n}"), who).await?.0, StatusCode::OK);
        let (_, list) = get(&app, "/inbox?view=sensitive", who).await?;
        assert!(list.contains(&format!("WS-{n}")), "{list}");
    }
    assert_eq!(post_status(&app, &pool, n, &owner).await?, StatusCode::OK);
    assert_eq!(status_of(&pool, n).await?, "snoozed");
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8a_viewer_gets_404_even_when_assigned(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let viewer = signed_in(&app, &pool, "viewer@example.org", "viewer").await?;
    let n = sensitive(&pool, Some(&viewer.id)).await?;
    assert_eq!(get(&app, &format!("/c/WS-{n}"), &viewer).await?.0, StatusCode::NOT_FOUND);
    let (_, list) = get(&app, "/inbox", &viewer).await?;
    assert!(!list.contains(&format!("WS-{n}")), "{list}");
    Ok(())
}

async fn post(app: &Router, who: &Agent, uri: &str, body: String) -> R<(StatusCode, String)> {
    let res = app
        .clone()
        .oneshot(
            Request::post(uri)
                .header(header::COOKIE, &who.cookies)
                .header(header::ORIGIN, ORIGIN)
                .header("HX-CSRF", &who.token)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
                .body(Body::from(body))?,
        )
        .await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

async fn version_of(pool: &PgPool, n: i64) -> R<i64> {
    Ok(sqlx::query_scalar("SELECT coalesce((SELECT version FROM conversations WHERE number = $1), 1)")
        .bind(n)
        .fetch_one(pool)
        .await?)
}

/// Un message HTML dans la conversation `n`.
async fn html_message(pool: &PgPool, n: i64) -> R<String> {
    Ok(sqlx::query_scalar(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, body_html_clean)
         SELECT c.id, 'inbound', c.contact_id, 'texte', '<p>secret</p>' FROM conversations c WHERE c.number = $1
         RETURNING id::text",
    )
    .bind(n)
    .fetch_one(pool)
    .await?)
}

/// Lot précédent, test manquant (a) : la route de l'iframe d'un message d'une sensible, pour un agent non assigné,
/// répond comme pour un numéro inconnu.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8a_message_html_hidden_like_unknown(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let owner = signed_in(&app, &pool, "owner@example.org", "agent").await?;
    let other = signed_in(&app, &pool, "other@example.org", "agent").await?;
    let n = sensitive(&pool, Some(&owner.id)).await?;
    let message = html_message(&pool, n).await?;
    let own = get(&app, &format!("/c/WS-{n}/m/{message}/html"), &owner).await?;
    assert!(own.0 == StatusCode::OK && own.1.contains("secret"), "le message existe pour l'assigné");
    let hidden = get(&app, &format!("/c/WS-{n}/m/{message}/html"), &other).await?;
    let unknown = get(&app, &format!("/c/WS-99999/m/{message}/html"), &other).await?;
    assert_eq!(hidden.0, StatusCode::NOT_FOUND);
    assert_eq!(hidden, unknown, "même réponse qu'un numéro inconnu");
    Ok(())
}

/// Lot précédent, test manquant (b) : chaque route d'écriture répond, pour un agent non assigné sur une sensible,
/// exactement comme pour un numéro inconnu (statut et corps), sans rien écrire.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8a_write_routes_hide_sensitive_like_unknown(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let owner = signed_in(&app, &pool, "owner@example.org", "agent").await?;
    let other = signed_in(&app, &pool, "other@example.org", "agent").await?;
    let n = sensitive(&pool, Some(&owner.id)).await?;
    let message = html_message(&pool, n).await?;
    let tag = "0190a8f0-0000-7000-8000-0000000000aa";
    let forms = |version: i64| {
        [
            ("reply", format!("version={version}&body=Bonjour")),
            ("resend", format!("message={message}")),
            ("cancel", format!("message={message}")),
            ("assign", format!("version={version}&value={}", other.id)),
            ("priority", format!("version={version}&value=high")),
            ("tag", format!("version={version}&value={tag}")),
            ("untag", format!("version={version}&value={tag}")),
            ("status", format!("version={version}&value=resolve")),
            ("status", format!("version={version}&value=spam")),
        ]
    };
    let version = version_of(&pool, n).await?;
    let before: (String, i64) = sqlx::query_as(
        "SELECT status::text, (SELECT count(*) FROM messages)::bigint FROM conversations WHERE number = $1",
    )
    .bind(n)
    .fetch_one(&pool)
    .await?;
    for ((route, hidden), (_, unknown)) in forms(version).into_iter().zip(forms(1)) {
        let a = post(&app, &other, &format!("/c/WS-{n}/{route}"), hidden).await?;
        let b = post(&app, &other, &format!("/c/WS-99999/{route}"), unknown).await?;
        assert_eq!(a, b, "route {route} : même réponse qu'un numéro inconnu");
        assert_eq!(a.0, StatusCode::NOT_FOUND, "route {route}");
    }
    let after: (String, i64) = sqlx::query_as(
        "SELECT status::text, (SELECT count(*) FROM messages)::bigint FROM conversations WHERE number = $1",
    )
    .bind(n)
    .fetch_one(&pool)
    .await?;
    assert_eq!(before, after, "rien n'a été écrit");
    assert_eq!(version_of(&pool, n).await?, version);
    Ok(())
}

async fn in_spam(pool: &PgPool, assignee: Option<&str>, sensitive: bool) -> R<i64> {
    Ok(sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id)
         INSERT INTO conversations (contact_id, channel, subject, status, status_since, status_by_kind, sensitive, assignee_id)
         SELECT c.id, 'email', 'Douteux', 'spam', now(), 'system', $2, $1::uuid FROM c RETURNING number",
    )
    .bind(assignee)
    .bind(sensitive)
    .fetch_one(pool)
    .await?)
}

async fn audits(pool: &PgPool, action: &str) -> R<Vec<(Option<String>, String)>> {
    Ok(sqlx::query_as("SELECT actor_id::text, target FROM audit.audit_log WHERE action = $1 ORDER BY seq")
        .bind(action)
        .fetch_all(pool)
        .await?)
}

async fn conversation_uuid(pool: &PgPool, n: i64) -> R<String> {
    Ok(sqlx::query_scalar("SELECT id::text FROM conversations WHERE number = $1").bind(n).fetch_one(pool).await?)
}

async fn status_form(app: &Router, pool: &PgPool, who: &Agent, n: i64, value: &str) -> R<(StatusCode, String)> {
    let version = version_of(pool, n).await?;
    post(app, who, &format!("/c/WS-{n}/status"), format!("version={version}&value={value}")).await
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8a_spam_on_sensitive_refused_for_agent_allowed_for_admin(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let owner = signed_in(&app, &pool, "owner@example.org", "agent").await?;
    let admin = signed_in(&app, &pool, "admin@example.org", "admin").await?;
    let n = sensitive(&pool, Some(&owner.id)).await?;
    let (code, body) = status_form(&app, &pool, &owner, n, "spam").await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(body.contains("administrateur"), "{body}");
    assert_eq!(status_of(&pool, n).await?, "open");
    assert!(audits(&pool, "conversation.spam_sensitive").await?.is_empty());
    // Audit du 9 déc. 2026 (relecture du lot 4b) : la tentative refusée est inscrite, sans contenu.
    let target = format!("conversation:{}", conversation_uuid(&pool, n).await?);
    assert_eq!(audits(&pool, "conversation.sensitive_denied").await?, [(Some(owner.id.clone()), target.clone())]);
    // Une tentative répétée dans la fenêtre ne gonfle pas le journal (relecture du lot 9c).
    let (code, _) = status_form(&app, &pool, &owner, n, "spam").await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert_eq!(audits(&pool, "conversation.sensitive_denied").await?, [(Some(owner.id.clone()), target)]);
    let (code, _) = status_form(&app, &pool, &admin, n, "spam").await?;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(status_of(&pool, n).await?, "spam");
    let target = format!("conversation:{}", conversation_uuid(&pool, n).await?);
    assert_eq!(audits(&pool, "conversation.spam_sensitive").await?, [(Some(admin.id.clone()), target)]);
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8a_spam_on_normal_request_stays_open_to_agents_and_unaudited(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "agent@example.org", "agent").await?;
    let n: i64 = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id)
         INSERT INTO conversations (contact_id, channel, subject, status, status_since)
         SELECT c.id, 'email', 'Normal', 'open', now() FROM c RETURNING number",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(status_form(&app, &pool, &agent, n, "spam").await?.0, StatusCode::OK);
    assert_eq!(status_of(&pool, n).await?, "spam");
    assert!(audits(&pool, "conversation.spam_sensitive").await?.is_empty());
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8a_not_spam_admin_only_and_audited(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let owner = signed_in(&app, &pool, "owner@example.org", "agent").await?;
    let admin = signed_in(&app, &pool, "admin@example.org", "admin").await?;
    let sensitive_n = in_spam(&pool, Some(&owner.id), true).await?;
    let normal_n = in_spam(&pool, None, false).await?;
    for n in [sensitive_n, normal_n] {
        assert_eq!(status_form(&app, &pool, &owner, n, "not-spam").await?.0, StatusCode::FORBIDDEN, "agent, {n}");
        assert_eq!(status_of(&pool, n).await?, "spam");
    }
    assert!(audits(&pool, "conversation.not_spam").await?.is_empty());
    for n in [sensitive_n, normal_n] {
        assert_eq!(status_form(&app, &pool, &admin, n, "not-spam").await?.0, StatusCode::OK, "admin, {n}");
        assert_eq!(status_of(&pool, n).await?, "open");
    }
    let mut expected = Vec::new();
    for n in [sensitive_n, normal_n] {
        expected.push((Some(admin.id.clone()), format!("conversation:{}", conversation_uuid(&pool, n).await?)));
    }
    assert_eq!(audits(&pool, "conversation.not_spam").await?, expected);
    // Hors spam : refus de la table, sans audit de plus.
    assert_eq!(status_form(&app, &pool, &admin, normal_n, "not-spam").await?.0, StatusCode::CONFLICT);
    assert_eq!(audits(&pool, "conversation.not_spam").await?.len(), 2);
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8a_reassign_sensitive_admin_only_and_audited(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let owner = signed_in(&app, &pool, "owner@example.org", "agent").await?;
    let colleague = signed_in(&app, &pool, "colleague@example.org", "agent").await?;
    let admin = signed_in(&app, &pool, "admin@example.org", "admin").await?;
    let n = sensitive(&pool, Some(&owner.id)).await?;
    let assignee = |pool: PgPool| async move {
        sqlx::query_scalar::<_, Option<String>>("SELECT assignee_id::text FROM conversations WHERE number = $1")
            .bind(n)
            .fetch_one(&pool)
            .await
    };
    let version = version_of(&pool, n).await?;
    let to = format!("version={version}&value={}", colleague.id);
    let (code, body) = post(&app, &owner, &format!("/c/WS-{n}/assign"), to.clone()).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(body.contains("administrateur"), "{body}");
    assert_eq!(assignee(pool.clone()).await?, Some(owner.id.clone()));
    assert!(audits(&pool, "conversation.assign_sensitive").await?.is_empty());
    assert_eq!(post(&app, &admin, &format!("/c/WS-{n}/assign"), to).await?.0, StatusCode::OK);
    assert_eq!(assignee(pool.clone()).await?, Some(colleague.id.clone()));
    let target = format!("conversation:{}", conversation_uuid(&pool, n).await?);
    assert_eq!(audits(&pool, "conversation.assign_sensitive").await?, [(Some(admin.id.clone()), target)]);
    // La ligne d'audit dit à qui la demande a été confiée (identifiant seulement).
    let to: Option<String> = sqlx::query_scalar(
        "SELECT details->>'assignee' FROM audit.audit_log WHERE action = 'conversation.assign_sensitive'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(to, Some(colleague.id.clone()));
    // L'ancien assigné ne voit plus la demande.
    assert_eq!(get(&app, &format!("/c/WS-{n}"), &owner).await?.0, StatusCode::NOT_FOUND);
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8a_page_offers_spam_actions_by_role(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let owner = signed_in(&app, &pool, "owner@example.org", "agent").await?;
    let admin = signed_in(&app, &pool, "admin@example.org", "admin").await?;
    let sensitive_open = sensitive(&pool, Some(&owner.id)).await?;
    let sensitive_spam = in_spam(&pool, Some(&owner.id), true).await?;
    let normal_spam = in_spam(&pool, None, false).await?;
    let page = |n: i64, who: &Agent| {
        let who = who.cookies.clone();
        let (app, uri) = (app.clone(), format!("/c/WS-{n}"));
        async move {
            let res = app.oneshot(Request::get(uri).header(header::COOKIE, who).body(Body::empty())?).await?;
            Ok::<_, Box<dyn Error>>(String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?)
        }
    };
    let (spam, not_spam) = (r#"id="status-spam""#, r#"id="status-not-spam""#);
    let html = page(sensitive_open, &owner).await?;
    assert!(!html.contains(spam) && !html.contains(not_spam), "agent, sensible ouverte");
    let locked = r#"<select id="triage-assignee" name="value" disabled>"#;
    assert!(html.contains(locked), "agent, sensible : réassignation non offerte");
    let html = page(sensitive_open, &admin).await?;
    assert!(html.contains(spam) && !html.contains(not_spam), "admin, sensible ouverte");
    assert!(!html.contains(locked) && html.contains(r#"id="triage-assignee""#), "admin : réassignation offerte");
    let html = page(sensitive_spam, &owner).await?;
    assert!(!html.contains(not_spam), "agent, sensible en spam");
    let html = page(sensitive_spam, &admin).await?;
    assert!(html.contains(not_spam), "admin, sensible en spam");
    let html = page(normal_spam, &admin).await?;
    assert!(html.contains(not_spam), "admin, normale en spam");
    let agent = signed_in(&app, &pool, "agent@example.org", "agent").await?;
    let html = page(normal_spam, &agent).await?;
    assert!(!html.contains(not_spam), "agent, normale en spam");
    Ok(())
}
