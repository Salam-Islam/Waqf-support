//! P1-T11b1b : page `/admin/tags` (catalogue des tags, admin seulement). Données inventées, domaines example.*.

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

const GOOD: &str = "slug=urgent&fr=Urgent&ar=%D8%B9%D8%A7%D8%AC%D9%84&en=Urgent&color=%232e7d32";

async fn tag_count(pool: &PgPool) -> R<i64> {
    Ok(sqlx::query_scalar("SELECT count(*) FROM tags").fetch_one(pool).await?)
}

async fn audit_actions(pool: &PgPool) -> R<Vec<String>> {
    Ok(sqlx::query_scalar("SELECT action FROM audit.audit_log ORDER BY seq").fetch_all(pool).await?)
}

async fn tag_id(pool: &PgPool, slug: &str) -> R<String> {
    Ok(sqlx::query_scalar("SELECT id::text FROM tags WHERE slug = $1").bind(slug).fetch_one(pool).await?)
}

/// P1-T22j : sans étiquette, une phrase ; jamais un tableau réduit à ses titres de colonnes.
#[tokio::test]
async fn ac_p1_t22_no_tag_says_so() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "a@example.org", "admin").await?;
    let empty = "Aucune étiquette pour l&#39;instant.";
    let (code, html) = get(&app, "/admin/tags", &admin).await?;
    assert!(code == StatusCode::OK && html.contains(empty) && !html.contains("<table"), "{html}");
    sqlx::query("INSERT INTO tags (slug, label, color) VALUES ('son', '{\"fr\":\"Son\",\"ar\":\"صوت\",\"en\":\"Sound\"}', '#2e7d32')")
        .execute(&pool)
        .await?;
    let html = get(&app, "/admin/tags", &admin).await?.1;
    assert!(!html.contains(empty) && html.contains("<table"), "{html}");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_admin_tags_page_lists_catalogue() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "a@example.org", "admin").await?;
    sqlx::query("INSERT INTO tags (slug, label, color) VALUES ('urgent', '{\"fr\":\"Urgent\",\"ar\":\"عاجل\",\"en\":\"Urgent\"}', '#2e7d32')")
        .execute(&pool)
        .await?;
    let (code, html) = get(&app, "/admin/tags", &admin).await?;
    assert_eq!(code, StatusCode::OK);
    for expected in [
        "<h1>",
        "<bdi>urgent</bdi>",
        "<bdi>عاجل</bdi>",
        r##"fill="#2e7d32""##,
        r#"<th role="columnheader" scope="col">"#,
        r#"type="color""#,
        r#"lang="ar""#,
        r#"dir="rtl""#,
    ] {
        assert!(html.contains(expected), "{expected} absent : {html}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_admin_tags_hidden_from_non_admin() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    sqlx::query("INSERT INTO tags (slug, label, color) VALUES ('urgent', '{\"fr\":\"U\",\"ar\":\"U\",\"en\":\"U\"}', '#2e7d32')")
        .execute(&pool)
        .await?;
    let id = tag_id(&pool, "urgent").await?;
    for (n, role) in ["agent", "viewer", "kb_editor"].into_iter().enumerate() {
        let who = signed_in(&app, &pool, &format!("u{n}@example.org"), role).await?;
        assert_eq!(get(&app, "/admin/tags", &who).await?.0, StatusCode::NOT_FOUND, "{role}");
        for uri in ["/admin/tags".to_owned(), format!("/admin/tags/{id}/archive"), format!("/admin/tags/{id}/restore")]
        {
            assert_eq!(post(&app, &uri, &who, GOOD, true).await?.0, StatusCode::NOT_FOUND, "{role} {uri}");
        }
    }
    assert_eq!(tag_count(&pool).await?, 1);
    let archived: bool = sqlx::query_scalar("SELECT archived_at IS NOT NULL FROM tags").fetch_one(&pool).await?;
    assert!(!archived);
    assert!(audit_actions(&pool).await?.is_empty());
    // Non connecté : redirection vers la connexion, comme les autres pages.
    let res = app.clone().oneshot(Request::get("/admin/tags").body(Body::empty())?).await?;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()), Some("/login?next=%2Fadmin%2Ftags"));
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_admin_tags_create_then_listed() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "a@example.org", "admin").await?;
    let (code, location, _) = post(&app, "/admin/tags", &admin, GOOD, true).await?;
    assert_eq!((code, location.as_deref()), (StatusCode::OK, Some("/admin/tags")));
    let (_, html) = get(&app, "/admin/tags", &admin).await?;
    assert!(html.contains("<bdi>urgent</bdi>") && html.contains("<bdi>عاجل</bdi>"), "{html}");
    assert_eq!(audit_actions(&pool).await?, ["tag.created"]);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_admin_tags_invalid_input_422() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "a@example.org", "admin").await?;
    for bad in [
        "slug=Mauvais%20Slug&fr=Urgent&ar=x&en=Urgent&color=%232e7d32",
        "slug=urgent&fr=&ar=x&en=Urgent&color=%232e7d32",
        "slug=urgent&fr=Urgent&ar=x&en=Urgent&color=red",
        "slug=urgent&fr=Urgent&ar=x&en=Urgent",
        "slug=%3Cscript%3E&fr=Urgent&ar=x&en=Urgent&color=%232e7d32",
    ] {
        let (code, _, html) = post(&app, "/admin/tags", &admin, bad, true).await?;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
        assert!(html.contains("<h1>") && html.contains("role=\"alert\""), "page avec son message : {html}");
        assert!(!html.contains("<script>"), "la saisie n'est jamais recopiée sans échappement : {html}");
    }
    assert_eq!(tag_count(&pool).await?, 0);
    assert!(audit_actions(&pool).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_admin_tags_slug_taken_409() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "a@example.org", "admin").await?;
    assert_eq!(post(&app, "/admin/tags", &admin, GOOD, true).await?.0, StatusCode::OK);
    let (code, _, html) = post(&app, "/admin/tags", &admin, GOOD, true).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("<h1>") && html.contains("role=\"alert\""), "{html}");
    assert_eq!(tag_count(&pool).await?, 1);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_admin_tags_archive_restore() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "a@example.org", "admin").await?;
    post(&app, "/admin/tags", &admin, GOOD, true).await?;
    let id = tag_id(&pool, "urgent").await?;
    let archived = || async {
        Ok::<bool, Box<dyn Error>>(
            sqlx::query_scalar("SELECT archived_at IS NOT NULL FROM tags").fetch_one(&pool).await?,
        )
    };
    let (code, location, _) = post(&app, &format!("/admin/tags/{id}/archive"), &admin, "", true).await?;
    assert_eq!((code, location.as_deref(), archived().await?), (StatusCode::OK, Some("/admin/tags"), true));
    // Déjà archivé : même réponse, rien de plus à l'audit.
    assert_eq!(post(&app, &format!("/admin/tags/{id}/archive"), &admin, "", true).await?.0, StatusCode::OK);
    let (code, location, _) = post(&app, &format!("/admin/tags/{id}/restore"), &admin, "", true).await?;
    assert_eq!((code, location.as_deref(), archived().await?), (StatusCode::OK, Some("/admin/tags"), false));
    assert_eq!(audit_actions(&pool).await?, ["tag.created", "tag.archived", "tag.restored"]);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_admin_tags_post_requires_csrf() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "a@example.org", "admin").await?;
    assert_eq!(post(&app, "/admin/tags", &admin, GOOD, false).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(tag_count(&pool).await?, 0);
    post(&app, "/admin/tags", &admin, GOOD, true).await?;
    let id = tag_id(&pool, "urgent").await?;
    assert_eq!(post(&app, &format!("/admin/tags/{id}/archive"), &admin, "", false).await?.0, StatusCode::FORBIDDEN);
    let archived: bool = sqlx::query_scalar("SELECT archived_at IS NOT NULL FROM tags").fetch_one(&pool).await?;
    assert!(!archived);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_admin_tags_unknown_id_404() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "a@example.org", "admin").await?;
    for id in ["pas-un-uuid", "0190a8f0-0000-7000-8000-0000000000ff"] {
        for action in ["archive", "restore"] {
            let (code, ..) = post(&app, &format!("/admin/tags/{id}/{action}"), &admin, "", true).await?;
            assert_eq!(code, StatusCode::NOT_FOUND, "{id} {action}");
        }
    }
    assert!(audit_actions(&pool).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_admin_tags_no_inline_style() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "a@example.org", "admin").await?;
    post(&app, "/admin/tags", &admin, GOOD, true).await?;
    let (_, html) = get(&app, "/admin/tags", &admin).await?;
    let lower = html.to_lowercase();
    assert!(lower.contains("<bdi>urgent</bdi>"));
    assert!(!lower.contains("style=") && !lower.contains("<style"), "{html}");
    let inline_script =
        lower.split("<script").skip(1).any(|s| !s.trim_start().starts_with("src=") && !s.contains(" src="));
    assert!(!inline_script, "{html}");
    let handler = lower.split('<').skip(1).any(|tag| {
        let tag = tag.split('>').next().unwrap_or("");
        tag.split_whitespace().any(|w| w.starts_with("on") && w.contains('='))
    });
    assert!(!handler, "{html}");
    Ok(())
}

