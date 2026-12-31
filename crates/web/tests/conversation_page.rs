//! P1-T8b : page d'une conversation, en texte brut, sur une vraie base.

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
        allowed_links: domain::response::AllowedLinks::default(),
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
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
async fn conversation(pool: &PgPool, subject: &str, status: &str, assignee: Option<AgentId>) -> R<i64> {
    let number: i64 = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'nadia' || gen_random_uuid() || '@example.net', id FROM c)
         INSERT INTO conversations (contact_id, channel, subject, status, status_since, status_by_kind, assignee_id)
         SELECT id, 'email', $1, $2::conv_status, now(), CASE WHEN $2 IN ('resolved', 'spam') THEN 'system' END, $3::uuid
         FROM c RETURNING number",
    )
    .bind(subject)
    .bind(status)
    .bind(assignee.map(|a| a.to_string()))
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

#[tokio::test]
async fn ac_p1_t8b_body_is_text_only() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, "Horaires", "open", None).await?;
    inbound(&pool, n, "Salam,\n<script>alert(1)</script><b>gras</b><iframe src=//x>", false, &[], false).await?;
    let (status, body) = get(&app, &format!("/c/WS-{n}"), &cookie).await?;
    assert_eq!(status, StatusCode::OK);
    for active in ["<script>alert", "<b>gras", "<iframe"] {
        assert!(!body.contains(active), "{active} actif");
    }
    assert!(body.contains("Salam,<br>&#60;script&#62;") || body.contains("Salam,<br>&lt;script&gt;"), "{body}");
    Ok(())
}

/// Audit du 22 déc. 2026 (E10) : au-delà d'une page de messages, un lien mène aux plus anciens, sans en sauter ni en
/// répéter un, et un autre revient aux derniers. La vue de la liste est gardée. Un repère illisible, inconnu ou d'une
/// autre demande : 404.
#[tokio::test]
async fn ac_p1_t8b_older_messages_are_reachable() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, "Longue", "open", None).await?;
    let page = i64::from(domain::limits::CONVERSATION_PAGE_MAX_MESSAGES);
    let total = 2 * page + 5;
    // Des messages de la même microseconde, deux par deux : l'identifiant les départage.
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
         SELECT c.id, 'inbound', c.contact_id, 'mot-' || g || '.', 'epoch'::timestamptz + (g / 2) * interval '1 second'
         FROM conversations c, generate_series(1, $2) g WHERE c.number = $1",
    )
    .bind(n)
    .bind(total)
    .execute(&pool)
    .await?;
    let shown = |html: &str| {
        html.split("mot-").skip(1).filter_map(|s| s.split('.').next()?.parse::<i64>().ok()).collect::<Vec<_>>()
    };
    let older = |html: &str| {
        html.split("href=\"").filter_map(|s| s.split('"').next()).find(|u| u.contains("before=")).map(str::to_owned)
    };
    let latest = format!("/c/WS-{n}?view=mine");
    let (mut uri, mut seen, mut left) = (latest.clone(), Vec::new(), Vec::new());
    loop {
        let (status, html) = get(&app, &uri, &cookie).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(html.contains(&format!("href=\"{latest}\">Revenir aux derniers messages")), uri != latest, "{uri}");
        assert!(html.contains("id=\"reply-body\""), "on peut toujours répondre");
        let mut slice = shown(&html);
        slice.extend(std::mem::take(&mut seen));
        seen = slice;
        let Some(next) = older(&html) else { break };
        left.push(html.split("Messages plus anciens : ").nth(1).and_then(|s| s.split('<').next()).map(str::to_owned));
        assert!(next.starts_with(&format!("{latest}&before=")), "{next}");
        uri = next;
    }
    seen.sort_unstable();
    assert_eq!(seen, (1..=total).collect::<Vec<_>>());
    assert_eq!(left, [Some((page + 5).to_string()), Some("5".to_owned())]);
    let other = conversation(&pool, "Autre", "open", None).await?;
    inbound(&pool, other, "x", false, &[], false).await?;
    let mark = uri.rsplit('=').next().unwrap_or_default();
    for bad in [
        format!("/c/WS-{other}?before={mark}"),
        format!("/c/WS-{n}?before=0190a8f0-0000-7000-8000-0000000000ff"),
        format!("/c/WS-{n}?before=x"),
        format!("/c/WS-{n}?before="),
    ] {
        assert_eq!(get(&app, &bad, &cookie).await?.0, StatusCode::NOT_FOUND, "{bad}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p1_t8b_arabic_body_dir_auto() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, "مواقيت الصلاة", "open", None).await?;
    inbound(&pool, n, "السلام عليكم", false, &[], false).await?;
    inbound(&pool, n, "", false, &[], false).await?;
    let (_, body) = get(&app, &format!("/c/WS-{n}"), &cookie).await?;
    assert!(body.contains("<p dir=\"auto\">السلام عليكم</p>"), "{body}");
    assert!(body.contains("<bdi>مواقيت الصلاة</bdi>"));
    assert!(body.contains("pas de texte brut"), "un email en HTML seul le dit");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t8b_warnings_shown() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, "Compte", "open", None).await?;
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
#[tokio::test]
async fn ac_p1_t5_unverified_attach_warning_shown() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, "Horaires", "open", None).await?;
    inbound(&pool, n, "Premier", false, &[], false).await?;
    let (_, before) = get(&app, &format!("/c/WS-{n}"), &cookie).await?;
    assert_eq!(before.matches("Expéditeur non authentifié").count(), 0);
    sqlx::query("UPDATE email_meta SET attached_unverified = true").execute(&pool).await?;
    let (_, body) = get(&app, &format!("/c/WS-{n}"), &cookie).await?;
    assert_eq!(body.matches("Expéditeur non authentifié").count(), 1, "{body}");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t8b_unknown_number_404() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let (_, viewer) = signed_in(&pool, "v@example.org", "viewer").await?;
    let n = conversation(&pool, "Normal", "open", None).await?;
    for (uri, cookie) in
        [(format!("/c/WS-{}", n + 100), &agent), (format!("/c/AB-{n}"), &agent), (format!("/c/WS-0{n}"), &agent)]
    {
        assert_eq!(get(&app, &uri, cookie).await?.0, StatusCode::NOT_FOUND, "{uri}");
    }
    assert_eq!(get(&app, &format!("/c/WS-{n}"), &viewer).await?.0, StatusCode::OK);
    let res = app.clone().oneshot(Request::get(format!("/c/WS-{n}")).body(Body::empty())?).await?;
    assert_eq!(res.status(), StatusCode::SEE_OTHER, "sans session : connexion");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t8b_message_bounded() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, "Long", "open", None).await?;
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
    assert!(body.contains("Messages plus anciens : 1</a>"), "{body}");
    Ok(())
}

