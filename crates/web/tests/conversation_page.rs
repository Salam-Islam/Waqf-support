//! P1-T8b : page d'une conversation, en texte brut, sur une vraie base.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::{AgentId, Timestamp, limits};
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

/// Un message reçu dans la conversation `number`, avec son `email_meta`.
async fn inbound(pool: &PgPool, number: i64, body: &str, mismatch: bool, suspicion: &[&str], junk: bool) -> R<()> {
    sqlx::query(
        "WITH c AS (SELECT id, contact_id FROM conversations WHERE number = $1),
              m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                    SELECT id, 'inbound', contact_id, $2 FROM c RETURNING id)
         INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, suspicion,
                                 sender_mismatch, category, from_junk)
         SELECT id, sha256(convert_to(id::text, 'UTF8')), sha256(convert_to(id::text || 'r', 'UTF8')),
                'intrus@example.com', '{}', $3, $4, 'human', $5 FROM m",
    )
    .bind(number)
    .bind(body)
    .bind(suspicion)
    .bind(mismatch)
    .bind(junk)
    .execute(pool)
    .await?;
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8b_body_is_text_only(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, "Horaires", "open", None, false).await?;
    inbound(&pool, n, "Salam,\n<script>alert(1)</script><b>gras</b><iframe src=//x>", false, &[], false).await?;
    let (status, body) = get(&app, &format!("/c/WS-{n}"), &cookie).await?;
    assert_eq!(status, StatusCode::OK);
    for active in ["<script>alert", "<b>gras", "<iframe"] {
        assert!(!body.contains(active), "{active} actif");
    }
    assert!(body.contains("Salam,\n&#60;script&#62;") || body.contains("Salam,\n&lt;script&gt;"), "{body}");
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8b_arabic_body_dir_auto(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, "مواقيت الصلاة", "open", None, false).await?;
    inbound(&pool, n, "السلام عليكم", false, &[], false).await?;
    inbound(&pool, n, "", false, &[], false).await?;
    let (_, body) = get(&app, &format!("/c/WS-{n}"), &cookie).await?;
    assert!(body.contains("<pre dir=\"auto\">السلام عليكم</pre>"), "{body}");
    assert!(body.contains("<bdi>مواقيت الصلاة</bdi>"));
    assert!(body.contains("pas de texte brut"), "un email en HTML seul le dit");
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8b_warnings_shown(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, "Compte", "open", None, false).await?;
    inbound(&pool, n, "un", true, &["dmarc_not_pass", "display_name_impersonation"], true).await?;
    inbound(&pool, n, "deux", false, &[], false).await?;
    let (_, body) = get(&app, &format!("/c/WS-{n}"), &cookie).await?;
    assert!(body.contains("Adresse réelle : <bdi dir=\"ltr\">intrus@example.com</bdi>"), "{body}");
    for warning in ["(DMARC)", "imite notre organisation", "dossier des indésirables"] {
        assert_eq!(body.matches(warning).count(), 1, "{warning}");
    }
    Ok(())
}