/// Le lien vers le catalogue n'apparaît que pour un admin : un autre agent n'a pas à voir une page qui lui répond 404.
#[tokio::test]
async fn ac_p1_t11_admin_tags_link_for_admin_only() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "a@example.org", "admin").await?;
    let (status, html) = get(&app, "/admin", &admin).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"<a href="/admin/tags">Étiquettes</a>"#), "{html}");
    for (email, role) in [("b@example.org", "agent"), ("c@example.org", "viewer"), ("d@example.org", "kb_editor")] {
        let other = signed_in(&app, &pool, email, role).await?;
        let (status, html) = get(&app, "/inbox", &other).await?;
        assert_eq!(status, StatusCode::OK, "{role}");
        assert!(!html.contains(r#"href="/admin"#), "{role} : {html}");
    }
    Ok(())
}

/// Depuis le catalogue, un lien ramène à la boîte de réception.
#[tokio::test]
async fn ac_p1_t11_admin_tags_back_to_inbox() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "a@example.org", "admin").await?;
    let (_, html) = get(&app, "/admin/tags", &admin).await?;
    // P1-T22e : la navigation commune y mène, sans second lien dans la page.
    assert!(html.contains(r#"<a id="view-mine" class="rail-lien" href="/inbox?view=mine""#), "{html}");
    Ok(())
}

/// Après un refus, l'admin retrouve sa saisie (échappée) et le message reçoit le focus : rien à retaper.
#[tokio::test]
async fn ac_p1_t11_admin_tags_refusal_keeps_input() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "a@example.org", "admin").await?;
    let (_, html) = get(&app, "/admin/tags", &admin).await?;
    assert!(html.contains(r##"name="color" type="color" value="#2e7d32""##) && !html.contains("autofocus"), "{html}");
    let bad = "slug=Mauvais%20Slug&fr=Horaires%20%22A%22&ar=%D8%B9%D8%A7%D8%AC%D9%84&en=%3Cb%3EUrgent&color=%23112233";
    let (code, _, html) = post(&app, "/admin/tags", &admin, bad, true).await?;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains(r#"<p role="alert" class="form-error" tabindex="-1" autofocus>"#), "{html}");
    assert!(html.contains(r#"value="Mauvais Slug""#) && html.contains(r#"value="عاجل""#), "{html}");
    assert!(html.contains(r##"value="#112233""##), "{html}");
    assert!(!html.contains("<b>Urgent") && !html.contains(r#""A""#), "saisie échappée : {html}");
    assert!(
        html.contains(r#"value="Horaires &#34;A&#34;""#) && html.contains(r#"value="&#60;b&#62;Urgent""#),
        "{html}"
    );
    // Une couleur invalide n'est jamais recopiée : la couleur par défaut revient.
    let (code, _, html) =
        post(&app, "/admin/tags", &admin, "slug=urgent&fr=U&ar=x&en=U&color=%22%3E%3Cb%3E", true).await?;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains(r##"name="color" type="color" value="#2e7d32""##) && !html.contains("<b>"), "{html}");
    // Identifiant déjà pris : même règle.
    assert_eq!(post(&app, "/admin/tags", &admin, GOOD, true).await?.0, StatusCode::OK);
    let (code, _, html) = post(&app, "/admin/tags", &admin, GOOD, true).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(
        html.contains(r#"value="urgent""#) && html.contains(r#"value="عاجل""#) && html.contains("autofocus"),
        "{html}"
    );
    Ok(())
}

/// P5-T14c2a : chaque page d'administration suit son droit. Le propriétaire a les deux ; un agent à qui « catalogue des
/// étiquettes » (D6) est donné ouvre les étiquettes, pas la réception des emails (D23) ; le lien du menu suit.
#[tokio::test]
async fn ac_p5_t14_admin_routes_follow_rights() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = signed_in(&app, &pool, "owner@example.org", "owner").await?;
    assert_eq!(get(&app, "/admin/tags", &owner).await?.0, StatusCode::OK);
    assert_eq!(get(&app, "/admin/emails", &owner).await?.0, StatusCode::OK);
    let tagger = signed_in(&app, &pool, "tagger@example.org", "agent").await?;
    assert_eq!(get(&app, "/admin", &tagger).await?.0, StatusCode::NOT_FOUND, "sans le droit, pas de page");
    sqlx::query(
        "INSERT INTO agent_grants (agent_id, grant_name, granted_by, granted_at)
         SELECT t.id, 'tag_catalog', o.id, now() FROM agents t, agents o
         WHERE t.email = 'tagger@example.org' AND o.email = 'owner@example.org'",
    )
    .execute(&pool)
    .await?;
    assert_eq!(get(&app, "/admin/tags", &tagger).await?.0, StatusCode::OK);
    assert_eq!(get(&app, "/admin/emails", &tagger).await?.0, StatusCode::NOT_FOUND);
    let (_, home) = get(&app, "/admin", &tagger).await?;
    assert!(home.contains("/admin/tags") && !home.contains("/admin/emails"), "liens selon les droits");
    // Le geste aussi, et l'audit est à son nom.
    assert_eq!(post(&app, "/admin/tags", &tagger, GOOD, true).await?.0, StatusCode::OK);
    let by_tagger: bool = sqlx::query_scalar(
        "SELECT a.actor_id = g.id FROM audit.audit_log a, agents g
         WHERE a.action = 'tag.created' AND g.email = 'tagger@example.org'",
    )
    .fetch_one(&pool)
    .await?;
    assert!(by_tagger);
    Ok(())
}

const SECOND: &str = "slug=ecran&fr=%C3%89cran&ar=%D8%B4%D8%A7%D8%B4%D8%A9&en=Screen&color=%232e7d32";
const EDIT: &str = "version=1&fr=Panne&ar=%D8%B9%D8%B7%D9%84&en=Failure&color=%23aabbcc&description=Aide+%3Cici%3E";

/// Admin, deux étiquettes (`urgent`, `ecran`) et leurs identifiants.
async fn two_tags(app: &Router, pool: &PgPool) -> R<(Agent, String, String)> {
    let admin = signed_in(app, pool, "a@example.org", "admin").await?;
    post(app, "/admin/tags", &admin, GOOD, true).await?;
    post(app, "/admin/tags", &admin, SECOND, true).await?;
    Ok((admin, tag_id(pool, "urgent").await?, tag_id(pool, "ecran").await?))
}

#[tokio::test]
async fn ac_p2_t26_admin_edit_tag_then_stale_and_invalid_refused() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (admin, id, other) = two_tags(&app, &pool).await?;
    let uri = format!("/admin/tags/{id}");
    let (code, html) = get(&app, &uri, &admin).await?;
    assert_eq!(code, StatusCode::OK);
    assert!(html.contains(r#"name="version" value="1""#) && html.contains("Fusionner dans"), "{html}");
    assert!(html.contains(&format!("/admin/tags/{id}")) && html.contains(&other), "identifiants : {html}");
    // La version vaut 1 : une version illisible ne doit pas passer pour elle.
    let unreadable = "version=abc&fr=x&ar=x&en=x&color=%23aabbcc";
    assert_eq!(post(&app, &uri, &admin, unreadable, true).await?.0, StatusCode::CONFLICT);
    let (code, location, _) = post(&app, &uri, &admin, EDIT, true).await?;
    assert_eq!((code, location.as_deref()), (StatusCode::OK, Some("/admin/tags")));
    let (_, list) = get(&app, "/admin/tags", &admin).await?;
    assert!(list.contains("Panne") && list.contains("Aide &#60;ici&#62;"), "{list}");
    assert!(audit_actions(&pool).await?.contains(&"tag.updated".to_owned()));
    let slug: String =
        sqlx::query_scalar("SELECT slug FROM tags WHERE id = $1::uuid").bind(&id).fetch_one(&pool).await?;
    assert_eq!(slug, "urgent");

    let (code, _, html) = post(&app, &uri, &admin, EDIT, true).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("role=\"alert\"") && html.contains(r#"name="version" value="2""#), "{html}");
    for bad in ["version=2&fr=&ar=x&en=x&color=%23aabbcc", "version=2&fr=x&ar=x&en=x&color=red"] {
        assert_eq!(post(&app, &uri, &admin, bad, true).await?.0, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    }
    for unknown in ["/admin/tags/x", "/admin/tags/0190a8f0-0000-7000-8000-0000000000ff"] {
        assert_eq!(get(&app, unknown, &admin).await?.0, StatusCode::NOT_FOUND);
        assert_eq!(post(&app, unknown, &admin, EDIT, true).await?.0, StatusCode::NOT_FOUND);
    }
    post(&app, &format!("{uri}/archive"), &admin, "", true).await?;
    assert_eq!(get(&app, &uri, &admin).await?.0, StatusCode::CONFLICT);
    assert_eq!(
        post(&app, &uri, &admin, "version=2&fr=x&ar=x&en=x&color=%23aabbcc", true).await?.0,
        StatusCode::CONFLICT
    );
    Ok(())
}

#[tokio::test]
async fn ac_p2_t26_admin_invalid_stale_edit_stays_stale() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (admin, id, _) = two_tags(&app, &pool).await?;
    let uri = format!("/admin/tags/{id}");
    post(&app, &uri, &admin, EDIT, true).await?;
    // Page lue en version 1, devenue périmée, envoyée avec une saisie invalide : le refus garde la version vue.
    let (code, _, html) = post(&app, &uri, &admin, "version=1&fr=&ar=x&en=x&color=%23aabbcc", true).await?;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains(r#"name="version" value="1""#), "{html}");
    let fixed = "version=1&fr=x&ar=x&en=x&color=%23aabbcc";
    assert_eq!(post(&app, &uri, &admin, fixed, true).await?.0, StatusCode::CONFLICT);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t26_admin_merge_asks_confirmation_then_merges() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (admin, from, into) = two_tags(&app, &pool).await?;
    let uri = format!("/admin/tags/{from}/merge");
    let (code, location, html) = post(&app, &uri, &admin, &format!("version=1&into={into}"), true).await?;
    assert_eq!((code, location), (StatusCode::OK, None));
    assert!(html.contains("Demandes touchées : <strong>0</strong>") && html.contains("définitive"), "{html}");
    assert!(html.contains("<bdi>Urgent</bdi> → <bdi>Écran</bdi>"), "sens de la fusion : {html}");
    assert!(!audit_actions(&pool).await?.contains(&"tag.merged".to_owned()), "rien sans confirmation");

    for (form, why) in [
        (format!("version=1&into={from}"), "elle-même"),
        ("version=1&into=x".to_owned(), "cible illisible"),
        ("version=1&into=0190a8f0-0000-7000-8000-0000000000ff".to_owned(), "cible inconnue"),
        (format!("version=9&into={into}"), "page périmée"),
        (format!("version=abc&into={into}"), "version illisible"),
        (format!("version=1&into={into}&into_version=9&confirm=1"), "cible modifiée"),
        (format!("version=1&into={into}&confirm=1"), "sans version de cible"),
    ] {
        assert_eq!(post(&app, &uri, &admin, &form, true).await?.0, StatusCode::CONFLICT, "{why}");
    }
    let done = format!("version=1&into={into}&into_version=1&confirm=1");
    assert_eq!(post(&app, &uri, &admin, &done, false).await?.0, StatusCode::FORBIDDEN);
    let (code, location, _) = post(&app, &uri, &admin, &done, true).await?;
    assert_eq!((code, location.as_deref()), (StatusCode::OK, Some("/admin/tags")));
    let (_, list) = get(&app, "/admin/tags", &admin).await?;
    assert!(list.contains("Fusionnée dans <bdi>ecran</bdi>"), "{list}");
    assert!(!list.contains(&format!("/admin/tags/{from}/restore")), "définitif");
    assert_eq!(post(&app, &format!("/admin/tags/{from}/restore"), &admin, "", true).await?.0, StatusCode::CONFLICT);
    // Vers une étiquette archivée : refusée dès la confirmation.
    let back =
        post(&app, &format!("/admin/tags/{into}/merge"), &admin, &format!("version=1&into={from}"), true).await?;
    assert_eq!(back.0, StatusCode::CONFLICT);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t26_admin_merge_targets_are_other_active_tags() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (admin, from, into) = two_tags(&app, &pool).await?;
    let third = "slug=ancien&fr=Ancien&ar=x&en=Old&color=%232e7d32";
    post(&app, "/admin/tags", &admin, third, true).await?;
    let old = tag_id(&pool, "ancien").await?;
    post(&app, &format!("/admin/tags/{old}/archive"), &admin, "", true).await?;
    let (_, html) = get(&app, &format!("/admin/tags/{from}"), &admin).await?;
    let offered = |id: &str| html.contains(&format!(r#"<option value="{id}">"#));
    assert_eq!((offered(&into), offered(&from), offered(&old)), (true, false, false), "{html}");
    Ok(())
}

/// Au plafond, la fusion est proposée ; une demande de plus, elle ne l'est plus.
#[tokio::test]
async fn ac_p2_t26_admin_merge_confirmation_stops_above_the_cap() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (admin, from, into) = two_tags(&app, &pool).await?;
    let uri = format!("/admin/tags/{from}/merge");
    let form = format!("version=1&into={into}");
    let max = i32::try_from(limits::TAG_MERGE_MAX_CONVERSATIONS)?;
    for (more, proposed) in [(max, true), (1, false)] {
        sqlx::query(
            "WITH c AS (INSERT INTO contacts SELECT FROM generate_series(1, $1) RETURNING id),
             v AS (INSERT INTO conversations (contact_id, channel, status, status_since)
                   SELECT id, 'email', 'open', '2026-01-01' FROM c RETURNING id)
             INSERT INTO conversation_tags (conversation_id, tag_id) SELECT id, $2::uuid FROM v",
        )
        .bind(more)
        .bind(&from)
        .execute(&pool)
        .await?;
        let (code, _, html) = post(&app, &uri, &admin, &form, true).await?;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(html.contains(r#"name="confirm""#), proposed, "{html}");
        assert_eq!(html.contains("form-error"), !proposed, "{html}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p2_t26_admin_edit_and_merge_follow_the_catalogue_right() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, id, into) = two_tags(&app, &pool).await?;
    let merge = format!("version=1&into={into}");
    let uri = format!("/admin/tags/{id}");
    for (role, allowed) in [("viewer", false), ("agent", false), ("kb_editor", false), ("owner", true)] {
        let who = signed_in(&app, &pool, &format!("{role}@example.org"), role).await?;
        let expected = if allowed { StatusCode::OK } else { StatusCode::NOT_FOUND };
        assert_eq!(get(&app, &uri, &who).await?.0, expected, "{role}");
        assert_eq!(post(&app, &format!("{uri}/merge"), &who, &merge, true).await?.0, expected, "{role}");
        assert_eq!(post(&app, &uri, &who, EDIT, true).await?.0, expected, "{role}");
    }
    let who = signed_in(&app, &pool, "tagger@example.org", "agent").await?;
    sqlx::query(
        "INSERT INTO agent_grants (agent_id, grant_name, granted_by, granted_at)
         SELECT t.id, 'tag_catalog', o.id, now() FROM agents t, agents o
         WHERE t.email = 'tagger@example.org' AND o.email = 'owner@example.org'",
    )
    .execute(&pool)
    .await?;
    assert_eq!(get(&app, &uri, &who).await?.0, StatusCode::OK);
    Ok(())
}

/// La page d'administration et celle de modification en arabe, de droite à gauche.
#[tokio::test]
async fn ac_p2_t26_admin_edit_page_in_arabic() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (admin, id, _) = two_tags(&app, &pool).await?;
    let req = Request::get(format!("/admin/tags/{id}"))
        .header(header::COOKIE, &admin.cookies)
        .header(header::ACCEPT_LANGUAGE, "ar");
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    assert!(html.contains(r#"dir="rtl""#) && html.contains("تعديل الوسم") && html.contains("دمج في"), "{html}");
    Ok(())
}