/// AC-RBAC-1-1, côté page : un `viewer` ne voit aucune action sur la page entière.
#[tokio::test]
async fn ac_p1_t8_viewer_cannot_see_reply_button() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, viewer) = signed_in(&pool, "v@example.org", "viewer").await?;
    let n = conversation(&pool, "Horaires", "open", None).await?;
    inbound(&pool, n, "Salam", false, &[], false).await?;
    let (status, body) = get(&app, &format!("/c/WS-{n}"), &viewer).await?;
    assert_eq!(status, StatusCode::OK);
    // Le menu du profil (langue, déconnexion : P1-T20d) concerne l'agent, pas la conversation : hors du contrôle.
    let body = match body.split_once("<details class=\"profile-menu\" data-menu>") {
        Some((before, rest)) => {
            let (menu, after) = rest.split_once("</details>").ok_or("fin du menu du profil")?;
            let posts = menu.matches("hx-post=").count();
            let allowed =
                menu.matches("hx-post=\"/preferences/language\"").count() + menu.matches("hx-post=\"/logout\"").count();
            assert_eq!((posts, allowed), (4, 4), "{menu}");
            format!("{before}{after}")
        }
        None => body,
    };
    // Seule exception : le battement de présence (P1-T11c), qui dit « consulte » et n'agit pas sur la demande ; il est
    // retiré ici à l'identique, puis le reste de la page est vérifié, sans autre segment ignoré.
    let presence = format!(
        r##"<form id="presence" hx-morph-skip hx-post="/c/WS-{n}/presence" hx-trigger="load, every 10s, presencechange" hx-target="#presence-list" hx-sync="this:replace" hx-status:4xx="swap:none" hx-status:5xx="swap:none"><input type="hidden" name="kind" value="viewing" autocomplete="off"></form>"##
    );
    assert_eq!(body.matches(&presence).count(), 1, "{body}");
    let body = body.replace(&presence, "");
    // Le reste de la page : aucune requête d'écriture ni lien de réponse nulle part. La zone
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

