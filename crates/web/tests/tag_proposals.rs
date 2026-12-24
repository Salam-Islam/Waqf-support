//! P2-T26b : proposer une étiquette, l'accepter, la refuser. Données inventées, domaines example.*.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::{Timestamp, limits};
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

/// Session d'un agent de rôle `role` : cookie de session et de CSRF, jeton CSRF.
struct Agent {
    cookies: String,
    token: String,
}

async fn signed_in(app: &Router, pool: &PgPool, email: &str, role: &str) -> R<Agent> {
    let id: String = sqlx::query_scalar(
        "WITH a AS (INSERT INTO agents (email, display_name, role)
                    VALUES ($1, 'Aïcha', (CASE WHEN $2::text = 'kb_editor' THEN 'agent' ELSE $2::text END)::agent_role)
                    RETURNING id),
              -- Ancien rôle `kb_editor` : un agent avec ses quatre droits en plus (migration 0050).
              g AS (INSERT INTO agent_grants (agent_id, grant_name, granted_at)
                    SELECT a.id, n::agent_grant, now()
                    FROM a, unnest(ARRAY['bot_edit', 'bot_publish', 'kb_edit', 'kb_publish']) AS n
                    WHERE $2::text = 'kb_editor')
         SELECT id::text FROM a",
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

async fn get(app: &Router, uri: &str, who: &Agent) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(Request::get(uri).header(header::COOKIE, &who.cookies).body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// POST tel que l'envoie htmx, avec ou sans jeton CSRF ; renvoie le code, l'en-tête `Location` et le corps.
async fn post(app: &Router, uri: &str, who: &Agent, form: &str, csrf: bool) -> R<(StatusCode, Option<String>, String)> {
    let mut req = Request::post(uri)
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8");
    if csrf {
        req = req.header("HX-CSRF", &who.token);
    }
    let res = app.clone().oneshot(req.body(Body::from(form.to_owned()))?).await?;
    let status = res.status();
    let location = res.headers().get("HX-Redirect").and_then(|v| v.to_str().ok()).map(str::to_owned);
    Ok((status, location, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

async fn count(pool: &PgPool, sql: &'static str) -> R<i64> {
    Ok(sqlx::query_scalar(sql).fetch_one(pool).await?)
}

/// Une demande ouverte, pour voir le sélecteur d'étiquettes.
async fn request(pool: &PgPool) -> R<String> {
    let number: i64 = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since)
         SELECT id, 'email', 'open', '2026-01-01' FROM c RETURNING number",
    )
    .fetch_one(pool)
    .await?;
    Ok(format!("/c/WS-{number}"))
}

async fn proposal_id(pool: &PgPool) -> R<String> {
    Ok(sqlx::query_scalar("SELECT id::text FROM tag_proposals ORDER BY created_at, id LIMIT 1").fetch_one(pool).await?)
}

const LINK: &str = r#"href="/tags/propose""#;
const PROPOSAL: &str = "fr=%3Cb%3EPanne&ar=%D8%B9%D8%B7%D9%84&en=Outage";

#[tokio::test]
async fn ac_p2_t26_only_who_tags_without_the_catalogue_proposes() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let conversation = request(&pool).await?;
    for (n, (role, proposes)) in
        [("viewer", false), ("agent", true), ("admin", false), ("owner", false)].into_iter().enumerate()
    {
        let who = signed_in(&app, &pool, &format!("r{n}@example.org"), role).await?;
        let expected = if proposes { StatusCode::OK } else { StatusCode::NOT_FOUND };
        assert_eq!(get(&app, "/tags/propose", &who).await?.0, expected, "{role}");
        let html = get(&app, &conversation, &who).await?.1;
        assert_eq!(html.contains(LINK), proposes, "lien pour {role}");
        if !proposes {
            let (code, ..) = post(&app, "/tags/propose", &who, PROPOSAL, true).await?;
            assert_eq!(code, StatusCode::NOT_FOUND, "{role}");
            let id = "0190a8f0-0000-7000-8000-000000000001";
            let (code, ..) = post(&app, &format!("/tags/propose/{id}/withdraw"), &who, "", true).await?;
            assert_eq!(code, StatusCode::NOT_FOUND, "{role}");
        }
    }
    assert_eq!(count(&pool, "SELECT count(*) FROM tag_proposals").await?, 0);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t26_propose_then_the_holder_accepts_once() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let admin = signed_in(&app, &pool, "b@example.org", "admin").await?;
    let (code, ..) = post(&app, "/tags/propose", &agent, PROPOSAL, false).await?;
    assert_eq!(code, StatusCode::FORBIDDEN, "sans jeton CSRF");
    let (code, to, _) = post(&app, "/tags/propose", &agent, PROPOSAL, true).await?;
    assert_eq!((code, to.as_deref()), (StatusCode::OK, Some("/tags/propose")));
    let mine = get(&app, "/tags/propose", &agent).await?.1;
    assert!(mine.contains("&#60;b&#62;Panne") && !mine.contains("<b>Panne"), "texte échappé");
    assert!(mine.contains(r#"<bdi lang="ar" dir="rtl">عطل</bdi>"#), "direction de sa langue");
    let id = proposal_id(&pool).await?;
    assert!(mine.contains(&format!("/tags/propose/{id}/withdraw")));
    let listed = get(&app, "/admin/tags", &admin).await?.1;
    assert!(listed.contains("&#60;b&#62;Panne") && listed.contains("<bdi>Aïcha</bdi>"), "libellés et auteur");
    let accept = format!("/admin/tags/proposals/{id}/accept");
    let refuse = format!("/admin/tags/proposals/{id}/refuse");
    assert!(listed.contains(&accept) && listed.contains(&refuse));
    for uri in [&accept, &refuse] {
        let (code, ..) = post(&app, uri, &agent, "slug=panne&color=%232e7d32", true).await?;
        assert_eq!(code, StatusCode::NOT_FOUND, "un agent ne décide pas");
    }
    let (code, _, html) = post(&app, &accept, &admin, "slug=Pas+Valide&color=%232e7d32", true).await?;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("role=\"alert\""));
    let (code, to, _) = post(&app, &accept, &admin, "slug=panne&color=%232e7d32", true).await?;
    assert_eq!((code, to.as_deref()), (StatusCode::OK, Some("/admin/tags")));
    assert_eq!(count(&pool, "SELECT count(*) FROM tags WHERE slug = 'panne'").await?, 1);
    for uri in [&accept, &refuse] {
        let (code, _, html) = post(&app, uri, &admin, "slug=autre&color=%232e7d32", true).await?;
        assert_eq!(code, StatusCode::CONFLICT, "{uri}");
        assert!(html.contains("déjà été traitée") && html.contains("role=\"alert\""));
    }
    let (code, _, html) = post(&app, &format!("/tags/propose/{id}/withdraw"), &agent, "", true).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("déjà été traitée"));
    for uri in ["/tags/propose/x/withdraw", "/admin/tags/proposals/x/refuse", "/admin/tags/proposals/x/accept"] {
        let who = if uri.starts_with("/admin") { &admin } else { &agent };
        assert_eq!(post(&app, uri, who, "", true).await?.0, StatusCode::NOT_FOUND, "{uri}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p2_t26_refusals_say_why_and_keep_the_input() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let admin = signed_in(&app, &pool, "b@example.org", "admin").await?;
    let (code, _, html) = post(&app, "/tags/propose", &agent, "fr=Seul&ar=&en=", true).await?;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("trois libellés") && html.contains(r#"value="Seul""#));
    sqlx::query("INSERT INTO tags (slug, label, color) VALUES ('t', '{\"fr\":\"Don\",\"ar\":\"x\",\"en\":\"Gift\"}', '#2e7d32')")
        .execute(&pool)
        .await?;
    let (code, _, html) = post(&app, "/tags/propose", &agent, "fr=don&ar=y&en=z", true).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("Une étiquette du catalogue porte déjà"));
    for n in 0..limits::TAG_PROPOSALS_PER_AGENT {
        let form = format!("fr=f{n}&ar=a{n}&en=e{n}");
        assert_eq!(post(&app, "/tags/propose", &agent, &form, true).await?.0, StatusCode::OK);
    }
    let (code, _, html) = post(&app, "/tags/propose", &agent, "fr=F0&ar=q&en=q", true).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("déjà proposé"));
    let (code, _, html) = post(&app, "/tags/propose", &agent, "fr=n&ar=n&en=n", true).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("Vous avez déjà 5 propositions"));
    let id = proposal_id(&pool).await?;
    let (code, to, _) = post(&app, &format!("/tags/propose/{id}/withdraw"), &agent, "", true).await?;
    assert_eq!((code, to.as_deref()), (StatusCode::OK, Some("/tags/propose")));
    let id = proposal_id(&pool).await?;
    let (code, to, _) = post(&app, &format!("/admin/tags/proposals/{id}/refuse"), &admin, "", true).await?;
    assert_eq!((code, to.as_deref()), (StatusCode::OK, Some("/admin/tags")));
    let refused = |slug: &'static str| {
        let (app, pool, admin) = (&app, &pool, &admin);
        async move {
            let id = proposal_id(pool).await?;
            let form = format!("slug={slug}&color=%232e7d32");
            post(app, &format!("/admin/tags/proposals/{id}/accept"), admin, &form, true).await
        }
    };
    let (code, _, html) = refused("t").await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("déjà utilisé"));
    sqlx::query("INSERT INTO tags (slug, label, color) SELECT 's' || n, jsonb_build_object('fr', 'x', 'ar', 'x', 'en', 'x'), '#000000' FROM generate_series(2, $1) n")
        .bind(i32::try_from(limits::TAG_CATALOGUE_MAX)?)
        .execute(&pool)
        .await?;
    let (code, _, html) = refused("libre").await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("Le catalogue est plein"));
    let others = i32::try_from(limits::TAG_PROPOSALS_MAX)?;
    sqlx::query(
        "INSERT INTO tag_proposals (proposed_by, label_fr, label_ar, label_en, created_at)
         SELECT (SELECT id FROM agents WHERE email = 'b@example.org'), 'g' || n, 'h' || n, 'i' || n, now()
         FROM generate_series(1, $1) n",
    )
    .bind(others)
    .execute(&pool)
    .await?;
    let other = signed_in(&app, &pool, "c@example.org", "agent").await?;
    let (code, _, html) = post(&app, "/tags/propose", &other, "fr=n&ar=n&en=n", true).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("Trop de propositions attendent"));
    Ok(())
}
