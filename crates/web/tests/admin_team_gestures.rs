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
use domain::rights::Extra;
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
        sla: domain::sla::SlaPolicy::default(),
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
    Ok(post_full(app, path, session, body, token).await?.0)
}

/// Comme `post`, avec le corps de la réponse et son en-tête `Cache-Control`.
async fn post_full(
    app: &Router,
    path: &str,
    session: &str,
    body: &str,
    token: bool,
) -> R<(StatusCode, String, String)> {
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
    let res = app.clone().oneshot(req.body(Body::from(body.to_owned()))?).await?;
    let status = res.status();
    let cache = res.headers().get(header::CACHE_CONTROL).map(|v| v.to_str().map(str::to_owned)).transpose()?;
    let body = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    Ok((status, body, cache.unwrap_or_default()))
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
#[tokio::test]
async fn ac_p5_t14_team_gestures_need_reauth() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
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
#[tokio::test]
async fn ac_p5_t14_team_gestures_follow_rules() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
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
#[tokio::test]
async fn ac_p5_t14_team_gestures_disabled_account() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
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

/// Droits en plus actifs ou non de `id`, avec leur fin en jours entiers après NOW (`None` = sans fin).
async fn extras_of(pool: &PgPool, id: &str) -> R<Vec<(String, Option<i64>)>> {
    Ok(sqlx::query_as(
        "SELECT grant_name::text,
                ((extract(epoch FROM ends_at) * 1000000)::bigint - $2) / 86400000000
         FROM agent_grants WHERE agent_id = $1::uuid ORDER BY grant_name",
    )
    .bind(id)
    .bind(NOW)
    .fetch_all(pool)
    .await?)
}

/// F-RBAC-3 et AC-RBAC-3-1 depuis l'écran Équipe : cocher des droits en plus (date de fin sur D11 seulement), puis
/// les retirer, en un geste chacun avec sa ré-authentification ; retirer D10 emporte D11.
#[tokio::test]
async fn ac_p5_t14_team_extras_from_page() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, admin) = account(&pool, "a@example.org", "admin", Some(1)).await?;
    let (target, _) = account(&pool, "b@example.org", "agent", None).await?;
    let (viewer, _) = account(&pool, "v@example.org", "viewer", None).await?;
    let page = format!("/admin/team/{target}");
    let html = get(&app, &page, &admin).await?.1;
    assert!(html.contains(r#"id="team-extras""#) && html.contains(r#"value="bot_publish""#), "{html}");
    assert!(!html.contains(r#"value="bot_edit" checked"#), "{html}");
    assert!(!get(&app, &format!("/admin/team/{viewer}"), &admin).await?.1.contains("team-extras"), "agent seulement");
    let path = format!("{page}/extras");
    let give = r#"{"give":[{"extra":"bot_edit"},{"extra":"bot_publish","days":30}],"remove":[]}"#;
    assert_eq!(post(&app, &path, &admin, give, true).await?, StatusCode::UNAUTHORIZED);
    assert!(extras_of(&pool, &target).await?.is_empty());
    reauthenticated(&pool, "a@example.org", ReauthPurpose::ManageTeam).await?;
    assert_eq!(post(&app, &path, &admin, give, true).await?, StatusCode::OK);
    let want = vec![("bot_edit".to_owned(), None), ("bot_publish".to_owned(), Some(30))];
    assert_eq!(extras_of(&pool, &target).await?, want);
    assert_eq!(audited(&pool, "team.rights.granted").await?, 1);
    let html = get(&app, &page, &admin).await?.1;
    assert!(html.contains(r#"value="bot_edit" checked"#) && html.contains(r#"value="bot_publish" checked"#), "{html}");
    assert!(html.contains("<time"), "date de fin de D11 : {html}");
    assert!(html.contains("<li>Modifier le bot</li>"), "droits actifs lisibles avant la ré-authentification : {html}");
    assert_eq!(post(&app, &path, &admin, give, true).await?, StatusCode::UNAUTHORIZED, "jeton à usage unique");
    reauthenticated(&pool, "a@example.org", ReauthPurpose::ManageTeam).await?;
    assert_eq!(post(&app, &path, &admin, r#"{"give":[],"remove":["bot_edit"]}"#, true).await?, StatusCode::OK);
    assert!(extras_of(&pool, &target).await?.is_empty(), "D11 part avec D10");
    assert_eq!(audited(&pool, "team.rights.revoked").await?, 1);
    Ok(())
}

/// Audit du 22 déc. 2026 (D-5) : un droit en plus dont la fonction n'est pas encore livrée se dit « à venir », coché ou
/// non ; ceux qui agissent déjà n'ont pas la mention.
#[tokio::test]
async fn ac_p5_t14_extras_without_effect_are_said() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (by, admin) = account(&pool, "a@example.org", "admin", Some(1)).await?;
    let (target, _) = account(&pool, "b@example.org", "agent", None).await?;
    sqlx::query("INSERT INTO agent_grants VALUES ($1::uuid, 'bulk_reply', $2::uuid, now(), NULL)")
        .bind(&target)
        .bind(&by)
        .execute(&pool)
        .await?;
    let html = get(&app, &format!("/admin/team/{target}"), &admin).await?.1;
    let soon = "(à venir, sans effet aujourd'hui)";
    for (name, label, acts) in [
        ("bot_edit", "Modifier le bot", true),
        ("shared_macros", "Réponses partagées", true),
        ("tag_catalog", "Catalogue des étiquettes", true),
        ("bot_publish", "Mettre le bot en ligne", false),
        ("bot_resume", "Relancer le bot", false),
        ("kb_edit", "Modifier le centre d'aide", false),
        ("kb_publish", "Publier le centre d'aide", false),
        ("bulk_reply", "Réponse groupée", false),
    ] {
        let after = html.split(&format!(r#"name="extra" value="{name}""#)).nth(1).ok_or(name)?;
        let shown = after.split("</label>").next().unwrap_or_default().replace("&#39;", "'");
        assert!(shown.contains(label), "{shown}");
        assert_eq!(shown.contains(soon), !acts, "{name} : {shown}");
    }
    assert!(html.replace("&#39;", "'").contains(&format!("<li>Réponse groupée {soon}</li>")), "{html}");
    Ok(())
}

/// La mention « à venir » tombe avec la fonction : dès qu'un écran demande la capacité d'un de ces droits, ce test
/// oblige à mettre `Extra::in_effect` à jour (sinon un droit actif se dirait sans effet).
#[test]
fn ac_p5_t14_extras_in_effect_follow_the_code() -> R<()> {
    let mut code = String::new();
    for file in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src"))? {
        code.push_str(&std::fs::read_to_string(file?.path())?);
    }
    let authz = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../domain/src/authz.rs"))?;
    for (extra, used) in [
        (Extra::EditBot, code.contains("can_edit_shared_responses(")),
        (Extra::SharedMacros, code.contains("can_edit_shared_responses(")),
        (Extra::TagCatalog, code.contains("can_manage_tags(")),
        (Extra::PublishBot, code.contains("can_publish_bot(")),
        (Extra::ResumeBot, code.contains("can_resume_bot(")),
        (Extra::EditHelpCenter, code.contains("can_edit_help_center(")),
        (Extra::PublishHelpCenter, code.contains("can_publish_help_center(")),
        (Extra::BulkReply, authz.contains("Right::BulkReply")),
    ] {
        assert_eq!(extra.in_effect(), used, "{extra:?}");
    }
    Ok(())
}

/// AC-RBAC-3-1, G8, G10 : une demande fausse (dépendance, durée, droit inconnu, demande vide) répond 422 sans rien
/// écrire et garde le jeton ; un compte qui n'est pas agent (403, `may_change`), désactivé (409), à soi ou hors de portée
/// est refusé.
#[tokio::test]
async fn ac_p5_t14_team_extras_refused() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (owner, _) = account(&pool, "o@example.org", "owner", None).await?;
    let (me, admin) = account(&pool, "a@example.org", "admin", Some(1)).await?;
    let (target, _) = account(&pool, "b@example.org", "agent", None).await?;
    let (viewer, _) = account(&pool, "v@example.org", "viewer", None).await?;
    let (_, agent) = account(&pool, "c@example.org", "agent", Some(3)).await?;
    let path = format!("/admin/team/{target}/extras");
    reauthenticated(&pool, "a@example.org", ReauthPurpose::ManageTeam).await?;
    for wrong in [
        r#"{"give":[{"extra":"bot_publish"}],"remove":[]}"#,
        r#"{"give":[{"extra":"bot_edit","days":30}],"remove":[]}"#,
        r#"{"give":[{"extra":"bot_resume","days":0}],"remove":[]}"#,
        r#"{"give":[{"extra":"bot_resume","days":91}],"remove":[]}"#,
        r#"{"give":[{"extra":"chef"}],"remove":[]}"#,
        r#"{"give":[],"remove":["chef"]}"#,
        r#"{"give":[],"remove":[]}"#,
        format!(r#"{{"give":[],"remove":[{}]}}"#, [r#""bulk_reply""#; 9].join(",")).as_str(),
        r#"{"give":[{"extra":"bot_edit"}],"remove":["bot_edit"]}"#,
        r#"{"give":[],"remove":["tag_catalog","tag_catalog"]}"#,
    ] {
        assert_eq!(post(&app, &path, &admin, wrong, true).await?, StatusCode::UNPROCESSABLE_ENTITY, "{wrong}");
    }
    // Tout ou rien : un ajout refusé (D14 sans D13) n'a pas retiré ce qui était demandé avec lui.
    let mixed = r#"{"give":[{"extra":"kb_publish"}],"remove":["tag_catalog"]}"#;
    sqlx::query(
        "INSERT INTO agent_grants (agent_id, grant_name, granted_by, granted_at)
         VALUES ($1::uuid, 'tag_catalog', $2::uuid, to_timestamp($3::bigint / 1000000))",
    )
    .bind(&target)
    .bind(&me)
    .bind(NOW)
    .execute(&pool)
    .await?;
    assert_eq!(post(&app, &path, &admin, mixed, true).await?, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(extras_of(&pool, &target).await?, [("tag_catalog".to_owned(), None)]);
    assert_eq!(audited(&pool, "team.rights.revoked").await?, 0);
    assert_eq!(post(&app, &format!("/admin/team/{owner}/extras"), &admin, mixed, true).await?, StatusCode::FORBIDDEN);
    let edit = r#"{"give":[{"extra":"bot_edit"},{"extra":"bot_publish","days":90},{"extra":"bot_resume","days":1}],"remove":[]}"#;
    assert_eq!(post(&app, &path, &admin, edit, true).await?, StatusCode::OK, "le jeton a survécu aux refus");
    let bounds = [("bot_edit", None), ("bot_publish", Some(90)), ("bot_resume", Some(1)), ("tag_catalog", None)];
    let bounds: Vec<(String, Option<i64>)> = bounds.iter().map(|(name, days)| ((*name).to_owned(), *days)).collect();
    assert_eq!(extras_of(&pool, &target).await?, bounds, "bornes 1 et 90 jours acceptées");
    let edit = r#"{"give":[{"extra":"bot_edit"}],"remove":[]}"#;
    for (id, want) in [
        (&viewer, StatusCode::FORBIDDEN),
        (&me, StatusCode::FORBIDDEN),
        (&owner, StatusCode::FORBIDDEN),
        (&"00000000-0000-0000-0000-000000000000".to_owned(), StatusCode::NOT_FOUND),
    ] {
        reauthenticated(&pool, "a@example.org", ReauthPurpose::ManageTeam).await?;
        assert_eq!(post(&app, &format!("/admin/team/{id}/extras"), &admin, edit, true).await?, want, "{id}");
    }
    reauthenticated(&pool, "a@example.org", ReauthPurpose::ManageTeam).await?;
    let access = format!("/admin/team/{target}/access");
    assert_eq!(post(&app, &access, &admin, r#"{"disabled":true}"#, true).await?, StatusCode::OK);
    reauthenticated(&pool, "a@example.org", ReauthPurpose::ManageTeam).await?;
    assert_eq!(post(&app, &path, &admin, edit, true).await?, StatusCode::CONFLICT, "compte désactivé");
    reauthenticated(&pool, "c@example.org", ReauthPurpose::ManageTeam).await?;
    assert_eq!(post(&app, &path, &agent, edit, true).await?, StatusCode::NOT_FOUND, "sans D16");
    assert!(extras_of(&pool, &viewer).await?.is_empty() && extras_of(&pool, &owner).await?.is_empty());
    assert_eq!(audited(&pool, "team.rights.granted").await?, 1);
    Ok(())
}

/// F-AUTH-2 et G10 depuis l'écran Équipe : la page d'invitation propose les rôles que l'auteur peut donner ; le geste
/// exige la ré-authentification, crée une invitation à usage unique et rend son lien une seule fois.
#[tokio::test]
async fn ac_p5_t14_team_invitation() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (admin_id, admin) = account(&pool, "a@example.org", "admin", Some(1)).await?;
    assert!(get(&app, "/admin/team", &admin).await?.1.contains(r#"href="/admin/team/invite""#));
    let (status, html) = get(&app, "/admin/team/invite", &admin).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"value="agent""#) && html.contains(r#"value="viewer""#), "{html}");
    assert!(!html.contains(r#"value="admin""#) && !html.contains(r#"value="owner""#), "G10 : {html}");
    let body = r#"{"email":"Nouvelle@Example.org","role":"agent"}"#;
    assert_eq!(post(&app, "/admin/team/invite", &admin, body, false).await?, StatusCode::UNAUTHORIZED);
    reauthenticated(&pool, "a@example.org", ReauthPurpose::ManageTeam).await?;
    let (status, done, cache) = post_full(&app, "/admin/team/invite", &admin, body, true).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(cache.contains("no-store"), "le lien ne reste dans aucun cache : {cache}");
    let link = done.split(&format!("{ORIGIN}/invitation/")).nth(1).ok_or("pas de lien")?;
    let token = link.split('"').next().ok_or("lien mal formé")?;
    let row: (String, String, String) =
        sqlx::query_as("SELECT email::text, role::text, created_by::text FROM agent_invitations")
            .fetch_one(&pool)
            .await?;
    assert_eq!(row, ("nouvelle@example.org".to_owned(), "agent".to_owned(), admin_id));
    assert_eq!(audited(&pool, "team.invitation.created").await?, 1);
    let raw = BASE64URL_NOPAD.decode(token.as_bytes())?;
    let stored: Vec<u8> = sqlx::query_scalar("SELECT token_hash FROM agent_invitations").fetch_one(&pool).await?;
    assert_ne!(stored, raw, "seule l'empreinte du jeton est gardée");
    let page = app.clone().oneshot(Request::get(format!("/invitation/{token}")).body(Body::empty())?).await?;
    assert_eq!(page.status(), StatusCode::OK, "le lien ouvre l'enrôlement");
    assert_eq!(post(&app, "/admin/team/invite", &admin, body, true).await?, StatusCode::UNAUTHORIZED, "usage unique");
    Ok(())
}

/// Une invitation fausse (adresse, rôle inconnu ou retiré) répond 422, un rôle que l'auteur ne peut pas donner 403,
/// une adresse déjà dans l'équipe 409 : rien n'est créé et le jeton reste ; sans D16, 404.
#[tokio::test]
async fn ac_p5_t14_team_invitation_refused() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let anonymous = app.clone().oneshot(Request::get("/admin/team/invite").body(Body::empty())?).await?;
    assert_eq!(anonymous.status(), StatusCode::SEE_OTHER, "sans session : connexion");
    let (_, admin) = account(&pool, "a@example.org", "admin", Some(1)).await?;
    let (_, owner) = account(&pool, "o@example.org", "owner", Some(2)).await?;
    let (_, agent) = account(&pool, "c@example.org", "agent", Some(3)).await?;
    reauthenticated(&pool, "a@example.org", ReauthPurpose::ManageTeam).await?;
    for (body, want) in [
        (r#"{"email":"pas-une-adresse","role":"agent"}"#, StatusCode::UNPROCESSABLE_ENTITY),
        (r#"{"email":"n@example.org","role":"kb_editor"}"#, StatusCode::UNPROCESSABLE_ENTITY),
        (r#"{"email":"n@example.org","role":"chef"}"#, StatusCode::UNPROCESSABLE_ENTITY),
        (r#"{"email":"n@example.org","role":"admin"}"#, StatusCode::FORBIDDEN),
        (r#"{"email":"n@example.org","role":"owner"}"#, StatusCode::FORBIDDEN),
        (r#"{"email":"C@example.org","role":"viewer"}"#, StatusCode::CONFLICT),
    ] {
        assert_eq!(post(&app, "/admin/team/invite", &admin, body, true).await?, want, "{body}");
    }
    let count = || sqlx::query_scalar::<_, i64>("SELECT count(*) FROM agent_invitations").fetch_one(&pool);
    assert_eq!(count().await?, 0);
    let viewer = r#"{"email":"n@example.org","role":"viewer"}"#;
    assert_eq!(post(&app, "/admin/team/invite", &admin, viewer, true).await?, StatusCode::OK, "jeton gardé");
    reauthenticated(&pool, "o@example.org", ReauthPurpose::ManageTeam).await?;
    let html = get(&app, "/admin/team/invite", &owner).await?.1;
    assert!(html.contains(r#"value="admin""#) && !html.contains(r#"value="owner""#), "{html}");
    let to_owner = r#"{"email":"p@example.org","role":"owner"}"#;
    assert_eq!(post(&app, "/admin/team/invite", &owner, to_owner, true).await?, StatusCode::FORBIDDEN, "G9");
    let to_admin = r#"{"email":"p@example.org","role":"admin"}"#;
    assert_eq!(post(&app, "/admin/team/invite", &owner, to_admin, true).await?, StatusCode::OK);
    assert_eq!(get(&app, "/admin/team/invite", &agent).await?.0, StatusCode::NOT_FOUND);
    reauthenticated(&pool, "c@example.org", ReauthPurpose::ManageTeam).await?;
    assert_eq!(post(&app, "/admin/team/invite", &agent, viewer, true).await?, StatusCode::NOT_FOUND);
    assert_eq!(count().await?, 2);
    Ok(())
}

/// P5-T14d2b4 : la page d'invitation liste les liens vivants que l'auteur aurait pu créer (G10), avec leur fin ;
/// en retirer un exige la ré-authentification, l'écrit au journal et le rend inutilisable.
#[tokio::test]
async fn ac_p5_t14_team_open_invitations() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, admin) = account(&pool, "a@example.org", "admin", Some(1)).await?;
    let (_, owner) = account(&pool, "o@example.org", "owner", Some(2)).await?;
    let (_, agent) = account(&pool, "c@example.org", "agent", Some(3)).await?;
    reauthenticated(&pool, "a@example.org", ReauthPurpose::ManageTeam).await?;
    let (_, done, _) =
        post_full(&app, "/admin/team/invite", &admin, r#"{"email":"n@example.org","role":"agent"}"#, true).await?;
    let link = done.split("/invitation/").nth(1).and_then(|l| l.split('"').next()).ok_or("pas de lien")?.to_owned();
    reauthenticated(&pool, "o@example.org", ReauthPurpose::ManageTeam).await?;
    let to_admin = r#"{"email":"chef@example.org","role":"admin"}"#;
    assert_eq!(post(&app, "/admin/team/invite", &owner, to_admin, true).await?, StatusCode::OK);
    let html = get(&app, "/admin/team/invite", &admin).await?.1;
    assert!(html.contains("n@example.org") && html.contains(r#"data-email="n@example.org""#), "{html}");
    assert!(html.contains("2 décembre 2026"), "fin du lien (NOW + 48 h) : {html}");
    assert!(!html.contains("chef@example.org"), "G10 : {html}");
    assert!(get(&app, "/admin/team/invite", &owner).await?.1.contains("chef@example.org"));
    let revoke = r#"{"email":"n@example.org"}"#;
    assert_eq!(post(&app, "/admin/team/invite/revoke", &admin, revoke, true).await?, StatusCode::UNAUTHORIZED);
    reauthenticated(&pool, "a@example.org", ReauthPurpose::ManageTeam).await?;
    let wrong = r#"{"email":"pas-une-adresse"}"#;
    assert_eq!(post(&app, "/admin/team/invite/revoke", &admin, wrong, true).await?, StatusCode::UNPROCESSABLE_ENTITY);
    let boss = r#"{"email":"chef@example.org"}"#;
    assert_eq!(post(&app, "/admin/team/invite/revoke", &admin, boss, true).await?, StatusCode::NOT_FOUND, "G10");
    assert_eq!(post(&app, "/admin/team/invite/revoke", &admin, revoke, true).await?, StatusCode::OK);
    assert_eq!(audited(&pool, "team.invitation.revoked").await?, 1);
    assert!(!get(&app, "/admin/team/invite", &admin).await?.1.contains("n@example.org"));
    let page = app.clone().oneshot(Request::get(format!("/invitation/{link}")).body(Body::empty())?).await?;
    assert_ne!(page.status(), StatusCode::OK, "lien retiré");
    reauthenticated(&pool, "c@example.org", ReauthPurpose::ManageTeam).await?;
    assert_eq!(post(&app, "/admin/team/invite/revoke", &agent, boss, true).await?, StatusCode::NOT_FOUND, "sans D16");
    assert!(get(&app, "/admin/team/invite", &owner).await?.1.contains("chef@example.org"));
    Ok(())
}

/// Audit du 22 déc. 2026 (S3, F-AUTH-4) : un administrateur ferme les sessions d'un agent depuis l'écran Équipe, avec sa
/// ré-authentification ; la personne est déconnectée, son compte et sa page restent.
#[tokio::test]
async fn ac_p2_t21b_sessions_closed_from_page() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, admin) = account(&pool, "a@example.org", "admin", Some(1)).await?;
    let (target, agent) = account(&pool, "b@example.org", "agent", Some(2)).await?;
    let (other, _) = account(&pool, "c@example.org", "admin", Some(3)).await?;
    let page = format!("/admin/team/{target}");
    assert!(get(&app, &page, &admin).await?.1.contains(r#"id="team-sessions""#));
    assert_eq!(get(&app, "/inbox", &agent).await?.0, StatusCode::OK);
    let path = format!("{page}/sessions");
    assert_eq!(post(&app, &path, &admin, "{}", false).await?, StatusCode::UNAUTHORIZED);
    assert_eq!(get(&app, "/inbox", &agent).await?.0, StatusCode::OK, "sans ré-authentification, rien ne change");
    reauthenticated(&pool, "a@example.org", ReauthPurpose::ManageTeam).await?;
    assert_eq!(post(&app, &format!("/admin/team/{other}/sessions"), &admin, "{}", true).await?, StatusCode::FORBIDDEN);
    assert_eq!(post(&app, "/admin/team/x/sessions", &admin, "{}", true).await?, StatusCode::NOT_FOUND);
    assert_eq!(post(&app, &path, &admin, "{}", true).await?, StatusCode::OK);
    assert_eq!(get(&app, "/inbox", &agent).await?.0, StatusCode::SEE_OTHER, "déconnecté");
    assert_eq!(get(&app, &page, &admin).await?.0, StatusCode::OK, "l'administrateur reste connecté");
    assert_eq!(audited(&pool, "team.sessions.closed").await?, 1);
    Ok(())
}

/// Relecture de l'audit du 22 déc. 2026 : deux administrateurs agissent l'un sur l'autre au même moment. Les deux comptes
/// se prennent dans l'ordre des identifiants : le second geste attend sans rien tenir, puis est refusé proprement (409)
/// parce que les droits de son auteur ont changé, jamais par une erreur interne.
#[tokio::test]
async fn ac_p5_t14_mutual_team_gestures_end_cleanly() -> R<()> {
    for (role, body) in [("role", r#"{"role":"agent"}"#), ("access", r#"{"disabled":true}"#)] {
        let (pool, _db) = testkit::db::fresh().await?;
        let app = app(&pool)?;
        let (one, _) = account(&pool, "a@example.org", "owner", None).await?;
        let (two, session) = account(&pool, "b@example.org", "owner", Some(2)).await?;
        // L'auteur a le plus grand identifiant : son propre compte ne vient pas en premier.
        let (low, high) = if one < two { (one, two) } else { return Err("identifiants dans le désordre".into()) };
        reauthenticated(&pool, "b@example.org", ReauthPurpose::ManageTeam).await?;
        let mut other = pool.begin().await?;
        let lock = "SELECT 1 FROM agents WHERE id = $1::uuid FOR UPDATE";
        sqlx::query(lock).bind(&low).execute(&mut *other).await?;
        let path = format!("/admin/team/{low}/{role}");
        let gesture = post(&app, &path, &session, body, true);
        let first = async {
            let waiting =
                "SELECT 1 FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'";
            while sqlx::query(waiting).fetch_optional(&pool).await?.is_none() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            sqlx::query("SET LOCAL lock_timeout = '3s'").execute(&mut *other).await?;
            sqlx::query(lock).bind(&high).execute(&mut *other).await?;
            sqlx::query("UPDATE agents SET role = 'agent' WHERE id = $1::uuid")
                .bind(&high)
                .execute(&mut *other)
                .await?;
            other.commit().await
        };
        let limit = std::time::Duration::from_secs(20);
        let (second, first) = tokio::join!(gesture, tokio::time::timeout(limit, first));
        first??;
        assert_eq!(second?, StatusCode::CONFLICT, "{path}");
        assert_eq!(role_of(&pool, &low).await?, "owner");
    }
    Ok(())
}