/// P1-T8c : la page d'une demande dit laquelle elle montre (le flux `/events` ne donne que cet identifiant), chaque
/// message porte un `id` stable pour la fusion, et une zone annonce ce qui arrive pendant la lecture.
#[tokio::test]
async fn ac_p1_t8c_open_request_names_itself_for_live_reads() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, "Écran", "open", None).await?;
    inbound(&pool, n, "Salam", false, &[], false).await?;
    let id: String =
        sqlx::query_scalar("SELECT id::text FROM conversations WHERE number = $1").bind(n).fetch_one(&pool).await?;
    let message: String = sqlx::query_scalar("SELECT id::text FROM messages").fetch_one(&pool).await?;
    let (status, body) = get(&app, &format!("/c/WS-{n}"), &cookie).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains(&format!(r#" data-conversation="{id}">"#)), "{body}");
    assert!(body.contains(&format!(r#"" id="msg-{message}">"#)), "{body}");
    assert!(body.contains(r#"<p id="live-news" class="visually-hidden" role="status" hx-morph-skip"#), "{body}");
    Ok(())
}

/// P1-T8c : la relecture de fond de la demande ouverte (`X-Waqf-Background`) ne repousse pas la fin de session ;
/// l'ouvrir soi-même, si.
#[tokio::test]
async fn ac_p1_t8c_background_request_read_does_not_keep_session_alive() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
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
    let app = web::router(settings, pool.clone(), clock.clone())?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, "Écran", "open", None).await?;
    let seen = || {
        sqlx::query_scalar::<_, i64>("SELECT (extract(epoch FROM last_seen_at) * 1000000)::bigint FROM sessions")
            .fetch_one(&pool)
    };
    let before = seen().await?;
    clock.advance(std::time::Duration::from_secs(3600))?;
    let req = Request::get(format!("/c/WS-{n}")).header(header::COOKIE, &cookie).header("X-Waqf-Background", "1");
    assert_eq!(app.clone().oneshot(req.body(Body::empty())?).await?.status(), StatusCode::OK);
    assert_eq!(seen().await?, before, "relecture de fond : pas une activité");
    let (status, _) = get(&app, &format!("/c/WS-{n}"), &cookie).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(seen().await? > before, "ouvrir la demande compte");
    Ok(())
}

/// P2-T10a : une réponse retenue par la marche parallèle le dit, sans fond rouge (ce n'est pas un échec), en français
/// et en arabe ; elle n'offre ni annulation ni renvoi.
#[tokio::test]
async fn ac_p2_t10_held_reply_says_it_was_not_sent() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, "Horaires", "open", None).await?;
    let id: String = sqlx::query_scalar(
        "INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
         SELECT id, 'public_reply', $2::uuid, 'Salam, c''est corrigé.', 'held' FROM conversations WHERE number = $1
         RETURNING id::text",
    )
    .bind(n)
    .bind(agent.to_string())
    .fetch_one(&pool)
    .await?;
    let (_, body) = get(&app, &format!("/c/WS-{n}"), &cookie).await?;
    let badge = format!("<span id=\"delivery-{id}\" class=\"badge-delivery\">");
    assert!(body.contains(&format!("{badge}retenue, non envoyée (marche parallèle)</span>")), "{body}");
    assert!(!body.contains(&format!("cancel-{id}")), "pas d'annulation");
    assert!(!body.contains(&format!("resend-status-{id}")), "pas de renvoi");
    let (_, body) = get(&app, &format!("/c/WS-{n}"), &format!("{cookie}; __Host-waqf-lang=ar")).await?;
    assert!(body.contains("<html lang=\"ar\" dir=\"rtl\">"), "page en arabe");
    assert!(body.contains(&format!("{badge}محتجزة، لم تُرسل (تشغيل موازٍ)</span>")), "{body}");
    Ok(())
}

/// Rattache la demande `number` à une boîte dans le mode `mode`.
async fn in_mailbox(pool: &PgPool, number: i64, mode: &str) -> R<()> {
    sqlx::query(
        "WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, send_mode)
                    VALUES ('support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support', $2)
                    RETURNING id)
         UPDATE conversations SET mailbox_id = (SELECT id FROM b) WHERE number = $1",
    )
    .bind(number)
    .bind(mode)
    .execute(pool)
    .await?;
    Ok(())
}

/// P2-T10a : boîte en marche parallèle, l'agent est prévenu avant d'écrire, près du bouton d'envoi, et le message
/// qui suit l'envoi le redit ; en français et en arabe. Boîte ordinaire : rien de tel.
#[tokio::test]
async fn ac_p2_t10_agent_warned_before_writing_in_a_parallel_mailbox() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, "Horaires", "open", None).await?;
    in_mailbox(&pool, n, "parallel").await?;
    let (_, body) = get(&app, &format!("/c/WS-{n}"), &cookie).await?;
    assert!(body.contains("<small class=\"reply-parallel\">Marche parallèle : rien ne partira.</small>"), "{body}");
    assert!(body.contains("data-saved=\"Réponse enregistrée. Marche parallèle : elle ne partira pas.\""), "{body}");
    let (_, body) = get(&app, &format!("/c/WS-{n}"), &format!("{cookie}; __Host-waqf-lang=ar")).await?;
    assert!(body.contains("<small class=\"reply-parallel\">تشغيل موازٍ: لن يُرسل شيء.</small>"), "{body}");
    sqlx::query("UPDATE mailboxes SET send_mode = 'live'").execute(&pool).await?;
    let (_, body) = get(&app, &format!("/c/WS-{n}"), &cookie).await?;
    assert!(!body.contains("reply-parallel"), "{body}");
    assert!(body.contains("data-saved=\"Réponse mise en file d&#39;envoi.\""), "{body}");
    Ok(())
}