/// Audit du 7 déc. (S1) : le message rattaché sans expéditeur prouvé porte son propre avertissement, une seule fois.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t5_unverified_attach_warning_shown(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, "Horaires", "open", None, false).await?;
    inbound(&pool, n, "Premier", false, &[], false).await?;
    let (_, before) = get(&app, &format!("/c/WS-{n}"), &cookie).await?;
    assert_eq!(before.matches("est pas authentifié").count(), 0);
    sqlx::query("UPDATE email_meta SET attached_unverified = true").execute(&pool).await?;
    let (_, body) = get(&app, &format!("/c/WS-{n}"), &cookie).await?;
    assert_eq!(body.matches("est pas authentifié").count(), 1, "{body}");
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8b_unknown_number_404(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let (_, viewer) = signed_in(&pool, "v@example.org", "viewer").await?;
    let n = conversation(&pool, "Normal", "open", None, false).await?;
    let hidden = conversation(&pool, "Sensible", "open", None, true).await?;
    for (uri, cookie) in [
        (format!("/c/WS-{}", hidden + 100), &agent),
        (format!("/c/AB-{n}"), &agent),
        (format!("/c/WS-0{n}"), &agent),
        (format!("/c/WS-{hidden}"), &viewer),
    ] {
        assert_eq!(get(&app, &uri, cookie).await?.0, StatusCode::NOT_FOUND, "{uri}");
    }
    assert_eq!(get(&app, &format!("/c/WS-{n}"), &viewer).await?.0, StatusCode::OK);
    let res = app.clone().oneshot(Request::get(format!("/c/WS-{n}")).body(Body::empty())?).await?;
    assert_eq!(res.status(), StatusCode::SEE_OTHER, "sans session : connexion");
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8b_sensitive_view_audited(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (me, cookie) = signed_in(&pool, "a@example.org", "admin").await?;
    let normal = conversation(&pool, "Normal", "open", None, false).await?;
    let sensitive = conversation(&pool, "Sensible", "open", None, true).await?;
    assert_eq!(get(&app, &format!("/c/WS-{normal}"), &cookie).await?.0, StatusCode::OK);
    let count = "SELECT count(*) FROM audit.audit_log WHERE action = 'conversation.sensitive_viewed'";
    assert_eq!(sqlx::query_scalar::<_, i64>(count).fetch_one(&pool).await?, 0);
    assert_eq!(get(&app, &format!("/c/WS-{sensitive}"), &cookie).await?.0, StatusCode::OK);
    let row: (String, Option<String>, String, String) = sqlx::query_as(
        "SELECT actor_kind, actor_id::text, target, details::text FROM audit.audit_log
         WHERE action = 'conversation.sensitive_viewed'",
    )
    .fetch_one(&pool)
    .await?;
    let id: String = sqlx::query_scalar("SELECT id::text FROM conversations WHERE number = $1")
        .bind(sensitive)
        .fetch_one(&pool)
        .await?;
    assert_eq!(row, ("agent".into(), Some(me.to_string()), format!("conversation:{id}"), "{}".into()));
    Ok(())
}

/// Audit du 9 déc. 2026 (M7) : recharger une demande sensible ne gonfle pas le journal d'audit sans borne. Une lecture
/// par agent et par demande est inscrite au plus une fois par `limits::SENSITIVE_VIEW_AUDIT_WINDOW` ; un autre agent,
/// ou la même lecture après la fenêtre, est inscrit de nouveau.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8b_sensitive_view_audited_once_per_window(pool: PgPool) -> R<()> {
    let settings = Settings {
        public_origin: PublicOrigin::parse(ORIGIN)?,
        client_ip: ClientIpSource::parse("proxy", &PublicOrigin::parse(ORIGIN)?)?,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
    };
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    let app = web::router(settings, pool.clone(), clock.clone())?;
    let (_, admin) = signed_in(&pool, "a@example.org", "admin").await?;
    let (_, other) = signed_in(&pool, "b@example.org", "admin").await?;
    let sensitive = conversation(&pool, "Sensible", "open", None, true).await?;
    let uri = format!("/c/WS-{sensitive}");
    let count = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM audit.audit_log WHERE action = 'conversation.sensitive_viewed'",
        )
        .fetch_one(&pool)
        .await
    };
    for _ in 0..5 {
        assert_eq!(get(&app, &uri, &admin).await?.0, StatusCode::OK);
    }
    assert_eq!(count().await?, 1, "cinq rechargements, une ligne");
    assert_eq!(get(&app, &uri, &other).await?.0, StatusCode::OK);
    assert_eq!(count().await?, 2, "un autre agent est inscrit");
    clock.advance(limits::SENSITIVE_VIEW_AUDIT_WINDOW)?;
    assert_eq!(get(&app, &uri, &admin).await?.0, StatusCode::OK);
    assert_eq!(count().await?, 3, "après la fenêtre, de nouveau");
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8b_message_bounded(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, "Long", "open", None, false).await?;
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
         SELECT c.id, 'inbound', c.contact_id, 'message-' || lpad(g::text, 3, '0'), now() + g * interval '1 second'
         FROM conversations c, generate_series(1, 201) g WHERE c.number = $1",
    )
    .bind(n)
    .execute(&pool)
    .await?;
    let (_, body) = get(&app, &format!("/c/WS-{n}"), &cookie).await?;
    assert_eq!(body.matches("<article class=\"message ").count(), 200);
    assert!(!body.contains("message-001<") && body.contains("message-002<") && body.contains("message-201<"));
    assert!(body.contains("non affichés : 1"), "{body}");
    Ok(())
}

/// AC-RBAC-1-1, côté page : un `viewer` ne voit aucune action sur la page entière.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8_viewer_cannot_see_reply_button(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, viewer) = signed_in(&pool, "v@example.org", "viewer").await?;
    let n = conversation(&pool, "Horaires", "open", None, false).await?;
    inbound(&pool, n, "Salam", false, &[], false).await?;
    let (status, body) = get(&app, &format!("/c/WS-{n}"), &viewer).await?;
    assert_eq!(status, StatusCode::OK);
    // Toute la page est vérifiée, sans segment ignoré : aucune requête d'écriture ni lien de réponse nulle part. La zone
    // des vues porte seulement les boutons de l'aide et de la palette (qui n'agissent pas sur la conversation).
    assert!(!body.contains("hx-post") && !body.contains("/reply"), "{body}");
    for write in ["hx-put", "hx-patch", "hx-delete", "method=\"post\"", "method=\"POST\""] {
        assert!(!body.contains(write), "{write} : {body}");
    }
    assert!(!body.contains("<textarea") && !body.contains("<select"), "{body}");
    // La palette d'un `viewer` ne désigne aucune cible d'action.
    let (_, rest) = body.split_once("<dialog id=\"palette\"").ok_or("palette absente")?;
    let (palette, _) = rest.split_once("</dialog>").ok_or("fin de la palette")?;
    for target in ["#assign-me", "#triage-assignee", "#triage-priority", "#reply-body", "#status-"] {
        assert!(!palette.contains(target), "{target} : {palette}");
    }
    assert!(
        !body.contains("id=\"assign-me\"") && !body.contains("id=\"reply-body\"") && !body.contains("id=\"status-")
    );
    Ok(())
}
