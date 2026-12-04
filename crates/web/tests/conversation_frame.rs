//! P1-T6c : HTML d'un email dans une iframe isolée (route à CSP propre), et texte nouveau sur la page.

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

/// Une conversation (sensible ou non) avec un message reçu ; renvoie (numéro, id du message).
async fn with_message(
    pool: &PgPool,
    sensitive: bool,
    text: &str,
    new_text: Option<&str>,
    html: &str,
) -> R<(i64, String)> {
    let row: (i64, String) = sqlx::query_as(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
              v AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since, sensitive)
                    SELECT id, 'email', 'Écran', 'open', now(), $1 FROM c RETURNING id, number, contact_id)
         INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, body_new_text, body_html_clean)
         SELECT v.id, 'inbound', v.contact_id, $2, $3, $4 FROM v RETURNING (SELECT number FROM v), id::text",
    )
    .bind(sensitive)
    .bind(text)
    .bind(new_text)
    .bind(html)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

async fn get_full(app: &Router, uri: &str, cookie: &str) -> R<(StatusCode, header::HeaderMap, String)> {
    let req = Request::get(uri).header(header::COOKIE, cookie).body(Body::empty())?;
    let res = app.clone().oneshot(req).await?;
    let (status, headers) = (res.status(), res.headers().clone());
    let body = to_bytes(res.into_body(), 1 << 22).await?;
    Ok((status, headers, String::from_utf8_lossy(&body).into_owned()))
}

/// En-têtes exacts de la route ; le HTML stocké est nettoyé de nouveau (ici, un HTML piégé écrit sans nettoyage).
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t6_html_route_strict_csp(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let trap = "<p onclick=\"x()\">Salam</p><script>alert(1)</script><a href=\"javascript:y()\">l</a><img src=\"https://t.example/p\">";
    let (n, id) = with_message(&pool, false, "Salam", None, trap).await?;
    let (status, headers, body) = get_full(&app, &format!("/c/WS-{n}/m/{id}/html"), &cookie).await?;
    assert_eq!(status, StatusCode::OK);
    let h = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
    assert_eq!(h("content-type"), "text/html; charset=utf-8");
    assert_eq!(h("x-content-type-options"), "nosniff");
    assert_eq!(h("cache-control"), "no-store");
    assert_eq!(h("referrer-policy"), "no-referrer");
    assert_eq!(
        h("content-security-policy"),
        "default-src 'none'; img-src data:; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'; \
         frame-ancestors 'self'; sandbox allow-popups allow-popups-to-escape-sandbox"
    );
    assert_eq!(headers.get_all("content-security-policy").iter().count(), 1, "une seule CSP");
    assert!(body.contains("<p>Salam</p>"), "{body}");
    for active in ["onclick", "<script", "javascript:", "t.example"] {
        assert!(!body.contains(active), "{active} : {body}");
    }
    // Les autres pages gardent la CSP globale.
    let (_, page, _) = get_full(&app, &format!("/c/WS-{n}"), &cookie).await?;
    let csp = page.get("content-security-policy").and_then(|v| v.to_str().ok()).unwrap_or_default();
    assert!(csp.contains("frame-ancestors 'none'") && csp.contains("frame-src 'self'"), "{csp}");
    Ok(())
}

/// Ajout 1 de l'architecte : même portée que la page, et la lecture sensible est auditée par la route elle-même.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t6_frame_route_enforces_scope_and_audit(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, viewer) = signed_in(&pool, "v@example.org", "viewer").await?;
    let (agent, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let (n, id) = with_message(&pool, true, "texte", None, "<p>sensible</p>").await?;
    let uri = format!("/c/WS-{n}/m/{id}/html");
    let audits = |pool: PgPool| async move {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM audit.audit_log WHERE action = 'conversation.sensitive_viewed' AND actor_id = $1::uuid",
        )
        .bind(agent.to_string())
        .fetch_one(&pool)
        .await
    };
    assert_eq!(get_full(&app, &uri, &viewer).await?.0, StatusCode::NOT_FOUND);
    let res = app.clone().oneshot(Request::get(&uri).body(Body::empty())?).await?;
    assert_eq!(res.status(), StatusCode::SEE_OTHER, "sans session");
    assert_eq!(audits(pool.clone()).await?, 0);
    let (status, _, body) = get_full(&app, &uri, &cookie).await?;
    assert_eq!((status, body.contains("<p>sensible</p>")), (StatusCode::OK, true));
    assert_eq!(audits(pool.clone()).await?, 1);
    Ok(())
}

/// Ajout 4 : l'URL porte l'id du message, qui doit appartenir à la conversation ; un id mal formé est un 404.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t6_html_route_message_must_belong(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let (n, _) = with_message(&pool, false, "a", None, "<p>a</p>").await?;
    let (_, other) = with_message(&pool, false, "b", None, "<p>b</p>").await?;
    for uri in [format!("/c/WS-{n}/m/{other}/html"), format!("/c/WS-{n}/m/1/html"), format!("/c/WS-{n}/m/x'--/html")] {
        assert_eq!(get_full(&app, &uri, &cookie).await?.0, StatusCode::NOT_FOUND, "{uri}");
    }
    Ok(())
}

/// La page montre le texte nouveau, le corps complet sous « Afficher tout », et l'iframe isolée (sans scripts).
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t6_page_shows_new_text_and_sandboxed_frame(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let full = "Merci.\n\nLe 4 déc. 2026, Support <support@example.org> a écrit :\n> Bonjour";
    let (n, id) = with_message(&pool, false, full, Some("Merci."), "<p>Merci.</p>").await?;
    let (status, _, body) = get_full(&app, &format!("/c/WS-{n}"), &cookie).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("<pre dir=\"auto\">Merci.</pre>"), "{body}");
    assert!(body.contains("<summary>Afficher tout</summary>"), "{body}");
    let frame = format!(
        "<iframe src=\"/c/WS-{n}/m/{id}/html\" sandbox=\"allow-popups allow-popups-to-escape-sandbox\" referrerpolicy=\"no-referrer\""
    );
    assert!(body.contains(&frame), "{body}");
    assert!(!body.contains("allow-scripts") && !body.contains("allow-same-origin"));
    Ok(())
}
