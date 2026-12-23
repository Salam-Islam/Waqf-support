//! P1-T11a : tri d'une conversation depuis sa page (statut, assignation, priorité). Données inventées, domaines example.*.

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

/// Destination d'une réponse acceptée : `HX-Redirect` (autre page), ou la page relue sans rechargement (`HX-Location`,
/// P1-T20c).
fn destination(headers: &header::HeaderMap) -> Option<String> {
    if let Some(to) = headers.get("hx-redirect") {
        return to.to_str().ok().map(str::to_owned);
    }
    let location: serde_json::Value = serde_json::from_slice(headers.get("hx-location")?.as_bytes()).ok()?;
    location.get("path")?.as_str().map(str::to_owned)
}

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
        allowed_links: domain::response::AllowedLinks::default(),
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    };
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router(settings, pool.clone(), clock)?)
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

/// Version lue dans le formulaire de la page.
async fn form_version(app: &Router, n: i64, who: &Agent) -> R<String> {
    let (_, html) = get(app, &format!("/c/WS-{n}"), who).await?;
    let after = html.split(r#"name="version" value=""#).nth(1).ok_or("pas de formulaire")?;
    Ok(after.split('"').next().ok_or("version mal formée")?.to_owned())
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

fn form(version: &str, value: &str) -> String {
    format!("version={version}&value={value}")
}

/// Un autre agent de rôle `role` (sans session) ; renvoie son identifiant.
async fn other_agent(pool: &PgPool, email: &str, name: &str, role: &str, disabled: bool) -> R<String> {
    Ok(sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role, disabled_at) VALUES ($1, $2, $3::agent_role, CASE WHEN $4 THEN now() END)
         RETURNING id::text",
    )
    .bind(email)
    .bind(name)
    .bind(role)
    .bind(disabled)
    .fetch_one(pool)
    .await?)
}

/// (statut, priorité, assigné, version) de la conversation.
async fn row(pool: &PgPool, n: i64) -> R<(String, String, Option<String>, i64)> {
    Ok(sqlx::query_as(
        "SELECT status::text, priority::text, assignee_id::text, version FROM conversations WHERE number = $1",
    )
    .bind(n)
    .fetch_one(pool)
    .await?)
}

async fn events(pool: &PgPool, kind: &str) -> R<Vec<serde_json::Value>> {
    Ok(sqlx::query_scalar("SELECT payload FROM conversation_events WHERE type = $1 ORDER BY id")
        .bind(kind)
        .fetch_all(pool)
        .await?)
}

/// Deux agents agissent sur la même version : le premier réussit, le second reçoit 409 (page périmée) et rien n'est écrit.
#[tokio::test]
async fn ac_p1_t11_assign_stale_version_conflict() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let (first, second) = (
        other_agent(&pool, "b@example.org", "Bilal", "agent", false).await?,
        other_agent(&pool, "c@example.org", "Chaïma", "agent", false).await?,
    );
    let version = form_version(&app, n, &agent).await?;
    let (code, redirect, _) = post(&app, n, "assign", &agent, form(&version, &first), true).await?;
    assert_eq!((code, redirect.as_deref()), (StatusCode::OK, Some(format!("/c/WS-{n}").as_str())));
    let after = row(&pool, n).await?;
    assert_eq!((after.2.as_deref(), after.3), (Some(first.as_str()), 1));
    let (code, redirect, body) = post(&app, n, "assign", &agent, form(&version, &second), true).await?;
    assert_eq!((code, redirect), (StatusCode::CONFLICT, None));
    assert!(body.contains("a changé depuis l'ouverture"), "{body}");
    assert_eq!(row(&pool, n).await?, after, "rien n'est écrit sur une page périmée");
    // La page rechargée dit l'assigné courant, et ses formulaires portent la nouvelle version.
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert!(html.contains(" · <bdi>Bilal</bdi></span>"), "{html}");
    let fresh = form_version(&app, n, &agent).await?;
    assert_eq!(post(&app, n, "assign", &agent, form(&fresh, &second), true).await?.0, StatusCode::OK);
    assert_eq!(row(&pool, n).await?.2.as_deref(), Some(second.as_str()));
    Ok(())
}

