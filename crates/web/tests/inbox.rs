//! P1-T8a : liste de l'inbox, sur une vraie base.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::{AgentId, Timestamp};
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

/// Un agent de rôle `role` et le cookie de sa session.
async fn signed_in(pool: &PgPool, email: &str, role: &str) -> R<(AgentId, String)> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, 'Aïcha', $2::agent_role) RETURNING id::text",
    )
    .bind(email)
    .bind(role)
    .fetch_one(pool)
    .await?;
    let agent = AgentId::parse(&id)?;
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &hash, agent, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok((agent, format!("__Host-sid={}", token.as_str())))
}

async fn get(app: &Router, uri: &str, cookie: &str) -> R<(StatusCode, String)> {
    let req = Request::get(uri).header(header::COOKIE, cookie).body(Body::empty())?;
    let res = app.clone().oneshot(req).await?;
    let status = res.status();
    let body = to_bytes(res.into_body(), 1 << 22).await?;
    Ok((status, String::from_utf8_lossy(&body).into_owned()))
}

/// Une conversation `subject`, au statut donné, d'un contact « Nadia » ; renvoie son numéro.
async fn conversation(
    pool: &PgPool,
    subject: &str,
    status: &str,
    assignee: Option<AgentId>,
    sensitive: bool,
) -> R<i64> {
    let number: i64 = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'nadia' || gen_random_uuid() || '@example.net', id FROM c)
         INSERT INTO conversations (contact_id, channel, subject, status, status_since, status_by_kind, assignee_id, sensitive)
         SELECT id, 'email', $1, $2::conv_status, now(), CASE WHEN $2 IN ('resolved', 'spam') THEN 'system' END, $3::uuid, $4
         FROM c RETURNING number",
    )
    .bind(subject)
    .bind(status)
    .bind(assignee.map(|a| a.to_string()))
    .bind(sensitive)
    .fetch_one(pool)
    .await?;
    Ok(number)
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8a_requires_session(pool: PgPool) -> R<()> {
    let res = app(&pool)?.oneshot(Request::get("/inbox").body(Body::empty())?).await?;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()), Some("/login"));
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8a_views_match_status(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (me, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let (other, _) = signed_in(&pool, "b@example.org", "agent").await?;
    conversation(&pool, "sujet-libre", "open", None, false).await?;
    conversation(&pool, "sujet-mien", "pending", Some(me), false).await?;
    conversation(&pool, "sujet-autre", "open", Some(other), false).await?;
    conversation(&pool, "sujet-attente", "pending", None, false).await?;
    conversation(&pool, "sujet-resolu", "resolved", None, false).await?;
    conversation(&pool, "sujet-spam", "spam", None, false).await?;
    conversation(&pool, "sujet-sensible", "open", Some(other), true).await?;
    let all = ["libre", "mien", "autre", "attente", "resolu", "spam", "sensible"];
    for (view, expected) in [
        ("unassigned", &["libre"][..]),
        ("mine", &["mien"]),
        ("pending", &["mien", "attente"]),
        ("open", &["libre", "autre", "sensible"]),
        ("resolved", &["resolu"]),
        ("spam", &["spam"]),
        ("sensitive", &["sensible"]),
    ] {
        let (status, body) = get(&app, &format!("/inbox?view={view}"), &cookie).await?;
        assert_eq!(status, StatusCode::OK, "{view}");
        for subject in all {
            let shown = body.contains(&format!("sujet-{subject}<"));
            assert_eq!(shown, expected.contains(&subject), "vue {view}, sujet {subject}");
        }
    }
    assert_eq!(get(&app, "/inbox?view=late", &cookie).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(get(&app, "/inbox?view=open&after=XX-1", &cookie).await?.0, StatusCode::NOT_FOUND);
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8a_sensitive_visibility(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, viewer) = signed_in(&pool, "v@example.org", "viewer").await?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let hidden = conversation(&pool, "sujet-sensible", "open", None, true).await?;
    conversation(&pool, "sujet-normal", "open", None, false).await?;
    let (status, body) = get(&app, "/inbox?view=open", &viewer).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("sujet-normal") && !body.contains("sujet-sensible"));
    assert!(!body.contains("view=sensitive"), "pas d'onglet Sensibles pour un viewer");
    assert_eq!(get(&app, "/inbox?view=sensitive", &viewer).await?.0, StatusCode::NOT_FOUND);
    // Une conversation sensible ne sert pas non plus de point de départ d'une page.
    let (_, body) = get(&app, &format!("/inbox?view=open&after=WS-{hidden}"), &viewer).await?;
    assert!(!body.contains("sujet-normal"), "curseur invisible : page vide");
    let (_, body) = get(&app, "/inbox?view=open", &agent).await?;
    assert!(body.contains("sujet-normal") && body.contains("sujet-sensible"));
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8a_pagination_bounded_and_stable(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    for n in 0..55 {
        conversation(&pool, &format!("page-{n:02}"), "open", None, false).await?;
    }
    sqlx::query("UPDATE conversations SET updated_at = '2026-01-01'::timestamptz + number * interval '1 minute'")
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE conversations SET priority = 'urgent' WHERE subject = 'page-54'").execute(&pool).await?;
    let (_, first) = get(&app, "/inbox?view=open", &cookie).await?;
    let shown = |body: &str| (0..55).filter(|n| body.contains(&format!("page-{n:02}<"))).collect::<Vec<_>>();
    // L'urgente d'abord, puis la plus ancienne activité.
    assert!(first.find("page-54").zip(first.find("page-00")).is_some_and(|(urgent, old)| urgent < old));
    assert_eq!(shown(&first).len(), 50);
    let next = first.split("after=").nth(1).and_then(|rest| rest.split('"').next()).ok_or("lien suivant")?;
    let (_, second) = get(&app, &format!("/inbox?view=open&after={next}"), &cookie).await?;
    let mut all = shown(&first);
    all.extend(shown(&second));
    all.sort_unstable();
    assert_eq!(all, (0..55).collect::<Vec<_>>(), "chaque conversation une fois");
    assert!(!second.contains("after="), "dernière page");
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8a_subject_escaped(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    conversation(&pool, "<script>alert(1)</script><img src=x onerror=alert(2)>", "open", None, false).await?;
    let (_, body) = get(&app, "/inbox?view=open", &cookie).await?;
    assert!(body.contains("&#60;script&#62;alert(1)") || body.contains("&lt;script&gt;alert(1)"), "{body}");
    assert!(!body.contains("<script>alert") && !body.contains("<img src=x"));
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8a_bidi_controls_neutralized(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let controls =
        ['\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}'];
    let subject: String = controls.iter().map(|c| format!("x{c}")).collect();
    conversation(&pool, &format!("bidi-{subject}"), "open", None, false).await?;
    sqlx::query("UPDATE contacts SET display_name = 'Nadia' || chr(8238) || 'gpj.exe'").execute(&pool).await?;
    let (_, body) = get(&app, "/inbox?view=open", &cookie).await?;
    assert!(!body.contains(controls), "aucun contrôle bidirectionnel affiché");
    assert!(body.contains("<bdi>bidi-xxxxxxxxx</bdi>"), "{body}");
    assert!(body.contains("<bdi>Nadiagpj.exe</bdi> &lt;<bdi dir=\"ltr\">nadia"), "nom puis adresse, chacun isolé");
    Ok(())
}