/// P2-T10a : boîte en marche parallèle, un résultat d'envoi inconnu n'offre pas de renvoi (il serait refusé) ; boîte
/// ordinaire, si.
#[tokio::test]
async fn ac_p2_t10_resend_button_hidden_in_a_parallel_mailbox() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, "Horaires", "open", None).await?;
    in_mailbox(&pool, n, "parallel").await?;
    let id: String = sqlx::query_scalar(
        "WITH m AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
                    SELECT id, 'public_reply', $2::uuid, 'Salam', 'failed' FROM conversations WHERE number = $1
                    RETURNING id)
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, send_error, dead_at)
         SELECT 'send_email', 'send_email:' || id, '{}', id, 'unknown_result', now() FROM m RETURNING message_id::text",
    )
    .bind(n)
    .bind(agent.to_string())
    .fetch_one(&pool)
    .await?;
    let (_, body) = get(&app, &format!("/c/WS-{n}"), &cookie).await?;
    assert!(!body.contains(&format!("resend-status-{id}")), "pas de renvoi en marche parallèle");
    sqlx::query("UPDATE mailboxes SET send_mode = 'live'").execute(&pool).await?;
    let (_, body) = get(&app, &format!("/c/WS-{n}"), &cookie).await?;
    assert!(body.contains(&format!("resend-status-{id}")), "renvoi offert en envoi normal");
    Ok(())
}