/// Seuls les agents actifs dont le rôle traite les conversations peuvent recevoir une conversation.
#[tokio::test]
async fn ac_p1_t11_assign_only_to_active_handlers() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let version = form_version(&app, n, &agent).await?;
    let viewer = other_agent(&pool, "v@example.org", "Lecteur", "viewer", false).await?;
    let gone = other_agent(&pool, "g@example.org", "Parti", "agent", true).await?;
    for target in [viewer.as_str(), gone.as_str(), "0190a8f0-0000-7000-8000-0000000000ff"] {
        let (code, _, body) = post(&app, n, "assign", &agent, form(&version, target), true).await?;
        assert_eq!(code, StatusCode::CONFLICT, "{target}");
        assert!(body.contains("ne peut pas recevoir"), "{body}");
    }
    for bad in ["", "pas-un-uuid", "0190a8f0-0000-7000-8000-0000000000ff%0A"] {
        assert_eq!(
            post(&app, n, "assign", &agent, form(&version, bad), true).await?.0,
            StatusCode::BAD_REQUEST,
            "{bad:?}"
        );
    }
    assert_eq!(row(&pool, n).await?.2, None);
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert!(!html.contains("Lecteur") && !html.contains("Parti"), "{html}");
    assert!(events(&pool, "Assigned").await?.is_empty());
    Ok(())
}

/// Audit du 22 déc. 2026 (D-4) : une demande assignée se rend à l'équipe depuis sa page ; sans assigné, le choix n'est
/// pas offert et le geste est refusé. L'ancien assigné reste lisible au journal, par son identifiant.
#[tokio::test]
async fn ac_p1_t11_unassign_from_the_page() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let n = conversation(&pool).await?;
    let choice = "<button>Remettre dans Libres</button>";
    assert!(!get(&app, &format!("/c/WS-{n}"), &agent).await?.1.contains(choice), "rien à retirer");
    let version = form_version(&app, n, &agent).await?;
    assert_eq!(post(&app, n, "assign", &agent, form(&version, "none"), true).await?.0, StatusCode::CONFLICT);
    let other = other_agent(&pool, "b@example.org", "Bilal", "agent", false).await?;
    assert_eq!(post(&app, n, "assign", &agent, form(&version, &other), true).await?.0, StatusCode::OK);
    assert!(get(&app, &format!("/c/WS-{n}"), &agent).await?.1.contains(choice));
    let version = form_version(&app, n, &agent).await?;
    assert_eq!(post(&app, n, "assign", &viewer, form(&version, "none"), true).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(post(&app, n, "assign", &agent, form(&version, "none"), true).await?.0, StatusCode::OK);
    assert_eq!(row(&pool, n).await?.2, None);
    assert_eq!(events(&pool, "Unassigned").await?, [serde_json::json!({ "agent_id": other })]);
    Ok(())
}

/// L'assigné parti (demande déjà résolue, qui garde son nom) reste écrit dans l'en-tête, et la demande peut
/// être remise à l'équipe ; il n'est pas proposé dans « Passer à ».
#[tokio::test]
async fn ac_p1_t11_gone_assignee_stays_shown() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let other = other_agent(&pool, "b@example.org", "Bilal", "agent", false).await?;
    sqlx::query("UPDATE conversations SET assignee_id = $1::uuid, status = 'resolved', status_by_kind = 'system' WHERE number = $2")
        .bind(&other)
        .bind(n)
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid").bind(&other).execute(&pool).await?;
    let page = get(&app, &format!("/c/WS-{n}"), &agent).await?.1;
    let statut = page.split_once("<span class=\"statut\">").ok_or("état")?.1.split_once("</p>").ok_or("fin")?.0;
    assert!(statut.contains("<bdi>Bilal</bdi>"), "{statut}");
    assert!(page.contains("<button>Remettre dans Libres</button>"));
    assert!(!page.contains(&format!("id=\"pass-{other}\"")), "un compte parti ne reçoit plus de demande");
    Ok(())
}

