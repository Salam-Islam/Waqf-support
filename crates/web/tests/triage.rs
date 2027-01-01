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
    assert_eq!((code, redirect), (StatusCode::OK, Some(format!("/c/WS-{n}?fait=assign&vers={first}"))));
    let after = row(&pool, n).await?;
    assert_eq!((after.2.as_deref(), after.3), (Some(first.as_str()), 1));
    let (code, redirect, body) = post(&app, n, "assign", &agent, form(&version, &second), true).await?;
    assert_eq!((code, redirect), (StatusCode::CONFLICT, None));
    assert!(body.contains("a changé depuis l'ouverture"), "{body}");
    assert_eq!(row(&pool, n).await?, after, "rien n'est écrit sur une page périmée");
    // La page rechargée dit l'assigné courant, et ses formulaires portent la nouvelle version.
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert!(html.contains("<bdi>Bilal</bdi></span></span>"), "{html}");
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
    assert_eq!(act("resolve&confirm=1").await?.2, "resolved");
    assert_eq!(act("reopen").await?.2, "open");
    let until: i64 = {
        assert_eq!(act("snooze-24h").await?.2, "snoozed");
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
    let passed = format!("&fait=assign&vers={other}");
    for (route, value, done) in [
        ("priority", "high".to_owned(), ""),
        ("assign", other.clone(), passed.as_str()),
        ("status", "snooze-24h".to_owned(), "&fait=snooze"),
    ] {
        let expected = format!("/c/WS-{n}?view=pending{done}");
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
    assert!(html.contains(r#"<select id="triage-language" name="value" class="calme">"#), "{html}");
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

/// P1-T20b : « Reporter » propose plusieurs délais (durées écoulées, F-CONV-4) ; la touche z
/// prend l'habituel. Une valeur mal écrite ou hors des bornes est refusée sans effet. La page dit jusqu'à quand la demande est reportée.
#[tokio::test]
async fn ac_p1_t20_snooze_for_a_chosen_duration() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let (_, page) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    for value in ["snooze-1h", "snooze-4h", "snooze-24h", "snooze-72h", "snooze-168h"] {
        assert!(page.contains(&format!(r#"name="value" value="{value}""#)), "choix {value} absent");
    }
    let until = || async {
        Ok::<i64, Box<dyn Error>>(
            sqlx::query_scalar("SELECT (extract(epoch FROM snoozed_until) * 1000000)::bigint FROM conversations")
                .fetch_one(&pool)
                .await?,
        )
    };
    // La dernière n'est pas au menu : une page ouverte avant un changement des réglages l'envoie encore (P2-T40a).
    for (value, secs) in [("snooze-1h", 3_600), ("snooze-24h", 86_400), ("snooze-168h", 604_800), ("snooze-5h", 18_000)]
    {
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
    for bad in ["snooze", "snooze-0h", "snooze-01h", "snooze-+1h", "snooze-1h ", "snooze-1d", "snooze-2161h"] {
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
/// Intercom, résoudre, mettre en pause ou classer en spam mène à la demande suivante de la même vue (filtres gardés) :
/// depuis P1-T22f, la page le dit et la propose (`suite`) au lieu d'y sauter, pour laisser annuler. Le numéro suivant vient de la liste affichée et passe par le même contrôle que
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
    // Mettre en pause propose aussi la suivante ; reprendre (la demande reste dans la vue) ne le peut pas.
    let body = format!("{}&next=WS-{m}", form(&version, "snooze-1h"));
    let (code, redirect, _) = post_from(&app, n, "status", &agent, body, &from).await?;
    assert_eq!((code, redirect), (StatusCode::OK, Some(format!("/c/WS-{n}?view=open&fait=snooze&suite=WS-{m}"))));
    let version = form_version(&app, n, &agent).await?;
    let body = format!("{}&next=WS-{m}", form(&version, "unsnooze"));
    assert_eq!(post_from(&app, n, "status", &agent, body, &from).await?.0, StatusCode::BAD_REQUEST, "réveiller");
    // Version mal écrite, même lisible comme nombre : signe « + » ou plus de 19 chiffres (zéros devant).
    for bad in [format!("%2B{version}"), format!("{version:0>20}")] {
        let body = format!("{}&next=WS-{m}", form(&bad, "resolve"));
        assert_eq!(post_from(&app, n, "status", &agent, body, &from).await?.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    // Un changement du panneau, ou se l'assigner, laisse travailler sur la demande : pas de suivante.
    let me: String =
        sqlx::query_scalar("SELECT id::text FROM agents WHERE email = 'a@example.org'").fetch_one(&pool).await?;
    for (route, value) in [("priority", "high"), ("assign", me.as_str())] {
        let body = format!("{}&next=WS-{m}", form(&version, value));
        assert_eq!(post_from(&app, n, route, &agent, body, &from).await?.0, StatusCode::BAD_REQUEST, "{route}");
    }
    assert_eq!(post(&app, n, "status", &agent, form(&version, "unsnooze"), true).await?.0, StatusCode::OK);
    assert_eq!(row(&pool, n).await?.0, "open");
    // Dernière ligne de la liste (réveillée, elle passe après m) : la suivante est celle d'avant.
    let (_, page) = get(&app, &format!("/c/WS-{n}?view=open"), &agent).await?;
    assert!(page.contains(&format!("<input type=\"hidden\" name=\"next\" value=\"WS-{m}\">")), "{page}");
    let version = form_version(&app, n, &agent).await?;
    let body = format!("{}&next=WS-{m}", form(&version, "resolve&confirm=1"));
    let (code, redirect, _) = post_from(&app, n, "status", &agent, body, &from).await?;
    let expected = format!("/c/WS-{n}?view=open&fait=resolve&suite=WS-{m}");
    assert_eq!((code, redirect.as_deref()), (StatusCode::OK, Some(expected.as_str())));
    assert_eq!(row(&pool, n).await?.0, "resolved");
    // Plus aucune autre demande dans la vue : pas de suivante, on reste sur la demande.
    let (_, page) = get(&app, &format!("/c/WS-{m}?view=open"), &agent).await?;
    assert!(!page.contains("name=\"next\""), "{page}");
    // Classer en spam propose aussi la demande donnée.
    let version = form_version(&app, m, &agent).await?;
    let body = format!("{}&next=WS-{n}", form(&version, "spam"));
    let (code, redirect, _) =
        post_from(&app, m, "status", &agent, body, &format!("{ORIGIN}/c/WS-{m}?view=open")).await?;
    assert_eq!((code, redirect), (StatusCode::OK, Some(format!("/c/WS-{m}?view=open&fait=spam&suite=WS-{n}"))));
    Ok(())
}

/// P1-T22f : une demande hors de la page chargée de la liste (file longue), ou dernière d'une page qui a une suite,
/// propose la tête de la liste : le bandeau n'est jamais sans suivante tant qu'il reste une demande.
#[tokio::test]
async fn ac_p1_t22_next_is_the_head_when_the_queue_is_long() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let first = conversation(&pool).await?;
    let page = i64::from(domain::limits::INBOX_PAGE_MAX);
    sqlx::query(
        "INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
         SELECT contact_id, mailbox_id, channel, 'Suite ' || i, 'open', now() + i * interval '1 minute'
         FROM conversations, generate_series(1, $2) AS i WHERE number = $1",
    )
    .bind(first)
    .bind(page)
    .execute(&pool)
    .await?;
    sqlx::query("UPDATE conversations SET updated_at = 'epoch'::timestamptz + number * interval '1 minute'")
        .execute(&pool)
        .await?;
    let next = |n: i64| format!("<input type=\"hidden\" name=\"next\" value=\"WS-{n}\">");
    for (open, expected) in [(first, first + 1), (first + page - 1, first), (first + page, first)] {
        let (_, html) = get(&app, &format!("/c/WS-{open}?view=open"), &agent).await?;
        assert!(html.contains(&next(expected)), "WS-{open} : {html}");
    }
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
    let passed = format!("&fait=assign&vers={other}");
    // Un geste qui clôt ou transmet ajoute son bandeau (P1-T22f).
    for (route, value, done) in [
        ("priority", "high".to_owned(), ""),
        ("assign", other.clone(), passed.as_str()),
        ("language", "ar".to_owned(), ""),
        ("status", "resolve&confirm=1".to_owned(), "&fait=resolve"),
    ] {
        let path = format!("{path}{done}");
        let expected = serde_json::json!({
            "path": path, "target": "#main", "select": "#main", "swap": "outerMorph", "replace": path,
        });
        let version = form_version(&app, n, &agent).await?;
        let (code, redirect, location) = post_raw(&app, n, route, &agent, form(&version, &value), &from).await?;
        assert_eq!((code, redirect, location), (StatusCode::OK, None, Some(expected)), "{route}");
    }
    assert_eq!(row(&pool, n).await?.0, "resolved");
    Ok(())
}

/// Bandeau d'après un geste (P1-T22f) : le morceau de page entre `id="fait"` et le champ, s'il est là.
fn banner(html: &str) -> Option<&str> {
    let (_, rest) = html.split_once("<div class=\"fait\" id=\"fait\"")?;
    Some(rest.split_once("<div class=\"composer\"")?.0)
}

/// P1-T22f (DIRECTION §2) : résoudre, mettre en pause, classer en spam ou passer à un collègue garde la page de la
/// demande ; à la place du champ, elle dit ce qui est fait, offre le geste inverse s'il est permis, puis « Continuer
/// ici » et « Demande suivante ». La vue est gardée, et les gestes qui laissent travailler n'affichent rien.
#[tokio::test]
async fn ac_p1_t22_gesture_says_done_and_leads_to_next() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let admin = signed_in(&app, &pool, "chef@example.org", "admin").await?;
    let other = other_agent(&pool, "b@example.org", "Bilal", "agent", false).await?;
    let n = conversation(&pool).await?;
    let from = format!("{ORIGIN}/c/WS-{n}?view=open");
    let me: String =
        sqlx::query_scalar("SELECT id::text FROM agents WHERE email = 'a@example.org'").fetch_one(&pool).await?;
    let passed = format!("assign&vers={other}");
    // (geste, valeur, mot de l'adresse, texte, valeur du geste qui revient en arrière)
    let cases = [
        ("status", "snooze-1h", "snooze", "Demande en pause.", Some("unsnooze")),
        ("status", "resolve&confirm=1", "resolve", "Demande résolue.", Some("reopen")),
        ("assign", other.as_str(), passed.as_str(), "Demande passée à <bdi>Bilal</bdi>", Some(me.as_str())),
        ("assign", "none", "free", "Demande remise dans Libres.", Some(me.as_str())),
        ("status", "spam", "spam", "Demande classée en spam.", None),
    ];
    for (route, value, word, text, undo) in cases {
        let version = form_version(&app, n, &agent).await?;
        let body = format!("{}&next=WS-900", form(&version, value));
        let (code, redirect, location) = post_raw(&app, n, route, &agent, body, &from).await?;
        let path = format!("/c/WS-{n}?view=open&fait={word}&suite=WS-900");
        assert_eq!((code, redirect), (StatusCode::OK, None), "{word}");
        assert_eq!(location.ok_or("HX-Location")?["path"], path, "{word}");
        let (_, html) = get(&app, &path, &agent).await?;
        let fait = banner(&html).ok_or_else(|| format!("bandeau absent : {word}"))?;
        assert!(fait.contains(text), "{word} : {fait}");
        assert!(fait.contains(&format!("id=\"fait-rester\" class=\"btn-2\" href=\"/c/WS-{n}?view=open\"")), "{fait}");
        assert!(fait.contains("id=\"fait-suivante\" class=\"btn\" href=\"/c/WS-900?view=open\""), "{fait}");
        assert!(html.contains("<div class=\"composer\" hidden>"), "le champ laisse sa place : {word}");
        // Le bandeau dit déjà que c'est enregistré.
        assert!(html.contains("<div id=\"triage-status\" role=\"status\" data-saved=\"\">"), "{html}");
        match undo {
            Some(value) => {
                assert!(fait.contains(&format!("name=\"value\" value=\"{value}\"")), "{fait}");
                assert!(fait.contains("<button id=\"fait-annuler\""), "{fait}");
                // La même action de l'en-tête est cachée tant que le bandeau est là : une action, une place.
                let hidden = html.matches("<form class=\"hors-fait\"").count();
                assert_eq!(hidden, usize::from(word != passed), "{word} : {html}");
            }
            None => assert!(!fait.contains("<form"), "un agent ne sort pas une demande du spam : {fait}"),
        }
        // La même page sans le geste dans l'adresse : le champ, pas de bandeau.
        let (_, plain) = get(&app, &format!("/c/WS-{n}?view=open"), &agent).await?;
        assert!(banner(&plain).is_none() && plain.contains("<div class=\"composer\">"), "{plain}");
        if route == "status" && undo.is_some() {
            let version = form_version(&app, n, &agent).await?;
            let back = if word == "snooze" { "unsnooze" } else { "reopen" };
            let (_, _, location) = post_raw(&app, n, "status", &agent, form(&version, back), &from).await?;
            assert_eq!(location.ok_or("HX-Location")?["path"], format!("/c/WS-{n}?view=open"), "{back}");
        }
    }
    // En spam, l'admin peut revenir en arrière depuis le bandeau.
    let (_, html) = get(&app, &format!("/c/WS-{n}?view=open&fait=spam"), &admin).await?;
    let fait = banner(&html).ok_or("bandeau de l'admin")?;
    assert!(fait.contains("name=\"value\" value=\"not-spam\"") && !fait.contains("fait-suivante"), "{fait}");
    Ok(())
}

/// P1-T22f : l'adresse ne fait pas dire n'importe quoi à la page. Un mot inconnu, un état qui ne correspond pas (la demande a
/// été rouverte), une suivante mal formée ou égale à la demande : rien n'est affiché de faux. Un observateur ne voit rien.
#[tokio::test]
async fn ac_p1_t22_banner_only_tells_the_truth() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let n = conversation(&pool).await?;
    let me: String =
        sqlx::query_scalar("SELECT id::text FROM agents WHERE email = 'a@example.org'").fetch_one(&pool).await?;
    let mine = "UPDATE conversations SET assignee_id = $2::uuid WHERE number = $1";
    sqlx::query(mine).bind(n).bind(&me).execute(&pool).await?;
    for word in ["resolve", "snooze", "spam", "assign", "reopen", "", "%3Cb%3E"] {
        let (code, html) = get(&app, &format!("/c/WS-{n}?fait={word}&suite=WS-2"), &agent).await?;
        assert_eq!(code, StatusCode::OK, "{word}");
        assert!(banner(&html).is_none() && html.contains("<div class=\"composer\">"), "{word} : {html}");
    }
    sqlx::query("UPDATE conversations SET assignee_id = NULL").execute(&pool).await?;
    // Se l'assigner, c'est continuer dessus : pas de bandeau, même demandé.
    let version = form_version(&app, n, &agent).await?;
    let (_, _, location) =
        post_raw(&app, n, "assign", &agent, form(&version, &me), &format!("{ORIGIN}/c/WS-{n}")).await?;
    assert_eq!(location.ok_or("HX-Location")?["path"], format!("/c/WS-{n}"));
    let (_, html) = get(&app, &format!("/c/WS-{n}?fait=assign"), &agent).await?;
    assert!(banner(&html).is_none(), "{html}");
    // Passée à Bilal, puis libérée ou prise par une autre : la page ne dit plus « passée à » ni « remise dans Libres » à tort.
    let bilal = other_agent(&pool, "b@example.org", "Bilal \u{202e}lil", "agent", false).await?;
    let hind = other_agent(&pool, "h@example.org", "Hind", "agent", false).await?;
    for (assignee, said, shown) in [
        (Some(&bilal), format!("assign&vers={bilal}"), true),
        (Some(&hind), format!("assign&vers={bilal}"), false),
        (Some(&bilal), "assign".to_owned(), false),
        (Some(&bilal), "free".to_owned(), false),
        (None, format!("assign&vers={bilal}"), false),
        (None, "free".to_owned(), true),
    ] {
        sqlx::query(mine).bind(n).bind(assignee).execute(&pool).await?;
        let (_, html) = get(&app, &format!("/c/WS-{n}?fait={said}"), &agent).await?;
        assert_eq!(banner(&html).is_some(), shown, "{assignee:?} {said}");
        assert!(!html.contains('\u{202e}'), "nom affiché sans contrôle bidirectionnel");
    }
    sqlx::query("UPDATE conversations SET status = 'resolved', status_by_kind = 'system' WHERE number = $1")
        .bind(n)
        .execute(&pool)
        .await?;
    for suite in
        [format!("WS-{n}"), "WS-0".to_owned(), "javascript:alert(1)".to_owned(), "%2F%2Fevil.example".to_owned()]
    {
        let (_, html) = get(&app, &format!("/c/WS-{n}?fait=resolve&suite={suite}"), &agent).await?;
        let fait = banner(&html).ok_or("bandeau")?;
        assert!(!fait.contains("fait-suivante"), "{suite} : {fait}");
    }
    let (_, html) = get(&app, &format!("/c/WS-{n}?fait=resolve&suite=WS-2"), &viewer).await?;
    assert!(!html.contains("id=\"fait\""), "{html}");
    Ok(())
}

/// P1-T22f (relecture) : le menu « Passer à » tel que la page l'écrit. Quand la demande est à un collègue, y choisir mon
/// nom la reprend (pas de suivante : je continue) ; un autre collègue ou « Remettre dans Libres » propose la suivante.
#[tokio::test]
async fn ac_p1_t22_pass_to_menu_posts_what_it_shows() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let me: String =
        sqlx::query_scalar("SELECT id::text FROM agents WHERE email = 'a@example.org'").fetch_one(&pool).await?;
    let bilal = other_agent(&pool, "b@example.org", "Bilal", "agent", false).await?;
    let hind = other_agent(&pool, "h@example.org", "Hind", "agent", false).await?;
    let n = conversation(&pool).await?;
    sqlx::query(
        "INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
         SELECT contact_id, mailbox_id, channel, 'Deuxième', 'open', now() FROM conversations WHERE number = $1",
    )
    .bind(n)
    .execute(&pool)
    .await?;
    let from = format!("{ORIGIN}/c/WS-{n}?view=open");
    for (id, value, onward) in [(&me, &me, false), (&hind, &hind, true), (&"none".to_owned(), &"none".to_owned(), true)]
    {
        sqlx::query("UPDATE conversations SET assignee_id = $2::uuid WHERE number = $1")
            .bind(n)
            .bind(&bilal)
            .execute(&pool)
            .await?;
        let (_, page) = get(&app, &format!("/c/WS-{n}?view=open"), &agent).await?;
        let form = page.split(&format!("<form id=\"pass-{id}\"")).nth(1).ok_or("ligne du menu")?;
        let form = form.split("</form>").next().ok_or("formulaire")?;
        // Tous les champs du formulaire, comme le navigateur les envoie.
        let fields: Vec<String> = form
            .split("name=\"")
            .skip(1)
            .filter_map(|f| {
                let name = f.split('"').next()?;
                Some(format!("{name}={}", f.split("value=\"").nth(1)?.split('"').next()?))
            })
            .collect();
        assert_eq!(fields.iter().any(|f| f.starts_with("next=")), onward, "{value} : {form}");
        let (code, _, location) = post_raw(&app, n, "assign", &agent, fields.join("&"), &from).await?;
        assert_eq!(code, StatusCode::OK, "{value} : {fields:?}");
        let path = location.ok_or("HX-Location")?["path"].to_string();
        assert_eq!((path.contains("fait="), path.contains("suite=")), (onward, onward), "{path}");
        assert_eq!(row(&pool, n).await?.2.as_deref(), Some(value.as_str()).filter(|v| *v != "none"));
    }
    Ok(())
}

/// P1-T22f : résoudre une demande à laquelle personne n'a répondu demande une confirmation (409, rien d'écrit) ; confirmée,
/// ou après une réponse publique, elle se résout. Une note interne ou une réponse annulée ne sont pas une réponse.
#[tokio::test]
async fn ac_p1_t22_resolve_without_reply_asks_first() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let insert = "INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
                  SELECT id, $2::text::message_kind, $3::uuid, 'Texte.', $4::text::message_delivery FROM conversations WHERE number = $1";
    let me: String =
        sqlx::query_scalar("SELECT id::text FROM agents WHERE email = 'a@example.org'").fetch_one(&pool).await?;
    for (kind, delivery) in [("internal_note", "none"), ("public_reply", "cancelled")] {
        sqlx::query(insert).bind(n).bind(kind).bind(&me).bind(delivery).execute(&pool).await?;
    }
    let version = form_version(&app, n, &agent).await?;
    let body = format!("{}&next=WS-900", form(&version, "resolve"));
    let (code, redirect, asked) = post(&app, n, "status", &agent, body, true).await?;
    assert_eq!((code, redirect), (StatusCode::CONFLICT, None));
    assert_eq!(row(&pool, n).await?.0, "open", "rien n'est écrit avant la confirmation");
    assert!(
        asked.contains("Personne n'a encore répondu") || asked.contains("Personne n&#39;a encore répondu"),
        "{asked}"
    );
    for field in [format!("name=\"version\" value=\"{version}\""), "name=\"next\" value=\"WS-900\"".to_owned()] {
        assert!(asked.contains(&field), "{field} : {asked}");
    }
    assert!(
        asked.contains("name=\"confirm\" value=\"1\"") && asked.contains(">Résoudre sans répondre</button>"),
        "{asked}"
    );
    // `confirm` ne vaut que « 1 », et pour résoudre seulement.
    for (route, value) in
        [("status", "resolve&confirm=0"), ("status", "spam&confirm=1"), ("priority", "high&confirm=1")]
    {
        assert_eq!(
            post(&app, n, route, &agent, form(&version, value), true).await?.0,
            StatusCode::BAD_REQUEST,
            "{value}"
        );
    }
    let confirmed = form(&version, "resolve&confirm=1");
    assert_eq!(post(&app, n, "status", &agent, confirmed, true).await?.0, StatusCode::OK);
    assert_eq!(row(&pool, n).await?.0, "resolved");
    // Une réponse partie ou en file : plus de question. En échec définitif, le contact n'a rien reçu : question.
    for (delivery, expected) in [("sent", StatusCode::OK), ("queued", StatusCode::OK), ("failed", StatusCode::CONFLICT)]
    {
        sqlx::query("DELETE FROM contact_emails").execute(&pool).await?; // l'adresse de la demande précédente
        let n = conversation(&pool).await?;
        sqlx::query(insert).bind(n).bind("public_reply").bind(&me).bind(delivery).execute(&pool).await?;
        let version = form_version(&app, n, &agent).await?;
        assert_eq!(post(&app, n, "status", &agent, form(&version, "resolve"), true).await?.0, expected, "{delivery}");
        let status = if expected == StatusCode::OK { "resolved" } else { "open" };
        assert_eq!(row(&pool, n).await?.0, status, "{delivery}");
    }
    Ok(())
}

/// P2-T29b : dans « Détails », l'agent choisit le produit et le thème parmi les entrées en service du catalogue, dans sa
/// langue, ou revient à « Non précisé ». Sans entrée en service, aucun champ. Une entrée retirée reste lue sans être proposée ;
/// choisie quand même (page ouverte avant), 409 sans rien écrire. Un `viewer` lit sans pouvoir changer.
#[tokio::test]
async fn ac_p2_t29_agent_chooses_product_and_theme() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let n = conversation(&pool).await?;
    let page = format!("/c/WS-{n}");
    let item = |kind: &'static str, slug: &'static str, name: &'static str| {
        sqlx::query_scalar::<_, String>(
            "INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position)
             VALUES ($1, $2, $3, 'تلفاز', 'Screen', 1) RETURNING id::text",
        )
        .bind(kind)
        .bind(slug)
        .bind(name)
        .fetch_one(&pool)
    };
    item("platform", "ios", "iOS").await?;
    let (_, html) = get(&app, &page, &agent).await?;
    assert!(!html.contains("triage-product") && !html.contains("triage-theme"), "{html}");
    let (tv, gone) = (item("product", "tv", "Télé <b>").await?, item("product", "old", "Ancien").await?);
    let (_, html) = get(&app, &page, &agent).await?;
    assert!(
        html.contains(r#"<select id="triage-product" name="value" class="calme">"#) && !html.contains("triage-theme"),
        "{html}"
    );
    assert!(html.contains(r##"data-target="#triage-product""##) && !html.contains(r##"data-target="#triage-theme""##));
    assert!(html.contains(r#"<option value="none" selected>Non précisé</option>"#), "{html}");
    assert!(html.contains(&format!(r#"<option value="{tv}">Télé &#60;b&#62;</option>"#)), "{html}");
    // L'entrée d'attente n'existe que pour un choix sorti de la liste.
    let waiting = "<select id=\"triage-product\" name=\"value\" class=\"calme\">\n<option value=\"\" disabled";
    assert!(!html.contains(waiting), "{html}");
    let sound = item("theme", "son", "Son").await?;
    sqlx::query("UPDATE catalogue_items SET retired = true WHERE slug = 'old'").execute(&pool).await?;
    let version = form_version(&app, n, &agent).await?;
    for bad in ["", "tv", "None"] {
        for route in ["product", "theme"] {
            assert_eq!(
                post(&app, n, route, &agent, form(&version, bad), true).await?.0,
                StatusCode::BAD_REQUEST,
                "{bad}"
            );
        }
    }
    assert_eq!(post(&app, n, "product", &viewer, form(&version, &tv), true).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(post(&app, n, "theme", &viewer, form(&version, &sound), true).await?.0, StatusCode::FORBIDDEN);
    for (route, value) in [("product", &gone), ("product", &sound), ("theme", &tv)] {
        let (code, _, body) = post(&app, n, route, &agent, form(&version, value), true).await?;
        assert_eq!(code, StatusCode::CONFLICT);
        assert!(body.contains("n'est plus dans la liste"), "{body}");
    }
    let (code, _, body) = post(&app, n, "theme", &agent, form(&version, "none"), true).await?;
    assert!(code == StatusCode::CONFLICT && body.contains("déjà le cas"), "{body}");
    assert_eq!(post(&app, n, "product", &agent, form(&version, &tv), true).await?.0, StatusCode::OK);
    assert_eq!(post(&app, n, "theme", &agent, form(&version, &sound), true).await?.0, StatusCode::CONFLICT, "périmée");
    let version = form_version(&app, n, &agent).await?;
    assert_eq!(post(&app, n, "theme", &agent, form(&version, &sound), true).await?.0, StatusCode::OK);
    let stored = || {
        sqlx::query_as::<_, (Option<String>, Option<String>)>("SELECT product, topic FROM conversations")
            .fetch_one(&pool)
    };
    assert_eq!(stored().await?, (Some("tv".to_owned()), Some("son".to_owned())));
    assert_eq!(events(&pool, "ProductChanged").await?, vec![serde_json::json!({ "item_id": tv })]);
    assert_eq!(events(&pool, "ThemeChanged").await?, vec![serde_json::json!({ "item_id": sound })]);
    let (_, html) = get(&app, &page, &agent).await?;
    assert!(html.contains(&format!(r#"<option value="{tv}" selected>Télé &#60;b&#62;</option>"#)), "{html}");
    assert!(html.contains(&format!(r#"<option value="{sound}" selected>Son</option>"#)), "{html}");
    assert!(html.contains(r#"<option value="none">Non précisé</option>"#) && !html.contains("Ancien"), "{html}");
    assert!(
        html.contains("Produit : <bdi>Télé &#60;b&#62;</bdi>") && html.contains("Thème : <bdi>Son</bdi>"),
        "{html}"
    );
    assert!(!html.contains(waiting), "{html}");
    let (_, read) = get(&app, &page, &viewer).await?;
    assert!(read.contains("<dt>Produit</dt>\n<dd><bdi>Télé &#60;b&#62;</bdi></dd>"), "{read}");
    assert!(read.contains("<dt>Thème</dt>\n<dd><bdi>Son</bdi></dd>") && !read.contains("triage-product"), "{read}");
    // Retirée du catalogue après le choix : lue, plus proposée ; l'agent peut encore l'enlever, même s'il n'en reste aucune.
    sqlx::query("UPDATE catalogue_items SET retired = true WHERE slug = 'tv'").execute(&pool).await?;
    let (_, html) = get(&app, &page, &agent).await?;
    assert!(html.contains(r#"<option value="" disabled selected>Télé &#60;b&#62;</option>"#), "{html}");
    assert!(html.contains(waiting) && html.contains(r##"data-target="#triage-product""##), "{html}");
    let (_, read) = get(&app, &page, &viewer).await?;
    assert!(read.contains("<dd><bdi>Télé &#60;b&#62;</bdi></dd>") && !read.contains("triage-product"), "{read}");
    assert!(!html.contains(&tv) || !html.contains(&format!(r#"<option value="{tv}""#)), "{html}");
    let version = form_version(&app, n, &agent).await?;
    assert_eq!(post(&app, n, "product", &agent, form(&version, "none"), true).await?.0, StatusCode::OK);
    assert_eq!(stored().await?, (None, Some("son".to_owned())));
    let (_, html) = get(&app, &page, &agent).await?;
    assert!(html.contains("Produit retiré") && !html.contains(r#"id="triage-product""#), "{html}");
    Ok(())
}
