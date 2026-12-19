//! P5-T14d2b1 : gestes de l'écran Équipe sur un compte (`/admin/team/{id}`) : changer le rôle, désactiver ou
//! réactiver (SPEC F-RBAC-4 et 5, G8, G10). Chaque geste exige une ré-authentification par passkey propre à la gestion
//! de l'équipe, à usage unique. Données inventées, domaines example.*.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use data_encoding::BASE64URL_NOPAD;
use domain::Timestamp;
use sqlx::PgPool;
use store::sessions::{ReauthPurpose, ReauthTokenHash};
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;
const TOKEN: [u8; 32] = [7; 32];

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
    };
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router(settings, pool.clone(), clock)?)
}

/// Compte `email` de rôle `role` ; avec `session`, une session complète ouverte à NOW (jeton `[seed; 32]`).
async fn account(pool: &PgPool, email: &str, role: &str, session: Option<u8>) -> R<(String, String)> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role, created_at) VALUES ($1, $1, $2::agent_role, '2026-01-01')
         RETURNING id::text",
    )
    .bind(email)
    .bind(role)
    .fetch_one(pool)
    .await?;
    let Some(seed) = session else { return Ok((id, String::new())) };
    sqlx::query(
        "INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, kind)
         VALUES (sha256($1), $2::uuid, to_timestamp($3 / 1000000), to_timestamp($3 / 1000000),
                 to_timestamp($3 / 1000000) + interval '15 minutes', 'full')",
    )
    .bind([seed; 32].as_slice())
    .bind(&id)
    .bind(NOW)
    .execute(pool)
    .await?;
    Ok((id, format!("__Host-sid={}", BASE64URL_NOPAD.encode(&[seed; 32]))))
}

/// État laissé par une ré-authentification réussie à NOW de la session de `email`, pour `purpose`.
async fn reauthenticated(pool: &PgPool, email: &str, purpose: ReauthPurpose) -> R<()> {
    sqlx::query(
        "UPDATE sessions SET reauth_at = to_timestamp($1::bigint / 1000000), reauth_token_hash = $2
         WHERE agent_id = (SELECT id FROM agents WHERE email = $3)",
    )
    .bind(NOW)
    .bind(ReauthTokenHash::of(&TOKEN, purpose).as_bytes().as_slice())
    .bind(email)
    .execute(pool)
    .await?;
    Ok(())
}

async fn send(app: &Router, req: Request<Body>) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(req).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

async fn get(app: &Router, path: &str, session: &str) -> R<(StatusCode, String)> {
    send(app, Request::get(path).header(header::COOKIE, session).body(Body::empty())?).await
}

/// Geste JSON avec CSRF et, si `token`, le jeton de ré-authentification.
async fn post(app: &Router, path: &str, session: &str, body: &str, token: bool) -> R<StatusCode> {
    let res = app.clone().oneshot(Request::get("/login").header(header::COOKIE, session).body(Body::empty())?).await?;
    let cookie = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let csrf = after.split('"').next().ok_or("jeton mal formé")?;
    let mut req = Request::post(path)
        .header(header::COOKIE, format!("{cookie}; {session}"))
        .header("HX-CSRF", csrf)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json");
    if token {
        req = req.header("X-Waqf-Reauth", BASE64URL_NOPAD.encode(&TOKEN));
    }
    Ok(send(app, req.body(Body::from(body.to_owned()))?).await?.0)
}

async fn role_of(pool: &PgPool, id: &str) -> R<String> {
    Ok(sqlx::query_scalar("SELECT role::text FROM agents WHERE id = $1::uuid").bind(id).fetch_one(pool).await?)
}

async fn audited(pool: &PgPool, action: &str) -> R<i64> {
    Ok(sqlx::query_scalar("SELECT count(*) FROM audit.audit_log WHERE action = $1")
        .bind(action)
        .fetch_one(pool)
        .await?)
}