/// Les actions de statut suivent la table d'états du domaine.
#[tokio::test]
async fn ac_p1_t11_status_actions_follow_domain_table() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let act = |value: &'static str| {
        let (app, agent, pool) = (app.clone(), &agent, pool.clone());
        async move {
            let version = form_version(&app, n, agent).await?;
            let (code, _, body) = post(&app, n, "status", agent, form(&version, value), true).await?;
            Ok::<_, Box<dyn Error>>((code, body, row(&pool, n).await?.0))
        }
    };
    assert_eq!(act("resolve").await?.2, "resolved");
    assert_eq!(act("reopen").await?.2, "open");
    let until: i64 = {
        assert_eq!(act("snooze").await?.2, "snoozed");
        sqlx::query_scalar("SELECT (extract(epoch FROM snoozed_until) * 1000000)::bigint FROM conversations")
            .fetch_one(&pool)
            .await?
    };
    assert_eq!(until, NOW + 86_400 * 1_000_000);
    assert_eq!(act("unsnooze").await?.2, "open");
    // Refus sans effet : action impossible depuis ce statut, mot inconnu.
    let (code, body, status) = act("reopen").await?;
    assert_eq!((code, status.as_str()), (StatusCode::CONFLICT, "open"));
    assert!(body.contains("pas possible"), "{body}");
    assert_eq!(act("delete").await?.0, StatusCode::BAD_REQUEST);
    assert_eq!(act("RESOLVE").await?.0, StatusCode::BAD_REQUEST);
    assert_eq!(act("spam").await?.2, "spam");
    // Chaque changement est un événement du journal, au nom de l'agent.
    let changed = events(&pool, "StatusChanged").await?;
    assert_eq!(changed.len(), 5);
    Ok(())
}

/// La priorité : quatre valeurs exactes ; l'événement ne contient que la valeur ; la même valeur est refusée.
#[tokio::test]
async fn ac_p1_t11_priority_event_without_personal_data() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let version = form_version(&app, n, &agent).await?;
    assert_eq!(post(&app, n, "priority", &agent, form(&version, "urgent"), true).await?.0, StatusCode::OK);
    let after = row(&pool, n).await?;
    assert_eq!((after.1.as_str(), after.3), ("urgent", 1));
    assert_eq!(events(&pool, "PriorityChanged").await?, vec![serde_json::json!({ "priority": "urgent" })]);
    let fresh = form_version(&app, n, &agent).await?;
    let (code, _, body) = post(&app, n, "priority", &agent, form(&fresh, "urgent"), true).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(body.contains("déjà le cas"), "{body}");
    for bad in ["", "Urgent", "critical", "3", "urgent%20"] {
        assert_eq!(
            post(&app, n, "priority", &agent, form(&fresh, bad), true).await?.0,
            StatusCode::BAD_REQUEST,
            "{bad:?}"
        );
    }
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert!(html.contains(r#"<option value="urgent" selected>urgente</option>"#), "{html}");
    assert_eq!(row(&pool, n).await?, after);
    Ok(())
}

/// Un `viewer` ne voit pas le tri et reçoit 403 ; sans jeton CSRF, 403 aussi ; formulaire mal formé : 400.
#[tokio::test]
async fn ac_p1_t11_viewer_cannot_change_status() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let version = form_version(&app, n, &agent).await?;
    for (route, value) in
        [("status", "resolve"), ("priority", "high"), ("assign", "0190a8f0-0000-7000-8000-0000000000ff")]
    {
        assert_eq!(
            post(&app, n, route, &viewer, form(&version, value), true).await?.0,
            StatusCode::FORBIDDEN,
            "{route}"
        );
        assert_eq!(
            post(&app, n, route, &agent, form(&version, value), false).await?.0,
            StatusCode::FORBIDDEN,
            "{route}"
        );
        for malformed in [
            format!("version={version}"),
            format!("value={value}"),
            format!("version={version}&value={value}&x=1"),
            format!("version=1&version=2&value={value}"),
            format!("version=-1&value={value}"),
        ] {
            assert_eq!(post(&app, n, route, &agent, malformed, true).await?.0, StatusCode::BAD_REQUEST, "{route}");
        }
    }
    assert_eq!(row(&pool, n).await?, ("open".to_owned(), "normal".to_owned(), None, 0));
    assert!(!get(&app, &format!("/c/WS-{n}"), &viewer).await?.1.contains("/priority"));
    Ok(())
}