/// Audit du 22 déc. 2026 (E3) : la page dit au temps réel l'adresse exacte de la file qu'elle montre (vue par défaut
/// « Toutes ouvertes », filtre illisible abandonné) ; `/inbox` seule a une autre vue par défaut et refuse ce filtre.
#[tokio::test]
async fn ac_p1_t8c_page_names_the_list_it_shows() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, "Écran", "open", None).await?;
    for (asked, list) in [
        ("", "/inbox?view=open"),
        ("?view=mine&priority=high", "/inbox?view=mine&#38;priority=high"),
        ("?view=pending&priority=nimporte", "/inbox?view=pending"),
    ] {
        let (_, page) = get(&app, &format!("/c/WS-{n}{asked}"), &cookie).await?;
        assert!(page.contains(&format!(r#"id="volet" data-list="{list}""#)), "{asked} : {page}");
        let (status, _) = get(&app, &list.replace("&#38;", "&"), &cookie).await?;
        assert_eq!(status, StatusCode::OK, "la file se relit à cette adresse");
    }
    Ok(())
}

/// Le produit choisi dans le formulaire se lit dans les détails, dans la langue de l'agent, même retiré du catalogue ; un code
/// inconnu se lit tel quel, sans signe qui retourne le texte. Sans produit, aucune ligne vide. Qui trie les demandes le lit
/// dans le champ qui permet de le retirer (P2-T29b).
#[tokio::test]
async fn ac_p3_t3_agent_reads_the_product() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    sqlx::raw_sql(
        "INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position, retired)
         VALUES ('product', 'tv', 'Télé <b>', 'تلفاز', 'TV set', 1, true), ('theme', 'son', 'Thème', 'x', 'Theme', 1, false)",
    )
    .execute(&pool)
    .await?;
    let number = conversation(&pool, "Écran", "open", None).await?;
    inbound(&pool, number, "Bonjour", false, &[], false).await?;
    let page = format!("/c/WS-{number}");
    for (role, email) in [("agent", "a@example.org"), ("viewer", "v@example.org")] {
        let (_, cookie) = signed_in(&pool, email, role).await?;
        for (code, lang, shown) in [
            (None, "fr", None),
            (Some("tv"), "fr", Some(("Produit", "Télé &#60;b&#62;"))),
            (Some("tv"), "ar", Some(("المنتج", "تلفاز"))),
            (Some("tv"), "en", Some(("Product", "TV set"))),
            (Some("son"), "fr", Some(("Produit", "son"))),
            (Some("\u{202e}x"), "fr", Some(("Produit", "x"))),
        ] {
            sqlx::query("UPDATE conversations SET product = $1").bind(code).execute(&pool).await?;
            let (status, html) = get(&app, &page, &format!("{cookie}; __Host-waqf-lang={lang}")).await?;
            assert_eq!(status, StatusCode::OK);
            match shown {
                Some((label, name)) if role == "viewer" => {
                    let line = format!("<dt>{label}</dt>\n<dd><bdi>{name}</bdi></dd>");
                    assert!(html.contains(&line), "{code:?} {lang} : {html}");
                }
                Some((label, name)) => {
                    assert!(html.contains(&format!("<label for=\"triage-product\">{label}</label>")), "{html}");
                    let kept = format!("<option value=\"\" disabled selected>{name}</option>");
                    assert!(html.contains(&kept), "{code:?} {lang} : {html}");
                }
                None => assert!(!html.contains("<dt>Produit</dt>") && !html.contains("triage-product")),
            }
        }
    }
    Ok(())
}

/// F-BOT-4 : l'agent et l'observateur lisent le chemin suivi dans le bot, « déclaré par le visiteur », dans leur langue si la
/// version la sert ; rien si la demande n'en vient pas ou si la version a été caviardée.
#[tokio::test]
async fn ac_p5_t4_agent_reads_the_bot_journey() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    testkit::bot::raw_running(&pool).await?;
    sqlx::raw_sql(
        r#"INSERT INTO agents (id, email, display_name, role)
             VALUES ('0190a8f0-0000-7000-8000-00000000000a', 'kb@example.org', 'A', 'agent');
           INSERT INTO bot_versions (number, origin, languages, texts, content_digest, record_digest, author_id, created_at)
             VALUES (2, 'publish', '{fr}', '{"format":2,"flows":[{"id":1,"name":"Direct","kind":"default","blocks":[{"id":1,"type":"start","next":2},{"id":2,"type":"team"}]}],"responses":[]}',
                     sha256('direct'), sha256('deux'), '0190a8f0-0000-7000-8000-00000000000a', to_timestamp(0)),
                    (3, 'publish', '{en,fr}', '{"format":2,"flows":[{"id":1,"name":"Langues","kind":"default","blocks":[{"id":1,"type":"start","next":2},{"id":2,"type":"buttons","text":{"en":"What?","fr":"Quoi ?"},"buttons":[{"label":{"en":"Account","fr":"Compte"},"next":3},{"label":{"en":"Other","fr":"Autre"},"next":3}]},{"id":3,"type":"team"}]}],"responses":[]}',
                     sha256('langues'), sha256('trois'), '0190a8f0-0000-7000-8000-00000000000a', to_timestamp(0))"#,
    )
    .execute(&pool)
    .await?;
    let number = conversation(&pool, "Écran", "open", None).await?;
    inbound(&pool, number, "Bonjour", false, &[], false).await?;
    let page = format!("/c/WS-{number}");
    let title = "<strong>Parcours du bot</strong> déclaré par le visiteur</p>";
    for (role, email) in [("agent", "a@example.org"), ("viewer", "v@example.org")] {
        let (_, cookie) = signed_in(&pool, email, role).await?;
        for (from, path, steps) in [
            (None, vec![], None),
            (
                Some("1.3.0.d"),
                vec!["0", "d"],
                Some("<bdi lang=\"fr\">Mon &#60;compte&#62;</bdi> / <bdi lang=\"fr\">Je ne sais pas</bdi>"),
            ),
            (Some("1.4.0.b"), vec!["1"], Some("<bdi lang=\"fr\">Autre</bdi>")),
            // P1-T22w : le même bloc d'arrivée, par un autre chemin.
            (
                Some("1.4.0.b"),
                vec!["0", "1"],
                Some("<bdi lang=\"fr\">Mon &#60;compte&#62;</bdi> / <bdi lang=\"fr\">Fermer</bdi>"),
            ),
            (Some("1.2.0.w"), vec!["w"], Some("<bdi lang=\"fr\">Écrire à l’équipe</bdi>")),
            (Some("1.9.0.w"), vec!["w"], None),
            // Version 2 : le parcours mène droit à l'équipe.
            (Some("1.2.0.b"), vec![], Some("<bdi lang=\"fr\">Début du parcours</bdi>")),
            // Version 3 : deux langues servies, celle de l'agent se lit.
            (Some("1.3.0.b"), vec!["0"], Some("<bdi lang=\"fr\">Compte</bdi>")),
        ] {
            came_by(&pool, from, &path).await?;
            let (status, html) = get(&app, &page, &cookie).await?;
            assert_eq!(status, StatusCode::OK);
            match steps {
                Some(steps) => {
                    assert!(
                        html.contains(&format!("{title}\n<p class=\"trajet-choix\">{steps}</p>")),
                        "{role} {from:?} {path:?} : {html}"
                    );
                    // P5-T5d : qui suit le bot (D8) signale le dernier bloc que le visiteur a lu, dans sa version ;
                    // le bloc Équipe ne dit rien.
                    let (block, version) = match (from, path.len()) {
                        (Some("1.2.0.b"), _) => {
                            assert!(!html.contains("/bot/report"), "{role} : rien lu avant le formulaire");
                            continue;
                        }
                        (Some("1.3.0.b"), _) => (2, 3),
                        (_, 2) => (3, 1),
                        _ => (2, 1),
                    };
                    let link = format!(r#"href="/bot/report?block={block}&#38;version={version}""#);
                    assert_eq!(html.contains(&link), role == "agent", "{role} {from:?} : {html}");
                }
                None => assert!(!html.contains(title) && !html.contains("/bot/report"), "{role} {from:?}"),
            }
        }
    }
    Ok(())
}

/// P1-T22w : chemin inconnu (demande d'avant, ou suite que la version n'explique pas) : l'écran le dit et n'en devine aucun. Il
/// garde ce qui est certain : le geste qui a mené au formulaire et l'écran où il a été fait.
#[tokio::test]
async fn ac_p1_t22_unknown_bot_path_is_said_never_guessed() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    testkit::bot::raw_running(&pool).await?;
    let number = conversation(&pool, "Écran", "open", None).await?;
    inbound(&pool, number, "Bonjour", false, &[], false).await?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    for (from, path, end, block) in [
        ("1.4.0.b", vec![], None, None),
        ("1.4.0.b", vec!["7"], None, None),
        ("1.4.0.b", vec!["<b>"], None, None),
        ("1.3.0.d", vec![], Some("Je ne sais pas"), Some(3)),
        ("1.3.0.w", vec!["w"], Some("Écrire à l’équipe"), Some(3)),
    ] {
        came_by(&pool, Some(from), &path).await?;
        for (lang, said) in
            [("fr", "Chemin suivi non connu."), ("en", "Path followed unknown."), ("ar", "المسار المتّبع غير معروف.")]
        {
            let cookie = format!("{cookie}; __Host-waqf-lang={lang}");
            let (status, html) = get(&app, &format!("/c/WS-{number}"), &cookie).await?;
            assert_eq!(status, StatusCode::OK);
            assert!(html.contains(&format!("<p>{said}</p>")), "{lang} {from} {path:?} : {html}");
            for guessed in [">Autre</bdi>", "compte&#62;", "Début du parcours"] {
                assert!(!html.contains(guessed), "{lang} {from} {path:?} : {guessed}");
            }
            assert_eq!(html.contains("class=\"trajet-choix\""), end.is_some(), "{lang} {from}");
            if let Some(end) = end.filter(|_| lang == "fr") {
                assert!(
                    html.contains(&format!("<p class=\"trajet-choix\"><bdi lang=\"fr\">{end}</bdi></p>")),
                    "{html}"
                );
            }
            let link = block.map(|block| format!(r#"href="/bot/report?block={block}&#38;version=1""#));
            assert_eq!(html.contains("/bot/report"), link.is_some(), "{lang} {from}");
            assert!(link.is_none_or(|link| html.contains(&link)), "{lang} {from} : {html}");
        }
    }
    Ok(())
}

/// Toute demande est venue du bot par `from`, avec ces sorties prises ; `None` : sans lui.
async fn came_by(pool: &PgPool, from: Option<&str>, path: &[&str]) -> R<()> {
    sqlx::query(
        "UPDATE conversations SET bot_version = CASE WHEN $1 = '1.2.0.b' THEN 2 WHEN $1 = '1.3.0.b' THEN 3 WHEN $1::text IS NOT NULL THEN 1 END,
                                  bot_from = $1, bot_path = $2",
    )
    .bind(from)
    .bind(path)
    .execute(pool)
    .await?;
    Ok(())
}

/// AC-INBOX-18 : le trajet, du bot à l'équipe, est daté et au-dessus des messages ; une étape absente n'est pas montrée, et une
/// demande arrivée sans le bot n'a pas de trajet (la date est celle de son premier message).
#[tokio::test]
async fn ac_p1_t22_journey_from_bot_to_team() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    testkit::bot::raw_running(&pool).await?;
    let number = conversation(&pool, "Écran", "open", None).await?;
    inbound(&pool, number, "Bonjour", false, &[], false).await?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let read = async |lang: &str| {
        let (status, html) =
            get(&app, &format!("/c/WS-{number}"), &format!("{cookie}; __Host-waqf-lang={lang}")).await?;
        assert_eq!(status, StatusCode::OK);
        Ok::<_, Box<dyn std::error::Error>>(html)
    };
    for channel in ["email", "widget"] {
        sqlx::query("UPDATE conversations SET channel = $1::conv_channel").bind(channel).execute(&pool).await?;
        assert!(!read("fr").await?.contains("class=\"trajet\""), "{channel} sans bot");
    }
    sqlx::query(
        "UPDATE conversations SET bot_version = 1, bot_from = '1.4.0.b', created_at = '2026-11-03 20:54:10+00'",
    )
    .execute(&pool)
    .await?;
    for (lang, title, bot, team) in [
        ("fr", "Trajet de la demande", "Parcours du bot", "Reçue par l&#39;équipe"),
        ("ar", "مسار الطلب", "مسار الروبوت", "وصل إلى الفريق"),
        ("en", "Path of the request", "Bot journey", "Received by the team"),
    ] {
        let html = read(lang).await?;
        let (_, rest) = html.split_once("<section class=\"trajet\"").ok_or("trajet absent")?;
        let (shown, after) = rest.split_once("</section>").ok_or("trajet ouvert")?;
        assert!(after.contains("<article"), "au-dessus des messages");
        assert!(shown.contains(title), "{lang} : {shown}");
        let (first, second) = shown.split_once("</li>").ok_or("deux étapes")?;
        assert!(first.contains(bot) && !first.contains("<time"), "{lang} : {first}");
        assert!(second.contains(&format!("<strong>{team}</strong>")), "{lang} : {second}");
        assert!(
            second.contains(r#"<time dir="ltr" data-local datetime="2026-11-03T20:54Z">2026-11-03 20:54 UTC</time>"#),
            "{second}"
        );
        assert_eq!(shown.matches("<li").count(), 2);
    }
    // Des messages plus anciens cachés : le trajet reste avant leur lien, dans l'ordre du temps.
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
         SELECT id, 'inbound', contact_id, 'encore' FROM conversations, generate_series(1, $1)",
    )
    .bind(i32::from(domain::limits::CONVERSATION_PAGE_MAX_MESSAGES))
    .execute(&pool)
    .await?;
    let html = read("fr").await?;
    let (_, after) = html.split_once("<section class=\"trajet\"").ok_or("trajet absent")?;
    assert!(after.contains("&#38;before=") || after.contains("&before="), "lien vers les plus anciens sous le trajet");
    Ok(())
}

/// AC-BOT-20 : l'agent lit les réponses au bot en tête de la demande, déclarées par le visiteur, comme du texte.
#[tokio::test]
async fn ac_p5_t15_agent_reads_the_answers() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    testkit::bot::raw_asking(&pool).await?;
    let number = conversation(&pool, "Écran", "open", None).await?;
    inbound(&pool, number, "Bonjour", false, &[], false).await?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let page = format!("/c/WS-{number}");
    let read = async || {
        let (status, html) = get(&app, &page, &cookie).await?;
        assert_eq!(status, StatusCode::OK);
        let shown = html.split_once("<section class=\"trajet\"").and_then(|(_, rest)| rest.split_once("</section>"));
        Ok::<_, Box<dyn std::error::Error>>(shown.map(|(shown, after)| (shown.to_owned(), after.contains("<article"))))
    };
    sqlx::query("UPDATE conversations SET channel = 'widget'").execute(&pool).await?;
    assert_eq!(read().await?, None);
    let write = |version: Option<i64>| {
        sqlx::query(
            "INSERT INTO bot_answers (conversation_id, rank, version, question, verified, value)
             SELECT id, a.rank, $1, a.rank + 1, $1 IS NOT NULL, a.value
             FROM conversations, unnest(ARRAY['<b>Amina</b>', E'2026-12-01\\n\\u202Efin']) WITH ORDINALITY AS a (value, rank)",
        )
        .bind(version)
    };
    write(Some(1)).execute(&pool).await?;
    let (shown, before_messages) = read().await?.ok_or("réponses absentes")?;
    assert!(before_messages);
    assert!(shown.contains("<strong>Parcours du bot</strong> déclaré par le visiteur</p>"), "{shown}");
    assert!(!shown.contains("trajet-choix"), "aucun chemin connu : {shown}");
    let first =
        "<dt><bdi lang=\"fr\">Votre &#60;prénom&#62; ?</bdi></dt><dd><bdi>&#60;b&#62;Amina&#60;/b&#62;</bdi></dd>";
    assert!(shown.contains(first), "{shown}");
    assert!(
        shown
            .contains("Depuis quel jour, &#60;b&#62;Amina&#60;/b&#62; ?</bdi></dt><dd><bdi>2026-12-01\nfin</bdi></dd>")
    );
    for absent in ["Non vérifiées", "pas pu être lue", "Question effacée"] {
        assert!(!shown.contains(absent), "{absent}");
    }
    sqlx::query("DELETE FROM bot_answers").execute(&pool).await?;
    write(None).execute(&pool).await?;
    sqlx::query("UPDATE conversations SET bot_answers_lost = true").execute(&pool).await?;
    let (shown, _) = read().await?.ok_or("réponses absentes")?;
    for told in [
        "Non vérifiées",
        "<dt>Question effacée ou inconnue</dt>",
        "&#60;b&#62;Amina",
        "Une réponse n&#39;a pas pu être lue.",
    ] {
        assert!(shown.contains(told), "{told} : {shown}");
    }
    sqlx::query("DELETE FROM bot_answers").execute(&pool).await?;
    let (shown, _) = read().await?.ok_or("mention absente")?;
    assert!(shown.contains("pas pu être lue") && !shown.contains("<dl>"), "{shown}");
    Ok(())
}