/// F-RBAC-4 : un geste sur l'équipe exige une ré-authentification faite pour lui, et ne la consomme qu'une fois ;
/// sans elle, rien ne change. Avec elle, le rôle change (audité) et un compte se désactive puis se réactive.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p5_t14_team_gestures_need_reauth(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, admin) = account(&pool, "a@example.org", "admin", Some(1)).await?;
    let (target, _) = account(&pool, "b@example.org", "agent", None).await?;
    let path = format!("/admin/team/{target}");
    let (status, html) = get(&app, &path, &admin).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"data-purpose="manage_team""#) && html.contains(r#"value="viewer""#), "{html}");
    assert!(!html.contains(r#"value="admin""#) && !html.contains(r#"value="owner""#), "G10 : {html}");
    let role = format!("{path}/role");
    let to_viewer = r#"{"role":"viewer"}"#;
    assert_eq!(post(&app, &role, &admin, to_viewer, false).await?, StatusCode::UNAUTHORIZED);
    reauthenticated(&pool, "a@example.org", ReauthPurpose::AddPasskey).await?;
    assert_eq!(post(&app, &role, &admin, to_viewer, true).await?, StatusCode::UNAUTHORIZED, "autre action");
    assert_eq!(role_of(&pool, &target).await?, "agent");
    reauthenticated(&pool, "a@example.org", ReauthPurpose::ManageTeam).await?;
    assert_eq!(post(&app, &role, &admin, to_viewer, true).await?, StatusCode::OK);
    assert_eq!(role_of(&pool, &target).await?, "viewer");
    assert_eq!(audited(&pool, "team.role.changed").await?, 1);
    let to_agent = r#"{"role":"agent"}"#;
    assert_eq!(post(&app, &role, &admin, to_agent, true).await?, StatusCode::UNAUTHORIZED, "usage unique");
    let access = format!("{path}/access");
    reauthenticated(&pool, "a@example.org", ReauthPurpose::ManageTeam).await?;
    assert_eq!(post(&app, &access, &admin, r#"{"disabled":true}"#, true).await?, StatusCode::OK);
    assert_eq!(audited(&pool, "team.account.disabled").await?, 1);
    reauthenticated(&pool, "a@example.org", ReauthPurpose::ManageTeam).await?;
    assert_eq!(post(&app, &access, &admin, r#"{"disabled":false}"#, true).await?, StatusCode::OK);
    assert_eq!(audited(&pool, "team.account.enabled").await?, 1);
    Ok(())
}

/// G8, G9, G10 : la page d'un compte n'existe que pour qui peut le gérer ; un administrateur ne touche ni à lui-même,
/// ni à un administrateur, ni à un propriétaire, et ne nomme ni administrateur ni propriétaire ; un propriétaire nomme
/// un administrateur ; un rôle inconnu ou l'ancien `kb_editor` est refusé avant tout. La liste mène à chaque compte.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p5_t14_team_gestures_follow_rules(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (admin_id, admin) = account(&pool, "a@example.org", "admin", Some(1)).await?;
    let (owner_id, owner) = account(&pool, "o@example.org", "owner", Some(2)).await?;
    let (_, agent) = account(&pool, "g@example.org", "agent", Some(3)).await?;
    let (other_admin, _) = account(&pool, "c@example.org", "admin", None).await?;
    let (target, _) = account(&pool, "b@example.org", "agent", None).await?;
    for path in [
        format!("/admin/team/{admin_id}"),
        format!("/admin/team/{other_admin}"),
        format!("/admin/team/{owner_id}"),
        "/admin/team/0190a8f0-0000-7000-8000-0000000000ff".to_owned(),
        "/admin/team/pas-un-identifiant".to_owned(),
    ] {
        assert_eq!(get(&app, &path, &admin).await?.0, StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(get(&app, &format!("/admin/team/{target}"), &agent).await?.0, StatusCode::NOT_FOUND);
    assert!(get(&app, "/admin/team", &admin).await?.1.contains(&format!(r#"href="/admin/team/{target}""#)));
    for (who, path, body) in [
        (&other_admin, format!("/admin/team/{other_admin}/role"), r#"{"role":"agent"}"#),
        (&admin_id, format!("/admin/team/{admin_id}/role"), r#"{"role":"agent"}"#),
        (&target, format!("/admin/team/{target}/role"), r#"{"role":"admin"}"#),
        (&target, format!("/admin/team/{target}/role"), r#"{"role":"owner"}"#),
        (&other_admin, format!("/admin/team/{other_admin}/access"), r#"{"disabled":true}"#),
    ] {
        reauthenticated(&pool, "a@example.org", ReauthPurpose::ManageTeam).await?;
        let before = role_of(&pool, who).await?;
        assert_eq!(post(&app, &path, &admin, body, true).await?, StatusCode::FORBIDDEN, "{path} {body}");
        assert_eq!(role_of(&pool, who).await?, before);
    }
    let disabled: i64 =
        sqlx::query_scalar("SELECT count(*) FROM agents WHERE disabled_at IS NOT NULL").fetch_one(&pool).await?;
    assert_eq!(disabled, 0);
    let role = format!("/admin/team/{target}/role");
    reauthenticated(&pool, "a@example.org", ReauthPurpose::ManageTeam).await?;
    for body in [r#"{"role":"kb_editor"}"#, r#"{"role":"chef"}"#] {
        assert_eq!(post(&app, &role, &admin, body, true).await?, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
    // Un propriétaire ne nomme pas de propriétaire, ne touche ni à lui-même ni à un autre propriétaire. Un refus (ou une
    // demande mal formée) garde le jeton : la même ré-authentification sert au geste permis qui suit.
    let (owner2, _) = account(&pool, "p@example.org", "owner", None).await?;
    reauthenticated(&pool, "o@example.org", ReauthPurpose::ManageTeam).await?;
    for (path, body) in [
        (format!("/admin/team/{target}/role"), r#"{"role":"owner"}"#),
        (format!("/admin/team/{owner_id}/role"), r#"{"role":"admin"}"#),
        (format!("/admin/team/{owner2}/access"), r#"{"disabled":true}"#),
    ] {
        assert_eq!(post(&app, &path, &owner, body, true).await?, StatusCode::FORBIDDEN, "{path} {body}");
    }
    assert_eq!(post(&app, &role, &owner, r#"{"role":"chef"}"#, true).await?, StatusCode::UNPROCESSABLE_ENTITY);
    let unknown = "/admin/team/0190a8f0-0000-7000-8000-0000000000ff/role";
    assert_eq!(post(&app, unknown, &owner, r#"{"role":"viewer"}"#, true).await?, StatusCode::NOT_FOUND);
    let written: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit.audit_log WHERE action LIKE 'team.%'").fetch_one(&pool).await?;
    assert_eq!(written, 0, "aucun refus n'écrit au journal");
    // Sans session : 401 ; sans le droit de gérer l'équipe : 404, comme la page.
    assert_eq!(post(&app, &role, "__Host-sid=", r#"{"role":"viewer"}"#, true).await?, StatusCode::UNAUTHORIZED);
    reauthenticated(&pool, "g@example.org", ReauthPurpose::ManageTeam).await?;
    assert_eq!(post(&app, &role, &agent, r#"{"role":"viewer"}"#, true).await?, StatusCode::NOT_FOUND);
    assert!(get(&app, &format!("/admin/team/{target}"), &owner).await?.1.contains(r#"value="admin""#));
    assert_eq!(post(&app, &role, &owner, r#"{"role":"admin"}"#, true).await?, StatusCode::OK);
    assert_eq!(role_of(&pool, &target).await?, "admin");
    Ok(())
}

/// Compte désactivé : son rôle ne change pas (409), mais il se réactive ; une session de secours n'ouvre ni la page
/// ni un geste.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p5_t14_team_gestures_disabled_account(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, admin) = account(&pool, "a@example.org", "admin", Some(1)).await?;
    let (target, _) = account(&pool, "b@example.org", "agent", None).await?;
    let role = format!("/admin/team/{target}/role");
    let access = format!("/admin/team/{target}/access");
    reauthenticated(&pool, "a@example.org", ReauthPurpose::ManageTeam).await?;
    assert_eq!(post(&app, &access, &admin, r#"{"disabled":true}"#, true).await?, StatusCode::OK);
    reauthenticated(&pool, "a@example.org", ReauthPurpose::ManageTeam).await?;
    assert_eq!(post(&app, &role, &admin, r#"{"role":"viewer"}"#, true).await?, StatusCode::CONFLICT);
    assert!(get(&app, &format!("/admin/team/{target}"), &admin).await?.1.contains(r#"data-disabled="false""#));
    assert_eq!(post(&app, &access, &admin, r#"{"disabled":false}"#, true).await?, StatusCode::OK);
    assert_eq!(role_of(&pool, &target).await?, "agent");
    // La base refuse une ré-authentification sur une session de secours : le jeton présenté n'y vaut rien.
    sqlx::query("UPDATE sessions SET kind = 'recovery', reauth_at = NULL, reauth_token_hash = NULL")
        .execute(&pool)
        .await?;
    assert_ne!(get(&app, &format!("/admin/team/{target}"), &admin).await?.0, StatusCode::OK);
    assert_eq!(post(&app, &access, &admin, r#"{"disabled":true}"#, true).await?, StatusCode::UNAUTHORIZED);
    // Une base en panne donne 500, jamais une page vide.
    sqlx::query("ALTER TABLE agent_grants RENAME TO agent_grants_hors_service").execute(&pool).await?;
    assert_eq!(get(&app, &format!("/admin/team/{target}"), &admin).await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}