/// POST comme `post`, depuis la page `current` (htmx envoie son adresse dans `HX-Current-URL`) ; renvoie (statut, `HX-Redirect`, corps).
async fn post_from(
    app: &Router,
    n: i64,
    route: &str,
    who: &Agent,
    form: String,
    current: &str,
) -> R<(StatusCode, Option<String>, String)> {
    let req = Request::post(format!("/c/WS-{n}/{route}"))
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
        .header("HX-CSRF", &who.token)
        .header("HX-Current-URL", current)
        .body(Body::from(form))?;
    let res = app.clone().oneshot(req).await?;
    let status = res.status();
    let redirect = destination(res.headers());
    Ok((status, redirect, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// P1-T8d : une action faite depuis `/c/WS-n?view=pending` revient sur la même vue (statut, assignation, priorité).
#[tokio::test]
async fn ac_p1_t8d_action_keeps_view() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let other = other_agent(&pool, "b@example.org", "Bilal", "agent", false).await?;
    let from = format!("{ORIGIN}/c/WS-{n}?view=pending");
    let expected = format!("/c/WS-{n}?view=pending");
    for (route, value) in [("priority", "high".to_owned()), ("assign", other), ("status", "snooze".to_owned())] {
        let version = form_version(&app, n, &agent).await?;
        let (code, redirect, _) = post_from(&app, n, route, &agent, form(&version, &value), &from).await?;
        assert_eq!((code, redirect.as_deref()), (StatusCode::OK, Some(expected.as_str())), "{route}");
    }
    Ok(())
}

/// Une vue inconnue, ou réservée à un rôle qui ne la lit pas, n'est jamais recopiée : pas de `view`, rien dans la réponse.
#[tokio::test]
async fn ac_p1_t8d_action_ignores_unknown_view() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let plain = format!("/c/WS-{n}");
    let unknown = [
        format!("{ORIGIN}/c/WS-{n}?view=evil.example.com"),
        format!("{ORIGIN}/c/WS-{n}?view=%2F%2Fevil.example.com%0d%0aX-Injected%3A1"),
        "pas une adresse".to_owned(),
        String::new(),
    ];
    for from in unknown {
        let version = form_version(&app, n, &agent).await?;
        let value = if row(&pool, n).await?.1 == "high" { "normal" } else { "high" };
        let (code, redirect, body) = post_from(&app, n, "priority", &agent, form(&version, value), &from).await?;
        assert_eq!((code, redirect.as_deref()), (StatusCode::OK, Some(plain.as_str())), "{from}");
        assert!(!body.contains("evil") && !body.contains("Injected"), "{body}");
    }
    // Une vue connue est gardée (valeur réécrite par l'énumération).
    let version = form_version(&app, n, &agent).await?;
    let from = format!("{ORIGIN}/c/WS-{n}?view=pending");
    let (_, redirect, _) = post_from(&app, n, "priority", &agent, form(&version, "urgent"), &from).await?;
    assert_eq!(redirect, Some(format!("/c/WS-{n}?view=pending")));
    Ok(())
}

/// P1-T13c3 : la langue de la demande se lit dans « Détails » (inconnue tant que rien ne l'a fixée) et l'agent la
/// corrige : un code de la liste seulement, événement `LanguageChanged` à son nom et ligne d'audit, sans autre donnée.
/// Même langue : 409 sans rien écrire. Un `viewer` la lit sans pouvoir la changer.
#[tokio::test]
async fn ac_p1_t13c_agent_can_correct_language_audited() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let n = conversation(&pool).await?;
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert!(html.contains(r#"<select id="triage-language" name="value">"#), "{html}");
    assert!(html.contains(r#"<option value="" disabled selected>Inconnue</option>"#), "{html}");
    let version = form_version(&app, n, &agent).await?;
    for bad in ["", "AR", "ar-MA", "fa", "xx", "ar%20"] {
        let code = post(&app, n, "language", &agent, form(&version, bad), true).await?.0;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{bad:?}");
    }
    assert_eq!(post(&app, n, "language", &viewer, form(&version, "ar"), true).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(post(&app, n, "language", &agent, form(&version, "ar"), true).await?.0, StatusCode::OK);
    let (language, version_after): (Option<String>, i64) =
        sqlx::query_as("SELECT language, version FROM conversations WHERE number = $1")
            .bind(n)
            .fetch_one(&pool)
            .await?;
    assert_eq!((language.as_deref(), version_after), (Some("ar"), 1));
    assert_eq!(events(&pool, "LanguageChanged").await?, vec![serde_json::json!({ "language": "ar" })]);
    let actor: (String, Option<String>) =
        sqlx::query_as("SELECT actor_kind, actor_id::text FROM conversation_events WHERE type = 'LanguageChanged'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(actor.0, "agent");
    let audit: Vec<(String, Option<String>, serde_json::Value)> = sqlx::query_as(
        "SELECT action, actor_id::text, details FROM audit.audit_log WHERE action = 'conversation.language_set'",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(audit, vec![("conversation.language_set".to_owned(), actor.1, serde_json::json!({ "language": "ar" }))]);
    let fresh = form_version(&app, n, &agent).await?;
    let (code, _, body) = post(&app, n, "language", &agent, form(&fresh, "ar"), true).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(body.contains("déjà le cas"), "{body}");
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert!(html.contains(r#"<option value="ar" lang="ar" selected>العربية</option>"#), "{html}");
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &viewer).await?;
    assert!(
        html.contains(r#"<dd><bdi lang="ar">العربية</bdi></dd>"#) && !html.contains(&format!("WS-{n}/language")),
        "{html}"
    );
    // Une langue hors de la liste (écrite avant elle) s'affiche par son code, sans être proposée ; seule une forme
    // canonique entre en base (migration 0033).
    sqlx::query("UPDATE conversations SET language = 'fa' WHERE number = $1").bind(n).execute(&pool).await?;
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert!(html.contains(r#"<option value="" disabled selected>fa</option>"#), "{html}");
    assert!(!html.contains(r#"<option value="fa""#), "{html}");
    for bad in ["AR", "ar-MA", "a", "arab", ""] {
        let refused = sqlx::query("UPDATE conversations SET language = $2 WHERE number = $1").bind(n).bind(bad);
        assert!(refused.execute(&pool).await.is_err(), "{bad:?}");
    }
    Ok(())
}

/// P1-T20b : « Reporter » propose plusieurs délais (durées écoulées, F-CONV-4) ; « snooze » seul reste 24 h (touche z).
/// Un délai qui n'est pas dans la liste est refusé sans effet. La page dit jusqu'à quand la demande est reportée.
#[tokio::test]
async fn ac_p1_t20_snooze_for_a_chosen_duration() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let (_, page) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    for value in ["snooze-1h", "snooze-4h", "snooze", "snooze-3d", "snooze-7d"] {
        assert!(page.contains(&format!(r#"name="value" value="{value}""#)), "choix {value} absent");
    }
    let until = || async {
        Ok::<i64, Box<dyn Error>>(
            sqlx::query_scalar("SELECT (extract(epoch FROM snoozed_until) * 1000000)::bigint FROM conversations")
                .fetch_one(&pool)
                .await?,
        )
    };
    for (value, secs) in [("snooze-1h", 3_600), ("snooze-4h", 14_400), ("snooze-3d", 259_200), ("snooze-7d", 604_800)] {
        let version = form_version(&app, n, &agent).await?;
        let (code, redirect, _) = post(&app, n, "status", &agent, form(&version, value), true).await?;
        assert_eq!((code, redirect.is_some()), (StatusCode::OK, true), "{value}");
        assert_eq!(until().await?, NOW + secs * 1_000_000, "{value}");
        let (_, page) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
        // Échéance écrite en UTC dans l'attribut `datetime` (le script l'affiche dans le fuseau du navigateur).
        let expected: String = sqlx::query_scalar(
            "SELECT to_char(snoozed_until AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI\"Z\"') FROM conversations",
        )
        .fetch_one(&pool)
        .await?;
        assert!(page.contains("class=\"snoozed-until\""), "échéance absente");
        assert!(page.contains(&format!("datetime=\"{expected}\"")), "{value} : {page}");
        let version = form_version(&app, n, &agent).await?;
        assert_eq!(post(&app, n, "status", &agent, form(&version, "unsnooze"), true).await?.0, StatusCode::OK);
    }
    let version = form_version(&app, n, &agent).await?;
    for bad in ["snooze-2h", "snooze-0", "snooze-1h ", "snooze-99999d"] {
        assert_eq!(
            post(&app, n, "status", &agent, form(&version, bad), true).await?.0,
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }
    assert_eq!(row(&pool, n).await?.0, "open");
    Ok(())
}

/// Essai du 15 déc. : après « Résoudre », l'agent restait sur la demande fermée et devait revenir à la liste. Comme dans
/// Intercom, résoudre, reporter ou classer en spam ouvre la demande suivante de la même vue (filtres gardés) ; sans
/// suivante, on reste sur la demande. Le numéro suivant vient de la liste affichée et passe par le même contrôle que
/// l'adresse de la page (`ConversationNumber`).
#[tokio::test]
async fn ac_p1_t20_resolve_opens_the_next_request() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let m: i64 = sqlx::query_scalar(
        "INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
         SELECT contact_id, mailbox_id, channel, 'Deuxième', 'open', now() FROM conversations WHERE number = $1
         RETURNING number",
    )
    .bind(n)
    .fetch_one(&pool)
    .await?;
    let (_, page) = get(&app, &format!("/c/WS-{n}?view=open"), &agent).await?;
    let resolve = page.split("<button id=\"status-resolve\"").next().ok_or("bouton Résoudre")?;
    let resolve = resolve.rsplit("<form").next().ok_or("formulaire")?;
    assert!(resolve.contains(&format!("<input type=\"hidden\" name=\"next\" value=\"WS-{m}\">")), "{resolve}");
    let from = format!("{ORIGIN}/c/WS-{n}?view=open");
    let version = form_version(&app, n, &agent).await?;
    // Mal formés (`ConversationNumber::parse`), et un second `next` (doublon refusé par `fields`).
    for bad in ["WS-0", "ws-1", "WS-01", "WS-1%0D%0ALocation:x", "%2Fadmin", "WS-1&next=WS-2"] {
        let body = format!("{}&next={bad}", form(&version, "resolve"));
        assert_eq!(post_from(&app, n, "status", &agent, body, &from).await?.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    // Reporter ouvre aussi la suivante ; réveiller (la demande reste dans la vue) ne le peut pas.
    let body = format!("{}&next=WS-{m}", form(&version, "snooze-1h"));
    let (code, redirect, _) = post_from(&app, n, "status", &agent, body, &from).await?;
    assert_eq!((code, redirect), (StatusCode::OK, Some(format!("/c/WS-{m}?view=open"))));
    let version = form_version(&app, n, &agent).await?;
    let body = format!("{}&next=WS-{m}", form(&version, "unsnooze"));
    assert_eq!(post_from(&app, n, "status", &agent, body, &from).await?.0, StatusCode::BAD_REQUEST, "réveiller");
    // Version mal écrite, même lisible comme nombre : signe « + » ou plus de 19 chiffres (zéros devant).
    for bad in [format!("%2B{version}"), format!("{version:0>20}")] {
        let body = format!("{}&next=WS-{m}", form(&bad, "resolve"));
        assert_eq!(post_from(&app, n, "status", &agent, body, &from).await?.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    // Une autre route que le statut ne prend pas de suivante.
    let other = other_agent(&pool, "b@example.org", "Bilal", "agent", false).await?;
    let body = format!("{}&next=WS-{m}", form(&version, &other));
    assert_eq!(post_from(&app, n, "assign", &agent, body, &from).await?.0, StatusCode::BAD_REQUEST, "assigner");
    assert_eq!(post(&app, n, "status", &agent, form(&version, "unsnooze"), true).await?.0, StatusCode::OK);
    assert_eq!(row(&pool, n).await?.0, "open");
    // Dernière ligne de la liste (réveillée, elle passe après m) : la suivante est celle d'avant.
    let (_, page) = get(&app, &format!("/c/WS-{n}?view=open"), &agent).await?;
    assert!(page.contains(&format!("<input type=\"hidden\" name=\"next\" value=\"WS-{m}\">")), "{page}");
    let version = form_version(&app, n, &agent).await?;
    let body = format!("{}&next=WS-{m}", form(&version, "resolve"));
    let (code, redirect, _) = post_from(&app, n, "status", &agent, body, &from).await?;
    let expected = format!("/c/WS-{m}?view=open");
    assert_eq!((code, redirect.as_deref()), (StatusCode::OK, Some(expected.as_str())));
    assert_eq!(row(&pool, n).await?.0, "resolved");
    // Plus aucune autre demande dans la vue : pas de suivante, on reste sur la demande.
    let (_, page) = get(&app, &format!("/c/WS-{m}?view=open"), &agent).await?;
    assert!(!page.contains("name=\"next\""), "{page}");
    // Classer en spam ouvre aussi la demande donnée.
    let version = form_version(&app, m, &agent).await?;
    let body = format!("{}&next=WS-{n}", form(&version, "spam"));
    let (code, redirect, _) =
        post_from(&app, m, "status", &agent, body, &format!("{ORIGIN}/c/WS-{m}?view=open")).await?;
    assert_eq!((code, redirect), (StatusCode::OK, Some(format!("/c/WS-{n}?view=open"))));
    Ok(())
}

/// POST depuis la page `current` ; renvoie le statut et les en-têtes `HX-Redirect` et `HX-Location` bruts.
async fn post_raw(
    app: &Router,
    n: i64,
    route: &str,
    who: &Agent,
    form: String,
    current: &str,
) -> R<(StatusCode, Option<String>, Option<serde_json::Value>)> {
    let req = Request::post(format!("/c/WS-{n}/{route}"))
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
        .header("HX-CSRF", &who.token)
        .header("HX-Current-URL", current)
        .body(Body::from(form))?;
    let res = app.clone().oneshot(req).await?;
    let redirect = res.headers().get("hx-redirect").and_then(|v| v.to_str().ok()).map(str::to_owned);
    let location = match res.headers().get("hx-location") {
        Some(value) => Some(serde_json::from_slice(value.as_bytes())?),
        None => None,
    };
    Ok((res.status(), redirect, location))
}

/// P1-T20c : un changement du panneau (priorité, assignation, langue, étiquette) ou un statut qui garde la demande
/// ouverte à l'écran relit la page sans la recharger : `HX-Location` vers la même adresse (vue gardée), fusionnée dans
/// `#main` (morph : champ de réponse, défilement et panneau ouvert intacts), adresse remplacée et non empilée. Jamais
/// de `HX-Redirect`, qui recharge tout.
#[tokio::test]
async fn ac_p1_t20_panel_change_saved_without_reload() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let other = other_agent(&pool, "b@example.org", "Bilal", "agent", false).await?;
    let from = format!("{ORIGIN}/c/WS-{n}?view=pending");
    let path = format!("/c/WS-{n}?view=pending");
    let expected = serde_json::json!({
        "path": path, "target": "#main", "select": "#main", "swap": "outerMorph", "replace": path,
    });
    for (route, value) in [
        ("priority", "high".to_owned()),
        ("assign", other),
        ("language", "ar".to_owned()),
        ("status", "resolve".to_owned()),
    ] {
        let version = form_version(&app, n, &agent).await?;
        let (code, redirect, location) = post_raw(&app, n, route, &agent, form(&version, &value), &from).await?;
        assert_eq!((code, redirect, location), (StatusCode::OK, None, Some(expected.clone())), "{route}");
    }
    assert_eq!(row(&pool, n).await?.0, "resolved");
    Ok(())
}

/// P1-T20c : une action qui ouvre la demande suivante (`next`) change de page : elle garde `HX-Redirect`.
#[tokio::test]
async fn ac_p1_t20_next_request_still_changes_page() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let m: i64 = sqlx::query_scalar(
        "INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
         SELECT contact_id, mailbox_id, channel, 'Deuxième', 'open', now() FROM conversations WHERE number = $1
         RETURNING number",
    )
    .bind(n)
    .fetch_one(&pool)
    .await?;
    let version = form_version(&app, n, &agent).await?;
    let body = format!("{}&next=WS-{m}", form(&version, "resolve"));
    let (code, redirect, location) = post_raw(&app, n, "status", &agent, body, &format!("{ORIGIN}/c/WS-{n}")).await?;
    assert_eq!((code, redirect, location), (StatusCode::OK, Some(format!("/c/WS-{m}")), None));
    Ok(())
}
