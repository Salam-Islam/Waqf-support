//! P1-T9a2 : formulaire de réponse publique sur la page d'une conversation. Données inventées, domaines example.*.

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
async fn conversation(pool: &PgPool, sensitive: bool) -> R<i64> {
    Ok(sqlx::query_scalar(
        "WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
                    VALUES ('support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support')
                    ON CONFLICT (address) DO UPDATE SET address = EXCLUDED.address RETURNING id),
              c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'nadia@example.net', id FROM c)
         INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since, sensitive)
         SELECT c.id, b.id, 'email', 'Écran', 'open', now(), $1 FROM c, b RETURNING number",
    )
    .bind(sensitive)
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
async fn post(app: &Router, n: i64, who: &Agent, form: String, csrf: bool) -> R<(StatusCode, Option<String>, String)> {
    let mut req = Request::post(format!("/c/WS-{n}/reply"))
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8");
    if csrf {
        req = req.header("HX-CSRF", &who.token);
    }
    let res = app.clone().oneshot(req.body(Body::from(form))?).await?;
    let status = res.status();
    let redirect = res.headers().get("hx-redirect").and_then(|v| v.to_str().ok()).map(str::to_owned);
    Ok((status, redirect, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

fn form(version: &str, body: &str) -> String {
    let body: String = url::form_urlencoded::byte_serialize(body.as_bytes()).collect();
    format!("version={version}&body={body}")
}

async fn queued(pool: &PgPool) -> R<(i64, i64)> {
    Ok(sqlx::query_as(
        "SELECT (SELECT count(*) FROM messages WHERE kind = 'public_reply' AND delivery = 'queued'),
                (SELECT count(*) FROM outbox WHERE kind = 'send_email')",
    )
    .fetch_one(pool)
    .await?)
}

/// AC-RBAC-1 : un `viewer` ne voit pas le formulaire et reçoit 403 ; sans jeton CSRF, 403 ; un agent met sa
/// réponse en file, puis la page la montre « en file d'envoi ».
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t9a_viewer_reply_forbidden(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, false).await?;
    let (status, html) = get(&app, &format!("/c/WS-{n}"), &viewer).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(!html.contains("hx-post=\"/c/") && !html.contains("<textarea"), "{html}");
    let version = form_version(&app, n, &agent).await?;
    assert_eq!(post(&app, n, &viewer, form(&version, "Salam"), true).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(post(&app, n, &agent, form(&version, "Salam"), false).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(queued(&pool).await?, (0, 0));
    let (status, redirect, _) =
        post(&app, n, &agent, form(&version, "Wa alaykum salam,\r\nC'est corrigé."), true).await?;
    assert_eq!((status, redirect), (StatusCode::OK, Some(format!("/c/WS-{n}"))));
    assert_eq!(queued(&pool).await?, (1, 1));
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert!(html.contains("<pre dir=\"auto\">Wa alaykum salam,\nC&#39;est corrigé.</pre>"), "{html}");
    assert!(html.contains("<strong>en file d&#39;envoi</strong>"), "{html}");
    assert_eq!(post(&app, 999_999, &agent, form(&version, "x"), true).await?.0, StatusCode::NOT_FOUND);
    Ok(())
}

/// La version du formulaire est périmée (quelqu'un a agi entre-temps) ou la conversation est fermée : 409, rien
/// d'écrit, et seul le message d'état est renvoyé (la zone de texte, et donc le brouillon, n'est pas remplacée).
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t9a_reply_form_conflict_keeps_draft(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, false).await?;
    let version = form_version(&app, n, &agent).await?;
    sqlx::query("UPDATE conversations SET version = version + 1 WHERE number = $1").bind(n).execute(&pool).await?;
    let (status, redirect, body) = post(&app, n, &agent, form(&version, "Brouillon"), true).await?;
    assert_eq!((status, redirect), (StatusCode::CONFLICT, None));
    assert_eq!(
        body,
        "La conversation a changé depuis l'ouverture de la page. Copiez votre réponse, puis rechargez la page."
    );
    sqlx::query("UPDATE conversations SET status = 'closed' WHERE number = $1").bind(n).execute(&pool).await?;
    let version = form_version(&app, n, &agent).await?;
    let (status, _, body) = post(&app, n, &agent, form(&version, "Brouillon"), true).await?;
    assert_eq!((status, body.contains("fermée")), (StatusCode::CONFLICT, true), "{body}");
    assert_eq!(queued(&pool).await?, (0, 0));
    Ok(())
}

/// Ajout 5 de l'architecte : 20 000 caractères de 4 octets, tous encodés en `%XX`, passent ; un caractère de plus
/// est refusé (422) ; un corps au-delà de `REPLY_FORM_MAX_BYTES` est coupé par axum (413) sans être lu.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t9a_reply_form_size_bounded(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, false).await?;
    let version = form_version(&app, n, &agent).await?;
    let longest = form(&version, &"𝕏".repeat(limits::REPLY_MAX_CHARS));
    assert!(longest.len() <= limits::REPLY_FORM_MAX_BYTES);
    let too_long = form(&version, &"a".repeat(limits::REPLY_MAX_CHARS + 1));
    let (status, _, body) = post(&app, n, &agent, too_long, true).await?;
    assert_eq!((status, body.as_str()), (StatusCode::UNPROCESSABLE_ENTITY, "La réponse dépasse 20 000 caractères."));
    let oversized = format!("version={version}&body={}", "a".repeat(limits::REPLY_FORM_MAX_BYTES));
    assert_eq!(post(&app, n, &agent, oversized, true).await?.0, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(queued(&pool).await?, (0, 0));
    assert_eq!(post(&app, n, &agent, longest, true).await?.0, StatusCode::OK);
    assert_eq!(queued(&pool).await?, (1, 1));
    Ok(())
}

/// Ajout 3 : texte brut seulement. Les contrôles bidirectionnels sont retirés avant stockage, le HTML saisi est
/// affiché échappé ; un formulaire mal formé (champ en double, en trop, version signée, réponse vide) est refusé.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t9a_reply_body_escaped(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, false).await?;
    let version = form_version(&app, n, &agent).await?;
    let malformed = [
        format!("{}&body=b", form(&version, "a")),
        format!("{}&x=1", form(&version, "a")),
        form(&format!("+{version}"), "a"),
        "body=a".to_owned(),
    ];
    for bad in malformed {
        assert_eq!(post(&app, n, &agent, bad.clone(), true).await?.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (status, _, body) = post(&app, n, &agent, form(&version, " \u{202E}\n"), true).await?;
    assert_eq!((status, body.as_str()), (StatusCode::UNPROCESSABLE_ENTITY, "La réponse est vide."));
    let typed = "<script>alert(1)</script>\u{202E}<b>gras</b>";
    assert_eq!(post(&app, n, &agent, form(&version, typed), true).await?.0, StatusCode::OK);
    let stored: String =
        sqlx::query_scalar("SELECT body_text FROM messages WHERE kind = 'public_reply'").fetch_one(&pool).await?;
    assert_eq!(stored, "<script>alert(1)</script><b>gras</b>");
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert!(html.contains("&#60;script&#62;alert(1)&#60;/script&#62;&#60;b&#62;gras&#60;/b&#62;"), "{html}");
    assert!(!html.contains("<script>alert") && !html.contains("<b>gras"));
    Ok(())
}

/// L'agent voit à qui sa réponse ira, avant de l'envoyer. Tant que l'adresse n'est pas vérifiée (rien ne la marque
/// encore vérifiée), un avertissement s'affiche dans le formulaire ; une adresse vérifiée n'en a pas.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t9a_reply_form_shows_recipient_and_warns(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, false).await?;
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    let form_html = html.split("<form").nth(1).ok_or("pas de formulaire")?;
    assert!(form_html.contains("<bdi>nadia@example.net</bdi>"), "{form_html}");
    assert!(form_html.contains(r#"<p role="note">"#) && form_html.contains("pas vérifiée"), "{form_html}");
    sqlx::query("UPDATE contact_emails SET status = 'verified'").execute(&pool).await?;
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    let form_html = html.split("<form").nth(1).ok_or("pas de formulaire")?;
    assert!(form_html.contains("<bdi>nadia@example.net</bdi>") && !form_html.contains("pas vérifiée"), "{form_html}");
    Ok(())
}

/// La page dit où en est chaque réponse : en file, envoyée, ou échec (l'agent doit pouvoir le voir).
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t9b_page_shows_delivery_state(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, false).await?;
    let version = form_version(&app, n, &agent).await?;
    assert_eq!(post(&app, n, &agent, form(&version, "Salam"), true).await?.0, StatusCode::OK);
    for (delivery, shown) in
        [("queued", "en file d&#39;envoi"), ("sent", "envoyée"), ("failed", "échec de l&#39;envoi")]
    {
        sqlx::query("UPDATE messages SET delivery = $1::message_delivery WHERE kind = 'public_reply'")
            .bind(delivery)
            .execute(&pool)
            .await?;
        let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
        assert!(html.contains(&format!("<strong>{shown}</strong>")), "{delivery} : {html}");
    }
    Ok(())
}