/// P1-T22q : une demande du formulaire n'a ni objet ni nom. Le fil dit quand même qui écrit, d'où, et « Sans objet » ; un
/// nom fait de blancs ne vaut pas mieux qu'aucun.
#[tokio::test]
async fn ac_p1_t22_request_without_subject_or_name_is_readable() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let number = conversation(&pool, " ", "open", None).await?;
    sqlx::raw_sql(
        "UPDATE contacts SET display_name = NULL;
         UPDATE contact_emails SET email = 'karim@example.net';
         INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
         SELECT id, 'inbound', contact_id, 'Du site' FROM conversations;
         INSERT INTO conversations (contact_id, channel, subject, status, status_since)
         SELECT contact_id, 'widget', '', 'open', now() FROM conversations",
    )
    .execute(&pool)
    .await?;
    let page = format!("/c/WS-{number}");
    let (_, html) = get(&app, &page, &cookie).await?;
    let thread = html.split("<article").nth(1).ok_or("message")?;
    for shown in [
        r#"<span class="avatar" aria-hidden="true">K</span>"#,
        "<bdi>karim@example.net</bdi> <time",
        r#"<span class="message-channel" title="site web">"#,
    ] {
        assert!(thread.contains(shown), "{shown} : {thread}");
    }
    assert!(html.contains("<h1><bdi>Sans objet</bdi></h1>"), "{html}");
    let list = html.rsplit(r#"<ul class="recent">"#).next().ok_or("demandes récentes")?;
    assert!(list.contains("<bdi>Sans objet</bdi></a>"), "{list}");
    assert!(!html.contains("<bdi></bdi>"), "{html}");
    let (_, history) = get(&app, &format!("{page}/history"), &cookie).await?;
    assert_eq!(history.matches("<bdi>Sans objet</bdi>").count(), 2, "{history}");
    let arabic = format!("{cookie}; __Host-waqf-lang=ar");
    assert!(get(&app, &page, &arabic).await?.1.contains("<h1><bdi>بدون موضوع</bdi></h1>"));
    // Un email sans nom : son adresse, même si la fiche en a une autre.
    inbound(&pool, number, "Par email", false, &[], false).await?;
    sqlx::query("UPDATE contacts SET display_name = ' '").execute(&pool).await?;
    let (_, html) = get(&app, &page, &cookie).await?;
    assert!(html.contains("<bdi>intrus@example.com</bdi> <time"), "{html}");
    assert!(html.contains(r#"<span class="message-channel" title="email">"#), "{html}");
    Ok(())
}

/// P1-T22q : dans la liste et la recherche aussi, une personne sans nom porte son adresse, même si les emails en reviennent ;
/// une fiche effacée se lit « Sans nom », jamais un lien vide. L'objet absent se dit partout.
#[tokio::test]
async fn ac_p1_t22_nobody_is_blank_in_the_lists() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let number = conversation(&pool, "", "open", None).await?;
    let page = format!("/c/WS-{number}");
    inbound(&pool, number, "Bonjour", false, &[], false).await?;
    sqlx::raw_sql(
        "UPDATE contacts SET display_name = NULL;
         UPDATE contact_emails SET email = 'karim@example.net', status = 'bouncing', bounced_at = now();
         UPDATE email_meta SET from_address = ''",
    )
    .execute(&pool)
    .await?;
    let views = ["/inbox?view=unassigned".to_owned(), format!("/search?q=WS-{number}"), page.clone()];
    for uri in &views {
        let (_, html) = get(&app, uri, &cookie).await?;
        assert!(html.contains("karim@example.net</bdi>"), "{uri} : {html}");
        assert!(html.contains("Sans objet</bdi>") && !html.contains("<bdi></bdi>"), "{uri} : {html}");
    }
    assert!(get(&app, &page, &cookie).await?.1.contains("<bdi>karim@example.net</bdi> <time"));
    // Une autre adresse saine passe devant.
    sqlx::query(
        "INSERT INTO contact_emails (email, contact_id) SELECT 'saine@example.net', contact_id FROM contact_emails",
    )
    .execute(&pool)
    .await?;
    for uri in views.iter().take(2) {
        let (_, html) = get(&app, uri, &cookie).await?;
        assert!(html.contains("saine@example.net</bdi>") && !html.contains("karim@"), "{uri} : {html}");
    }
    sqlx::query("DELETE FROM contact_emails").execute(&pool).await?;
    for uri in &views {
        let (_, html) = get(&app, uri, &cookie).await?;
        assert!(html.contains("Sans nom</bdi>") && !html.contains("<bdi></bdi>"), "{uri} : {html}");
    }
    let (_, html) = get(&app, &page, &cookie).await?;
    assert!(html.contains(r#"<span class="avatar" aria-hidden="true">?</span>"#), "{html}");
    Ok(())
}
