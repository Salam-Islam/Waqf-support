//! P5-T14d2a : page « Équipe » (`/admin/team`, G12, G13, SPEC AC-RBAC-5-4). Données inventées, domaines example.*.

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
        allowed_links: domain::response::AllowedLinks::default(),
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    };
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router(settings, pool.clone(), clock)?)
}

/// Session d'un agent de rôle `role` : cookies de session et de CSRF.
struct Agent {
    cookies: String,
}

/// Compte `name` de rôle `role`, avec une session ouverte à `NOW`.
async fn signed_in(app: &Router, pool: &PgPool, email: &str, name: &str, role: &str) -> R<Agent> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, $2, $3::agent_role) RETURNING id::text",
    )
    .bind(email)
    .bind(name)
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
    Ok(Agent { cookies: format!("{csrf}; {session}") })
}

async fn get(app: &Router, uri: &str, who: Option<&Agent>) -> R<(StatusCode, String)> {
    let mut req = Request::get(uri);
    if let Some(who) = who {
        req = req.header(header::COOKIE, &who.cookies);
    }
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Un agent avec « modifier le bot » sans fin et « mettre en ligne » jusqu'au 2026-12-29, un compte désactivé.
async fn seed(pool: &PgPool, granted_by: &str) -> R<()> {
    sqlx::query(
        "WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('g@example.org', 'Ghita Bot', 'agent') RETURNING id)
         INSERT INTO agent_grants (agent_id, grant_name, granted_by, granted_at, ends_at)
         SELECT a.id, g.name::agent_grant, (SELECT id FROM agents WHERE email = $1), '2026-11-29 00:00+00', g.ends
         FROM a, (VALUES ('bot_edit', NULL::timestamptz), ('bot_publish', '2026-12-29 00:00+00')) AS g (name, ends)",
    )
    .bind(granted_by)
    .execute(pool)
    .await?;
    // Droits échus : l'un avant `NOW`, l'autre exactement à `NOW` (fin exclue, comme `rights::active_extras`).
    sqlx::query(
        "WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('h@example.org', 'Hana Borne', 'agent') RETURNING id)
         INSERT INTO agent_grants (agent_id, grant_name, granted_by, granted_at, ends_at)
         SELECT a.id, 'bot_resume'::agent_grant, (SELECT id FROM agents WHERE email = $1), '2026-11-01 00:00+00'::timestamptz, to_timestamp($2::float8 / 1000000)
         FROM a
         UNION ALL
         SELECT g.agent_id, 'bot_resume'::agent_grant, g.granted_by, '2026-11-01 00:00+00'::timestamptz, '2026-11-20 00:00+00'::timestamptz
         FROM agent_grants g JOIN agents x ON x.id = g.agent_id WHERE x.email = 'g@example.org' AND g.grant_name = 'bot_edit'",
    )
    .bind(granted_by)
    .bind(NOW)
    .execute(pool)
    .await?;
    sqlx::query("INSERT INTO agents (email, display_name, role, disabled_at) VALUES ('d@example.org', 'Parti Depuis', 'agent', now())")
        .execute(pool)
        .await?;
    Ok(())
}

/// AC-RBAC-5-4 (G12) : chaque compte actif avec son rôle, ses droits en plus et leur date de fin, et sa dernière
/// connexion ; un compte désactivé n'y est pas. Réservée à qui gère l'équipe (D16) : 404 pour un agent ou un
/// observateur, renvoi à la connexion sans session ; le lien du menu suit le même droit.
#[tokio::test]
async fn ac_p5_t14_who_can_what_page() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "a@example.org", "Amina Admin", "admin").await?;
    let agent = signed_in(&app, &pool, "b@example.org", "Bilal Agent", "agent").await?;
    let viewer = signed_in(&app, &pool, "v@example.org", "Valia Vue", "viewer").await?;
    signed_in(&app, &pool, "o@example.org", "Omar Proprio", "owner").await?;
    seed(&pool, "a@example.org").await?;
    let (status, html) = get(&app, "/admin/team", Some(&admin)).await?;
    assert_eq!(status, StatusCode::OK);
    for expected in [
        "<h1>Équipe</h1>",
        "<bdi>Amina Admin</bdi>",
        "<bdi>Omar Proprio</bdi>",
        "<bdi>Valia Vue</bdi>",
        "<bdi>Ghita Bot</bdi>",
        "Administrateur",
        "Propriétaire",
        "Observateur",
        "Modifier le bot",
        "Mettre le bot en ligne",
        r#"<time datetime="2026-12-29">29 décembre 2026</time>"#,
        r#"<time datetime="2026-11-30">30 novembre 2026</time>"#,
    ] {
        assert!(html.contains(expected), "{expected} absent : {html}");
    }
    assert!(!html.contains("Parti Depuis"), "{html}");
    // Droits échus absents, aucune adresse affichée, « Jamais » pour qui n'a aucune session.
    assert!(html.contains("<bdi>Hana Borne</bdi>") && !html.contains("Relancer le bot"), "{html}");
    assert!(!html.contains("@example.org"), "{html}");
    assert!(html.contains("Jamais"), "{html}");
    for who in [&agent, &viewer] {
        assert_eq!(get(&app, "/admin/team", Some(who)).await?.0, StatusCode::NOT_FOUND);
        assert!(!get(&app, "/inbox", Some(who)).await?.1.contains(r#"href="/admin/team""#));
    }
    assert_eq!(get(&app, "/admin/team", None).await?.0, StatusCode::SEE_OTHER);
    assert!(get(&app, "/inbox", Some(&admin)).await?.1.contains(r#"href="/admin/team""#));
    // Un compte illisible (rôle inconnu de cette version) : 500, jamais une page vide ou sans lui.
    sqlx::query("ALTER TYPE agent_role ADD VALUE 'inconnu'").execute(&pool).await?;
    sqlx::query("UPDATE agents SET role = 'inconnu' WHERE display_name = 'Hana Borne'").execute(&pool).await?;
    assert_eq!(get(&app, "/admin/team", Some(&admin)).await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    // Base illisible : de même.
    sqlx::query("ALTER TABLE agent_grants RENAME TO agent_grants_hors_service").execute(&pool).await?;
    assert_eq!(get(&app, "/admin/team", Some(&admin)).await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}

/// AC-RBAC-5-4 (G13) : l'avertissement se voit aussi en haut de la page « Réglages », avec le lien vers l'équipe.
#[tokio::test]
async fn ac_p5_t14_single_owner_warning_on_settings_home() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "a@example.org", "Amina Admin", "admin").await?;
    let agent = signed_in(&app, &pool, "g@example.org", "Ghita", "agent").await?;
    sqlx::query("INSERT INTO agent_grants (agent_id, grant_name, granted_by, granted_at) SELECT g.id, 'tag_catalog', a.id, now() FROM agents g, agents a WHERE g.display_name = 'Ghita' AND a.role = 'admin'")
        .execute(&pool)
        .await?;
    let owner = signed_in(&app, &pool, "o@example.org", "Omar Proprio", "owner").await?;
    let shown = async |who| Ok::<_, Box<dyn Error>>(get(&app, "/admin", Some(who)).await?);
    for who in [&admin, &owner] {
        let html = shown(who).await?.1;
        let (_, warning) = html.split_once(r#"<section class="a-regarder""#).ok_or("aucun avertissement")?;
        let warning = warning.split("</section>").next().unwrap_or_default();
        assert!(warning.contains("Un seul propriétaire actif"), "{warning}");
        assert!(warning.contains(r#"<a href="/admin/team">Équipe</a>"#), "{warning}");
    }
    // Qui ne gère pas l'équipe n'en sait rien.
    let (status, html) = shown(&agent).await?;
    assert!(status == StatusCode::OK && !html.contains("propriétaire actif"), "{status} {html}");
    sqlx::query("INSERT INTO agents (email, display_name, role) VALUES ('p@example.org', 'Paul Proprio', 'owner')")
        .execute(&pool)
        .await?;
    assert!(!shown(&owner).await?.1.contains("propriétaire actif"));
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE role = 'owner'").execute(&pool).await?;
    assert!(shown(&admin).await?.1.contains("Aucun propriétaire actif"));
    Ok(())
}

/// AC-RBAC-5-4 (G13) : avec un seul propriétaire actif, l'avertissement s'affiche aux administrateurs et aux
/// propriétaires (un propriétaire désactivé ne compte pas) ; il disparaît dès qu'un deuxième propriétaire est actif, et
/// change de texte quand il n'en reste aucun.
#[tokio::test]
async fn ac_p5_t14_single_owner_warning() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "a@example.org", "Amina Admin", "admin").await?;
    let owner = signed_in(&app, &pool, "o@example.org", "Omar Proprio", "owner").await?;
    let warning = "Un seul propriétaire actif";
    for who in [&admin, &owner] {
        assert!(get(&app, "/admin/team", Some(who)).await?.1.contains(warning));
    }
    // Un propriétaire désactivé ne compte pas.
    sqlx::query("INSERT INTO agents (email, display_name, role, disabled_at) VALUES ('q@example.org', 'Ancien Proprio', 'owner', now())")
        .execute(&pool)
        .await?;
    assert!(get(&app, "/admin/team", Some(&admin)).await?.1.contains(warning));
    sqlx::query("INSERT INTO agents (email, display_name, role) VALUES ('p@example.org', 'Paul Proprio', 'owner')")
        .execute(&pool)
        .await?;
    let html = get(&app, "/admin/team", Some(&admin)).await?.1;
    assert!(!html.contains(warning) && !html.contains("Aucun propriétaire actif"), "{html}");
    // Plus aucun propriétaire actif : l'avertissement le dit, plus fort.
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE role = 'owner'").execute(&pool).await?;
    assert!(get(&app, "/admin/team", Some(&admin)).await?.1.contains("Aucun propriétaire actif"));
    Ok(())
}
