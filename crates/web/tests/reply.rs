//! P1-T9a2 : formulaire de réponse publique sur la page d'une conversation. Données inventées, domaines example.*.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::presence::PresenceKind;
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
    app_with(pool, domain::reply::CancelWindow::default())
}

fn app_with(pool: &PgPool, reply_cancel: domain::reply::CancelWindow) -> R<Router> {
    let settings = Settings {
        public_origin: PublicOrigin::parse(ORIGIN)?,
        client_ip: ClientIpSource::parse("proxy", &PublicOrigin::parse(ORIGIN)?)?,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: domain::response::AllowedLinks::default(),
        reply_cancel,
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
async fn conversation(pool: &PgPool) -> R<i64> {
    Ok(sqlx::query_scalar(
        "WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
                    VALUES ('support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support')
                    ON CONFLICT (address) DO UPDATE SET address = EXCLUDED.address RETURNING id),
              c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'nadia@example.net', id FROM c)
         INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
         SELECT c.id, b.id, 'email', 'Écran', 'open', now() FROM c, b RETURNING number",
    )
    .fetch_one(pool)
    .await?)
}

async fn get(app: &Router, uri: &str, who: &Agent) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(Request::get(uri).header(header::COOKIE, &who.cookies).body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Page relue après un geste accepté : depuis P1-T20, la réponse, l'annulation et le renvoi relisent la même page sans
/// la recharger (`HX-Location` fusionné dans `#main`) ; renvoie son adresse. Un `HX-Redirect` n'est jamais lu ici.
fn next_page(headers: &axum::http::HeaderMap) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(headers.get("hx-location")?.as_bytes()).ok()?;
    value.get("path")?.as_str().map(str::to_owned)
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
    let redirect = next_page(res.headers());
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
#[tokio::test]
async fn ac_p1_t9a_viewer_reply_forbidden() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let (status, html) = get(&app, &format!("/c/WS-{n}"), &viewer).await?;
    assert_eq!(status, StatusCode::OK);
    // Seule requête de la page : le battement de présence (P1-T11c), qui dit « consulte ».
    assert_eq!(html.matches("hx-post=\"/c/").count(), 1, "{html}");
    assert!(html.contains(&format!("hx-post=\"/c/WS-{n}/presence\"")) && !html.contains("<textarea"), "{html}");
    let version = form_version(&app, n, &agent).await?;
    assert_eq!(post(&app, n, &viewer, form(&version, "Salam"), true).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(post(&app, n, &agent, form(&version, "Salam"), false).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(queued(&pool).await?, (0, 0));
    let (status, redirect, _) =
        post(&app, n, &agent, form(&version, "Wa alaykum salam,\r\nC'est corrigé."), true).await?;
    assert_eq!((status, redirect), (StatusCode::OK, Some(format!("/c/WS-{n}"))));
    assert_eq!(queued(&pool).await?, (1, 1));
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert!(html.contains("<p dir=\"auto\">Wa alaykum salam,<br>C&#39;est corrigé.</p>"), "{html}");
    // Réponse juste mise en file : sa pastille se relit seule (P1-T20h).
    assert!(html.contains("class=\"badge-delivery\" hx-get="), "{html}");
    let trigger = format!("hx-trigger=\"load delay:{}s\">en file", domain::limits::DELIVERY_REFRESH_INTERVAL_SECS);
    assert!(html.contains(&trigger), "{html}");
    assert_eq!(post(&app, 999_999, &agent, form(&version, "x"), true).await?.0, StatusCode::NOT_FOUND);
    Ok(())
}

/// La version du formulaire est périmée (quelqu'un a agi entre-temps) ou la conversation est fermée : 409, rien
/// d'écrit, et seul le message d'état est renvoyé (la zone de texte, et donc le brouillon, n'est pas remplacée).
#[tokio::test]
async fn ac_p1_t9a_reply_form_conflict_keeps_draft() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let version = form_version(&app, n, &agent).await?;
    sqlx::query("UPDATE conversations SET version = version + 1 WHERE number = $1").bind(n).execute(&pool).await?;
    let (status, redirect, body) = post(&app, n, &agent, form(&version, "Brouillon"), true).await?;
    assert_eq!((status, redirect), (StatusCode::CONFLICT, None));
    assert_eq!(body, STALE_FR);
    sqlx::query("UPDATE conversations SET status = 'closed' WHERE number = $1").bind(n).execute(&pool).await?;
    let version = form_version(&app, n, &agent).await?;
    let (status, _, body) = post(&app, n, &agent, form(&version, "Brouillon"), true).await?;
    assert_eq!((status, body.contains("fermée")), (StatusCode::CONFLICT, true), "{body}");
    assert_eq!(queued(&pool).await?, (0, 0));
    Ok(())
}

/// Réponse à une version périmée (P1-T11d) : le message dit ce qui a pu changer et offre de recharger la page en
/// gardant la réponse saisie (le script la remet dans le champ après le rechargement).
const STALE_FR: &str = "La demande a changé pendant que vous écriviez (nouveau message, autre réponse ou modification). \
     Relisez-la avant d&#39;envoyer. <button type=\"button\" class=\"button-link\" data-keep-draft>Recharger en gardant ma réponse</button>";

/// AC-COLLAB-1 (côté serveur) : deux agents envoient en même temps sur la même version. Exactement une réponse part
/// en file ; l'autre reçoit 409 avec le message de collision, et rien d'autre n'est écrit. Le formulaire empêche le
/// navigateur de remettre une version périmée au rechargement (`autocomplete="off"`) et porte le texte affiché
/// quand la réponse est remise dans le champ.
#[tokio::test]
async fn ac_p1_t11_concurrent_replies_exactly_one_queued() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let first = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let second = signed_in(&app, &pool, "b@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let version = form_version(&app, n, &first).await?;
    assert_eq!(version, form_version(&app, n, &second).await?);
    let (one, two) = tokio::join!(
        post(&app, n, &first, form(&version, "Réponse de A"), true),
        post(&app, n, &second, form(&version, "Réponse de B"), true),
    );
    let mut outcomes = [one?, two?].map(|(status, redirect, body)| (status, redirect.is_some(), body));
    outcomes.sort_by_key(|(status, _, _)| *status);
    let [(ok, redirected, _), (conflict, conflict_redirected, body)] = outcomes;
    assert_eq!((ok, redirected), (StatusCode::OK, true));
    assert_eq!((conflict, conflict_redirected, body.as_str()), (StatusCode::CONFLICT, false, STALE_FR));
    assert_eq!(queued(&pool).await?, (1, 1));
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &first).await?;
    let form_html = html.split(&format!(r#"hx-post="/c/WS-{n}/reply""#)).nth(1).ok_or("pas de formulaire")?;
    assert!(
        form_html.contains(r#"data-restored="Votre réponse est remise dans le champ. Relisez les nouveaux messages avant d&#39;envoyer.""#),
        "{form_html}"
    );
    let form_html = form_html.split("</form>").next().ok_or("formulaire non fermé")?;
    let field = format!(r#"<input type="hidden" name="version" value="{version}" autocomplete="off">"#);
    assert!(!form_html.contains(&field), "la version a changé après l'envoi : {form_html}");
    assert!(
        html.matches(r#"name="version" value=""#).count()
            == html
                .split(r#"name="version" value=""#)
                .skip(1)
                .filter(|rest| {
                    rest.split_once('"').is_some_and(|(v, tail)| {
                        v.bytes().all(|b| b.is_ascii_digit()) && tail.starts_with(r#" autocomplete="off">"#)
                    })
                })
                .count(),
        "{html}"
    );
    assert!(
        form_html.contains(r#"<input type="hidden" name="version" value=""#)
            && form_html.contains(r#"" autocomplete="off">"#),
        "{form_html}"
    );
    Ok(())
}

/// Ajout 5 de l'architecte : 20 000 caractères de 4 octets, tous encodés en `%XX`, passent ; un caractère de plus
/// est refusé (422) ; un corps au-delà de `REPLY_FORM_MAX_BYTES` est coupé par axum (413) sans être lu.
#[tokio::test]
async fn ac_p1_t9a_reply_form_size_bounded() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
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
#[tokio::test]
async fn ac_p1_t9a_reply_body_escaped() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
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

/// L'agent voit à qui sa réponse ira, avant de l'envoyer. Tant que l'adresse n'est ni vérifiée ni prouvée par ses
/// emails (P1-T22i), un avertissement s'affiche dans le formulaire ; une adresse vérifiée n'en a pas.
#[tokio::test]
async fn ac_p1_t9a_reply_form_shows_recipient_and_warns() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    let form_html = html.split(&format!(r#"hx-post="/c/WS-{n}/reply""#)).nth(1).ok_or("pas de formulaire")?;
    assert!(form_html.contains("<bdi dir=\"ltr\">nadia@example.net</bdi>"), "{form_html}");
    // P1-T21c : l'avertissement est dit à côté du nom du contact, en mots ; le destinataire reste écrit dans le formulaire.
    assert!(form_html.contains(r#"<p class="reply-recipient" id="reply-recipient">"#), "{form_html}");
    assert!(
        html.contains(r#"<span class="badge-alerte prudence" id="address-alert">adresse non confirmée</span>"#),
        "{html}"
    );
    // L'alerte fait partie de la description du champ de réponse : un lecteur d'écran l'entend en y entrant.
    assert!(form_html.contains(r#"aria-describedby="reply-recipient address-alert reply-insert-note""#), "{form_html}");
    sqlx::query("UPDATE contact_emails SET status = 'verified'").execute(&pool).await?;
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    let form_html = html.split(&format!(r#"hx-post="/c/WS-{n}/reply""#)).nth(1).ok_or("pas de formulaire")?;
    assert!(
        form_html.contains("<bdi dir=\"ltr\">nadia@example.net</bdi>")
            && !html.contains("adresse non confirmée")
            && form_html.contains(r#"aria-describedby="reply-recipient reply-insert-note""#),
        "{form_html}"
    );
    Ok(())
}

/// P3-T1d3 : demande du formulaire. La réponse part à l'adresse tapée ; tant qu'elle n'est pas prouvée, un rappel dit de la
/// faire confirmer avant un changement sensible. Le renvoi garde cette adresse. Une demande par email n'a pas ce rappel.
#[tokio::test]
async fn ac_p3_t1d_reply_goes_to_the_typed_address_with_a_reminder() -> R<()> {
    const NOTE: &str = r#"<p class="reply-insert-note" id="typed-address">Adresse tapée dans le formulaire"#;
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let page = format!("/c/WS-{n}");
    assert!(!get(&app, &page, &agent).await?.1.contains("typed-address"), "demande par email");
    sqlx::query("DELETE FROM contact_emails").execute(&pool).await?;
    sqlx::query("UPDATE contacts SET unverified_email = 'nadia@example.net'").execute(&pool).await?;
    sqlx::query("UPDATE conversations SET channel = 'widget'").execute(&pool).await?;
    let (_, html) = get(&app, &page, &agent).await?;
    assert!(html.contains(NOTE) && html.contains("adresse non confirmée"), "{html}");
    assert!(
        html.contains(r#"aria-describedby="reply-recipient address-alert typed-address reply-insert-note""#),
        "{html}"
    );
    let message = unknown_reply(&pool, &app, &agent, n).await?;
    let sent = resend(&app, n, &agent, &message, true).await?.0;
    assert!(sent.is_success() || sent.is_redirection(), "{sent}");
    let to: Vec<Option<String>> = sqlx::query_scalar("SELECT recipient FROM outbox").fetch_all(&pool).await?;
    assert_eq!(to, [Some("nadia@example.net".to_owned()), Some("nadia@example.net".to_owned())]);
    // Un DMARC valable sur une réponse automatique ne confirme rien ; sur la réponse d'une personne, plus d'alerte ni de rappel.
    for (category, confirmed) in [("auto_reply_header", false), ("human", true)] {
        sqlx::query(
        "WITH m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                    SELECT id, 'inbound', contact_id, 'Je confirme' FROM conversations RETURNING id)
         INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category, from_junk)
         SELECT id, sha256(convert_to($1, 'UTF8')), sha256(convert_to('r' || $1, 'UTF8')), 'nadia@example.net', '{\"dmarc\":\"pass\",\"dmarc_from\":\"example.net\"}', $1, false FROM m",
    )
    .bind(category)
    .execute(&pool)
    .await?;
        let (_, html) = get(&app, &page, &agent).await?;
        let warned = (html.contains("typed-address"), html.contains("adresse non confirmée"));
        assert_eq!(warned, (!confirmed, !confirmed), "{category} : {html}");
    }
    Ok(())
}

/// La page dit où en est chaque réponse : en file, envoyée, ou échec (l'agent doit pouvoir le voir).
#[tokio::test]
async fn ac_p1_t9b_page_shows_delivery_state() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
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
        assert!(html.contains(&format!("{shown}</span>")), "{delivery} : {html}");
    }
    Ok(())
}

// ---- P1-T9c2 : « renvoyer » après un résultat inconnu ----

/// Réponse mise en file puis déclarée au résultat inconnu (comme le fait le worker) ; renvoie l'identifiant du message.
async fn unknown_reply(pool: &PgPool, app: &Router, agent: &Agent, n: i64) -> R<String> {
    let version = form_version(app, n, agent).await?;
    assert_eq!(post(app, n, agent, form(&version, "Salam"), true).await?.0, StatusCode::OK);
    mark_unknown(pool).await
}

async fn mark_unknown(pool: &PgPool) -> R<String> {
    sqlx::query(
        "UPDATE outbox SET dead_at = now(), send_error = 'unknown_result', attempts = 1
         WHERE id = (SELECT id FROM outbox ORDER BY created_at DESC, id DESC LIMIT 1)",
    )
    .execute(pool)
    .await?;
    Ok(sqlx::query_scalar("UPDATE messages SET delivery = 'failed' WHERE kind = 'public_reply' RETURNING id::text")
        .fetch_one(pool)
        .await?)
}

async fn resend(
    app: &Router,
    n: i64,
    who: &Agent,
    message: &str,
    csrf: bool,
) -> R<(StatusCode, Option<String>, String)> {
    let mut req = Request::post(format!("/c/WS-{n}/resend"))
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8");
    if csrf {
        req = req.header("HX-CSRF", &who.token);
    }
    let res = app.clone().oneshot(req.body(Body::from(format!("message={message}")))?).await?;
    let status = res.status();
    let redirect = next_page(res.headers());
    Ok((status, redirect, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// (lignes d'outbox, lignes d'outbox sans fin, messages en file)
async fn resend_state(pool: &PgPool) -> R<(i64, i64, i64)> {
    Ok(sqlx::query_as(
        "SELECT (SELECT count(*) FROM outbox), (SELECT count(*) FROM outbox WHERE dead_at IS NULL AND sent_at IS NULL),
                (SELECT count(*) FROM messages WHERE delivery = 'queued')",
    )
    .fetch_one(pool)
    .await?)
}

/// Le renvoi met le MÊME message (même `Message-ID`) de nouveau en file, une seule fois, et laisse une trace d'audit
/// sans contenu ; deux clics ne donnent pas deux envois.
#[tokio::test]
async fn ac_p1_t9c_resend_unknown_keeps_message_id_and_audits() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let message = unknown_reply(&pool, &app, &agent, n).await?;
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert!(html.contains(&format!("/c/WS-{n}/resend")) && html.contains("vérifiez le dossier"), "{html}");
    let before: serde_json::Value = sqlx::query_scalar("SELECT payload FROM outbox").fetch_one(&pool).await?;
    let (status, redirect, _) = resend(&app, n, &agent, &message, true).await?;
    assert_eq!((status, redirect.as_deref()), (StatusCode::OK, Some(format!("/c/WS-{n}").as_str())));
    assert_eq!(resend_state(&pool).await?, (2, 1, 1));
    let payloads: Vec<serde_json::Value> =
        sqlx::query_scalar("SELECT payload FROM outbox ORDER BY created_at, id").fetch_all(&pool).await?;
    assert_eq!(payloads, vec![before.clone(), before]);
    // Le renvoi recopie le lien : les deux lignes pointent le même message (M10).
    let links: (i64, i64) =
        sqlx::query_as("SELECT count(message_id), count(DISTINCT message_id) FROM outbox").fetch_one(&pool).await?;
    assert_eq!(links, (2, 1));
    // Le renvoi recopie aussi le destinataire figé (G4).
    let frozen: (i64, i64) =
        sqlx::query_as("SELECT count(recipient), count(DISTINCT recipient) FROM outbox").fetch_one(&pool).await?;
    assert_eq!(frozen, (2, 1));
    let keys: Vec<String> =
        sqlx::query_scalar("SELECT idempotency_key FROM outbox ORDER BY created_at, id").fetch_all(&pool).await?;
    assert!(keys.iter().all(|k| k.starts_with(&format!("send_email:{message}"))) && keys[0] != keys[1], "{keys:?}");
    let audit: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT action, target FROM audit.audit_log WHERE action = 'reply.resent'")
            .fetch_all(&pool)
            .await?;
    assert_eq!(audit.len(), 1);
    assert!(audit[0].1.as_deref().is_some_and(|t| t.contains(&message)), "{audit:?}");
    // Un deuxième clic : le message n'est plus au résultat inconnu.
    assert_eq!(resend(&app, n, &agent, &message, true).await?.0, StatusCode::CONFLICT);
    assert_eq!(resend_state(&pool).await?, (2, 1, 1));
    Ok(())
}

/// Audit du 9 déc. 2026 (G4, relecture) : le renvoi garde l'adresse figée, mais pas une adresse qui rebondit
/// désormais : rien n'est remis en file, la réponse est celle d'un contact sans adresse utilisable.
#[tokio::test]
async fn ac_p1_t9c_resend_refuses_frozen_recipient_now_bouncing() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let message = unknown_reply(&pool, &app, &agent, n).await?;
    sqlx::query("UPDATE contact_emails SET status = 'bouncing'").execute(&pool).await?;
    assert_eq!(resend(&app, n, &agent, &message, true).await?.0, StatusCode::UNPROCESSABLE_ENTITY);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox").fetch_one(&pool).await?;
    assert_eq!(rows, 1, "aucune nouvelle ligne en file");
    Ok(())
}

/// Le renvoi n'existe que pour `unknown_result` : ni un message envoyé, ni en file, ni un refus définitif.
#[tokio::test]
async fn ac_p1_t9c_resend_only_for_unknown_result() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let message = unknown_reply(&pool, &app, &agent, n).await?;
    for (delivery, error) in
        [("queued", "unknown_result"), ("sent", "unknown_result"), ("failed", "smtp_permanent:550")]
    {
        sqlx::query("UPDATE messages SET delivery = $1::message_delivery").bind(delivery).execute(&pool).await?;
        sqlx::query("UPDATE outbox SET send_error = $1").bind(error).execute(&pool).await?;
        assert_eq!(resend(&app, n, &agent, &message, true).await?.0, StatusCode::CONFLICT, "{delivery} {error}");
        let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
        assert!(!html.contains("/resend"), "{delivery} {error}");
    }
    assert_eq!(resend_state(&pool).await?.0, 1);
    let unknown = "0190a8f0-0000-7000-8000-0000000000ff";
    assert_eq!(resend(&app, n, &agent, unknown, true).await?.0, StatusCode::CONFLICT);
    assert_eq!(resend(&app, n, &agent, "pas-un-uuid", true).await?.0, StatusCode::BAD_REQUEST);
    Ok(())
}

/// Audit du 22 déc. 2026 (B6) : résultat inconnu, renvoi, puis refus du serveur. La première tentative est peut-être
/// arrivée : la page demande toujours de vérifier « Envoyés », sans un bouton que le serveur refuserait toujours.
#[tokio::test]
async fn ac_p1_t9c_refused_resend_keeps_the_unknown_result() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let message = unknown_reply(&pool, &app, &agent, n).await?;
    assert_eq!(resend(&app, n, &agent, &message, true).await?.0, StatusCode::OK);
    mark_unknown(&pool).await?;
    sqlx::query(
        "UPDATE outbox SET send_error = 'smtp_permanent:550'
         WHERE id = (SELECT id FROM outbox ORDER BY created_at DESC, id DESC LIMIT 1)",
    )
    .execute(&pool)
    .await?;
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert!(html.contains("vérifiez le dossier") && !html.contains("/resend"), "{html}");
    assert_eq!(resend(&app, n, &agent, &message, true).await?.0, StatusCode::CONFLICT);
    Ok(())
}

/// `viewer` : 403 et pas de bouton ; sans jeton CSRF : 403 ; le message d'une autre conversation
/// n'est pas renvoyable ; au plus `REPLY_RESEND_MAX` renvois par message.
#[tokio::test]
async fn ac_p1_t9c_resend_forbidden_and_bounded() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let n = conversation(&pool).await?;
    let message = unknown_reply(&pool, &app, &agent, n).await?;
    assert_eq!(resend(&app, n, &viewer, &message, true).await?.0, StatusCode::FORBIDDEN);
    assert!(!get(&app, &format!("/c/WS-{n}"), &viewer).await?.1.contains("/resend"));
    assert_eq!(resend(&app, n, &agent, &message, false).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(resend_state(&pool).await?.0, 1);
    let other: i64 = sqlx::query_scalar(
        "INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
         SELECT contact_id, mailbox_id, 'email', 'Autre', 'open', now() FROM conversations LIMIT 1 RETURNING number",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(resend(&app, other, &agent, &message, true).await?.0, StatusCode::CONFLICT);
    for round in 1..=limits::REPLY_RESEND_MAX {
        assert!(get(&app, &format!("/c/WS-{n}"), &agent).await?.1.contains("/resend"), "renvoi {round}");
        assert_eq!(resend(&app, n, &agent, &message, true).await?.0, StatusCode::OK, "renvoi {round}");
        mark_unknown(&pool).await?;
    }
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert!(html.contains("vérifiez le dossier") && !html.contains("/resend"), "bouton toujours refusé : {html}");
    assert_eq!(resend(&app, n, &agent, &message, true).await?.0, StatusCode::CONFLICT);
    assert_eq!(resend_state(&pool).await?.0, 1 + i64::from(limits::REPLY_RESEND_MAX));
    Ok(())
}

// ---- P1-T9c3 : annulation pendant 10 secondes ----

async fn cancel(app: &Router, n: i64, who: &Agent, message: &str, csrf: bool) -> R<StatusCode> {
    let mut req = Request::post(format!("/c/WS-{n}/cancel"))
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8");
    if csrf {
        req = req.header("HX-CSRF", &who.token);
    }
    Ok(app.clone().oneshot(req.body(Body::from(format!("message={message}")))?).await?.status())
}

/// Réponse mise en file ; renvoie l'identifiant du message.
async fn queued_reply(app: &Router, agent: &Agent, n: i64, pool: &PgPool) -> R<String> {
    let version = form_version(app, n, agent).await?;
    assert_eq!(post(app, n, agent, form(&version, "Salam"), true).await?.0, StatusCode::OK);
    Ok(sqlx::query_scalar("SELECT id::text FROM messages WHERE kind = 'public_reply'").fetch_one(pool).await?)
}

async fn claim_at(pool: &PgPool, secs_after: i64) -> R<bool> {
    let at = Timestamp::from_unix_micros(NOW + secs_after * 1_000_000)?;
    Ok(store::send::claim(pool, &testkit::send_worker_capability(), at).await?.is_some())
}

/// Annuler : dans les 10 secondes, avant qu'un travailleur ait réservé la ligne. Le travailleur ne la prend pas avant
/// la fin du délai, ni après l'annulation ; le message est « annulé », l'audit n'a pas de contenu, un 2e clic est refusé.
#[tokio::test]
async fn ac_p1_t9c_cancel_within_window() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let message = queued_reply(&app, &agent, n, &pool).await?;
    let not_before: i64 = sqlx::query_scalar("SELECT (extract(epoch FROM not_before) * 1000000)::bigint FROM outbox")
        .fetch_one(&pool)
        .await?;
    assert_eq!(not_before, NOW + i64::try_from(limits::REPLY_CANCEL_WINDOW_SECS)? * 1_000_000);
    assert!(!claim_at(&pool, 5).await?, "pas de départ avant la fin du délai");
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert!(html.contains(&format!("/c/WS-{n}/cancel")), "{html}");
    assert_eq!(cancel(&app, n, &agent, &message, true).await?, StatusCode::OK);
    let state: (String, bool) = sqlx::query_as(
        "SELECT (SELECT delivery::text FROM messages WHERE kind = 'public_reply'), (SELECT cancelled_at IS NOT NULL FROM outbox)",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(state, ("cancelled".to_owned(), true));
    assert!(!claim_at(&pool, 60).await?, "une réponse annulée ne part jamais");
    let audit: Vec<String> = sqlx::query_scalar("SELECT action FROM audit.audit_log WHERE action = 'reply.cancelled'")
        .fetch_all(&pool)
        .await?;
    assert_eq!(audit.len(), 1);
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert!(html.contains("badge-delivery\">annulée</span>") && !html.contains("/cancel"), "{html}");
    assert!(html.contains("message-outbound message-unsent\""), "jamais partie, elle se distingue (P1-T23) : {html}");
    assert_eq!(cancel(&app, n, &agent, &message, true).await?, StatusCode::CONFLICT);
    Ok(())
}

/// Trop tard : un travailleur a réservé la ligne (l'envoi est en cours), ou le délai de 10 s est passé. Rien ne change.
#[tokio::test]
async fn ac_p1_t9c_cancel_after_claim_refused() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let message = queued_reply(&app, &agent, n, &pool).await?;
    assert!(claim_at(&pool, 11).await?);
    assert_eq!(cancel(&app, n, &agent, &message, true).await?, StatusCode::CONFLICT);
    let state: (String, bool) = sqlx::query_as(
        "SELECT (SELECT delivery::text FROM messages WHERE kind = 'public_reply'), (SELECT cancelled_at IS NOT NULL FROM outbox)",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(state, ("queued".to_owned(), false));
    // Délai passé sans réservation : refusé aussi (l'horloge de l'application est figée à NOW).
    sqlx::query("UPDATE outbox SET attempts = 0, not_before = 'epoch'::timestamptz + $1 * interval '1 microsecond'")
        .bind(NOW - 1)
        .execute(&pool)
        .await?;
    assert_eq!(cancel(&app, n, &agent, &message, true).await?, StatusCode::CONFLICT);
    Ok(())
}

/// `viewer` : 403 ; sans jeton CSRF : 403 ; identifiant mal formé : 400 ; message inconnu ou d'une autre conversation : 409.
#[tokio::test]
async fn ac_p1_t9c_cancel_forbidden() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let n = conversation(&pool).await?;
    let message = queued_reply(&app, &agent, n, &pool).await?;
    assert_eq!(cancel(&app, n, &viewer, &message, true).await?, StatusCode::FORBIDDEN);
    assert!(!get(&app, &format!("/c/WS-{n}"), &viewer).await?.1.contains("/cancel"));
    assert_eq!(cancel(&app, n, &agent, &message, false).await?, StatusCode::FORBIDDEN);
    assert_eq!(cancel(&app, n, &agent, "pas-un-uuid", true).await?, StatusCode::BAD_REQUEST);
    assert_eq!(cancel(&app, n, &agent, "0190a8f0-0000-7000-8000-0000000000ff", true).await?, StatusCode::CONFLICT);
    let cancelled: i64 =
        sqlx::query_scalar("SELECT count(*) FROM outbox WHERE cancelled_at IS NOT NULL").fetch_one(&pool).await?;
    assert_eq!(cancelled, 0);
    Ok(())
}

/// Audit du 7 déc. (S5, F-MAIL-OUT-4 « l'agent peut annuler un envoi ») : seul l'auteur de la réponse l'annule. Un
/// collègue ne voit pas le bouton et reçoit 409 ; l'auteur, lui, annule encore après ce refus.
#[tokio::test]
async fn ac_p1_t9c_cancel_only_by_author() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let author = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let colleague = signed_in(&app, &pool, "b@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let message = queued_reply(&app, &author, n, &pool).await?;
    assert!(!get(&app, &format!("/c/WS-{n}"), &colleague).await?.1.contains("/cancel"), "bouton offert au collègue");
    assert_eq!(cancel(&app, n, &colleague, &message, true).await?, StatusCode::CONFLICT);
    let cancelled: i64 =
        sqlx::query_scalar("SELECT count(*) FROM outbox WHERE cancelled_at IS NOT NULL").fetch_one(&pool).await?;
    assert_eq!(cancelled, 0);
    assert!(get(&app, &format!("/c/WS-{n}"), &author).await?.1.contains("/cancel"), "bouton retiré à l'auteur");
    assert_eq!(cancel(&app, n, &author, &message, true).await?, StatusCode::OK);
    Ok(())
}

/// Le bouton « Annuler l'envoi » n'est offert que dans la fenêtre de 10 s : il porte le temps restant (le script de la
/// page le retire à l'échéance), et il n'est plus rendu une fois la fenêtre passée ni la ligne réservée.
#[tokio::test]
async fn ac_p1_t9c_cancel_button_only_inside_window() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    queued_reply(&app, &agent, n, &pool).await?;
    let url = format!("/c/WS-{n}");
    let remaining = limits::REPLY_CANCEL_WINDOW_SECS * 1_000;
    assert!(get(&app, &url, &agent).await?.1.contains(&format!(r#"data-hide-after-ms="{remaining}""#)));
    async fn set(pool: &PgPool, not_before: i64, attempts: i32) -> R<()> {
        sqlx::query(
            "UPDATE outbox SET attempts = $2, not_before = 'epoch'::timestamptz + $1 * interval '1 microsecond'",
        )
        .bind(not_before)
        .bind(attempts)
        .execute(pool)
        .await?;
        Ok(())
    }
    set(&pool, NOW + 3_000_000, 0).await?;
    assert!(get(&app, &url, &agent).await?.1.contains(r#"data-hide-after-ms="3000""#));
    set(&pool, NOW, 0).await?; // fenêtre échue : plus de bouton
    assert!(!get(&app, &url, &agent).await?.1.contains("/cancel"));
    set(&pool, NOW + 3_000_000, 1).await?; // ligne réservée : plus de bouton
    assert!(!get(&app, &url, &agent).await?.1.contains("/cancel"));
    Ok(())
}

/// Relecture de la PR 277 : boîte en marche parallèle, le texte annoncé à la fin du délai d'annulation ne dit pas que la
/// réponse est partie en file d'envoi ; il dit qu'elle ne partira pas. Boîte ordinaire : le texte d'avant.
#[tokio::test]
async fn ac_p2_t10_cancel_expiry_text_in_a_parallel_mailbox() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    queued_reply(&app, &agent, n, &pool).await?;
    let url = format!("/c/WS-{n}");
    let live = get(&app, &url, &agent).await?.1;
    assert!(
        live.contains("data-expired-text='Délai d&#39;annulation écoulé : la réponse est partie en file d&#39;envoi'"),
        "{live}"
    );
    sqlx::query("UPDATE mailboxes SET send_mode = 'parallel'").execute(&pool).await?;
    let parallel = get(&app, &url, &agent).await?.1;
    assert!(
        parallel.contains("data-expired-text='Délai d&#39;annulation écoulé : réponse enregistrée, elle ne partira pas (marche parallèle)'"),
        "{parallel}"
    );
    Ok(())
}

/// P1-T8d : la réponse envoyée depuis `/c/WS-n?view=pending` revient sur la même vue ; la valeur reçue n'est jamais recopiée.
#[tokio::test]
async fn ac_p1_t8d_reply_keeps_view() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    for (from, expected) in [
        (format!("{ORIGIN}/c/WS-{n}?view=pending"), format!("/c/WS-{n}?view=pending")),
        (format!("{ORIGIN}/c/WS-{n}?view=nimporte.quoi"), format!("/c/WS-{n}")),
    ] {
        let version = form_version(&app, n, &agent).await?;
        let req = Request::post(format!("/c/WS-{n}/reply"))
            .header(header::COOKIE, &agent.cookies)
            .header(header::ORIGIN, ORIGIN)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
            .header("HX-CSRF", &agent.token)
            .header("HX-Current-URL", &from)
            .body(Body::from(form(&version, "Salam")))?;
        let res = app.clone().oneshot(req).await?;
        let next = next_page(res.headers());
        assert_eq!((res.status(), next.as_deref()), (StatusCode::OK, Some(expected.as_str())), "{from}");
    }
    Ok(())
}

/// POST de `route` (renvoi ou annulation) depuis la page `from` ; renvoie le statut et l'en-tête `HX-Redirect`.
async fn act_from(
    app: &Router,
    who: &Agent,
    (n, route, message): (i64, &str, &str),
    from: &str,
) -> R<(StatusCode, Option<String>)> {
    let req = Request::post(format!("/c/WS-{n}/{route}"))
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
        .header("HX-CSRF", &who.token)
        .header("HX-Current-URL", from)
        .body(Body::from(format!("message={message}")))?;
    let res = app.clone().oneshot(req).await?;
    let redirect = next_page(res.headers());
    Ok((res.status(), redirect))
}

/// P1-T8d : le renvoi revient sur la vue de la liste (`HX-Current-URL`), jamais sur une valeur recopiée.
#[tokio::test]
async fn ac_p1_t8d_resend_keeps_view() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let message = unknown_reply(&pool, &app, &agent, n).await?;
    let from = format!("{ORIGIN}/c/WS-{n}?view=pending");
    let (status, redirect) = act_from(&app, &agent, (n, "resend", &message), &from).await?;
    assert_eq!((status, redirect), (StatusCode::OK, Some(format!("/c/WS-{n}?view=pending"))));
    Ok(())
}

/// P1-T8d : l'annulation revient sur la vue de la liste.
#[tokio::test]
async fn ac_p1_t8d_cancel_keeps_view() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let message = queued_reply(&app, &agent, n, &pool).await?;
    let from = format!("{ORIGIN}/c/WS-{n}?view=pending");
    let (status, redirect) = act_from(&app, &agent, (n, "cancel", &message), &from).await?;
    assert_eq!((status, redirect), (StatusCode::OK, Some(format!("/c/WS-{n}?view=pending"))));
    Ok(())
}

/// Autre demande de la même personne (même contact), en cours ; renvoie son numéro.
async fn other_request(pool: &PgPool, n: i64) -> R<i64> {
    Ok(sqlx::query_scalar(
        "INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
         SELECT contact_id, mailbox_id, 'email', 'Autre demande', 'open', now() FROM conversations WHERE number = $1
         RETURNING number",
    )
    .bind(n)
    .fetch_one(pool)
    .await?)
}

async fn agent_id(pool: &PgPool, email: &str) -> R<String> {
    Ok(sqlx::query_scalar("SELECT id::text FROM agents WHERE email = $1").bind(email).fetch_one(pool).await?)
}

/// Le champ `confirm` que renvoie « Envoyer quand même », tel que la question l'a rendu.
fn shown(body: &str) -> R<String> {
    let (_, rest) = body.split_once(r#"<button class="btn-2" name="confirm" value=""#).ok_or("pas de bouton")?;
    let (value, label) = rest.split_once("\">").ok_or("bouton mal formé")?;
    assert!(label.starts_with("Envoyer quand même</button>"), "{label}");
    Ok(url::form_urlencoded::Serializer::new(String::new()).append_pair("confirm", value).finish())
}

/// P1-T15c (audit du 22 déc. 2026, E12) : « Envoyer quand même » ne vaut que pour ce qui a été montré. Un collègue qui
/// se met à écrire entre la question et le clic, ou une autre raison sur la même demande, fait reposer la question,
/// entière ; rien n'est écrit avant.
#[tokio::test]
async fn ac_p1_t15_confirmation_covers_only_what_was_shown() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let me = signed_in(&app, &pool, "a@example.org", "agent").await?;
    signed_in(&app, &pool, "k@example.org", "agent").await?;
    sqlx::query("UPDATE agents SET display_name = 'Karim' WHERE email = 'k@example.org'").execute(&pool).await?;
    let karim = agent_id(&pool, "k@example.org").await?;
    let n = conversation(&pool).await?;
    let other = other_request(&pool, n).await?;
    sqlx::query("UPDATE conversations SET assignee_id = $1::uuid WHERE number = $2")
        .bind(&karim)
        .bind(other)
        .execute(&pool)
        .await?;
    let version = form_version(&app, n, &me).await?;
    let (_, _, body) = post(&app, n, &me, form(&version, "Salam"), true).await?;
    let first = shown(&body)?;
    let id: String =
        sqlx::query_scalar("SELECT id::text FROM conversations WHERE number = $1").bind(n).fetch_one(&pool).await?;
    let (id, karim) = (domain::ConversationId::parse(&id)?, domain::AgentId::parse(&karim)?);
    store::presence::beat(&pool, id, karim, PresenceKind::Composing, Timestamp::from_unix_micros(NOW)?).await?;
    let (status, _, body) = post(&app, n, &me, format!("{}&{first}", form(&version, "Salam")), true).await?;
    assert_eq!(status, StatusCode::CONFLICT, "Karim écrit depuis : {body}");
    assert!(body.contains("<bdi>Karim</bdi> écrit une réponse à cette demande"), "{body}");
    assert!(body.contains(&format!("WS-{other}")), "la question est reposée entière : {body}");
    assert_eq!(queued(&pool).await?, (0, 0));
    // Karim arrête d'écrire : la seconde confirmation couvre plus que nécessaire, l'envoi part.
    let both = shown(&body)?;
    store::presence::beat(&pool, id, karim, PresenceKind::Viewing, Timestamp::from_unix_micros(NOW)?).await?;
    let (status, _, body) = post(&app, n, &me, format!("{}&{both}", form(&version, "Salam")), true).await?;
    assert_eq!((status, queued(&pool).await?), (StatusCode::OK, (1, 1)), "{body}");
    Ok(())
}

/// P1-T15c (relecture d'E12) : la confirmation suit les personnes, pas les noms affichés. Un homonyme qui se met à écrire,
/// ou l'autre demande passée à un homonyme, fait reposer la question.
#[tokio::test]
async fn ac_p1_t15_confirmation_follows_people_not_names() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let me = signed_in(&app, &pool, "a@example.org", "agent").await?;
    for email in ["k1@example.org", "k2@example.org"] {
        signed_in(&app, &pool, email, "agent").await?; // tous deux « Aïcha »
    }
    let (one, two) = (agent_id(&pool, "k1@example.org").await?, agent_id(&pool, "k2@example.org").await?);
    let n = conversation(&pool).await?;
    let other = other_request(&pool, n).await?;
    let assign = "UPDATE conversations SET assignee_id = $1::uuid WHERE number = $2";
    sqlx::query(assign).bind(&one).bind(other).execute(&pool).await?;
    let id: String =
        sqlx::query_scalar("SELECT id::text FROM conversations WHERE number = $1").bind(n).fetch_one(&pool).await?;
    let id = domain::ConversationId::parse(&id)?;
    let now = Timestamp::from_unix_micros(NOW)?;
    store::presence::beat(&pool, id, domain::AgentId::parse(&one)?, PresenceKind::Composing, now).await?;
    let version = form_version(&app, n, &me).await?;
    let ask = async |confirm: &str| post(&app, n, &me, format!("{}{confirm}", form(&version, "Salam")), true).await;
    let first = shown(&ask("").await?.2)?;
    store::presence::beat(&pool, id, domain::AgentId::parse(&two)?, PresenceKind::Composing, now).await?;
    let (status, _, body) = ask(&format!("&{first}")).await?;
    assert_eq!(status, StatusCode::CONFLICT, "un homonyme écrit aussi : {body}");
    let second = shown(&body)?;
    sqlx::query(assign).bind(&two).bind(other).execute(&pool).await?;
    let (status, _, body) = ask(&format!("&{second}")).await?;
    assert_eq!(status, StatusCode::CONFLICT, "l'autre demande est passée à un homonyme : {body}");
    assert_eq!(queued(&pool).await?, (0, 0));
    assert_eq!(ask(&format!("&{}", shown(&body)?)).await?.0, StatusCode::OK);
    Ok(())
}

/// AC-COLLAB-1 (relecture d'E17) : chaque geste accepté dit la version trouvée et celle qu'il laisse
/// (`X-Waqf-Version`). Réponse et note avancent d'un pas ; annuler et renvoyer ne changent pas la version.
#[tokio::test]
async fn ac_p1_t11_gestures_say_the_versions_around_them() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let me = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let around = async |route: &str, body: String| -> R<(StatusCode, String)> {
        let req = Request::post(format!("/c/WS-{n}/{route}"))
            .header(header::COOKIE, &me.cookies)
            .header(header::ORIGIN, ORIGIN)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
            .header("HX-CSRF", &me.token)
            .body(Body::from(body))?;
        let res = app.clone().oneshot(req).await?;
        let said = res.headers().get("x-waqf-version").map(|v| v.to_str().map(str::to_owned)).transpose()?;
        Ok((res.status(), said.unwrap_or_default()))
    };
    let ok = |said: &str| (StatusCode::OK, said.to_owned());
    assert_eq!(around("reply", form("0", "Salam")).await?, ok("0 1"));
    let message: String =
        sqlx::query_scalar("SELECT id::text FROM messages WHERE kind = 'public_reply'").fetch_one(&pool).await?;
    // Un collègue change la demande : chaque geste suivant dit la version trouvée, pas celle de la page.
    sqlx::query("UPDATE conversations SET version = version + 1").execute(&pool).await?;
    assert_eq!(around("cancel", format!("message={message}")).await?, ok("2 2"));
    assert_eq!(around("note", "body=Vu".to_owned()).await?, ok("2 3"));
    assert_eq!(around("priority", "version=3&value=high".to_owned()).await?, ok("3 4"));
    assert_eq!(around("status", "version=4&value=spam".to_owned()).await?, ok("4 5"));
    assert_eq!(around("priority", "version=4&value=low".to_owned()).await?, (StatusCode::CONFLICT, String::new()));
    sqlx::query("UPDATE outbox SET cancelled_at = NULL").execute(&pool).await?;
    mark_unknown(&pool).await?;
    assert_eq!(around("resend", format!("message={message}")).await?, ok("5 5"));
    Ok(())
}

/// P1-T9a (audit du 22 déc. 2026, W10) : l'envoi est refusé sur une demande en spam ou fermée ; la page n'offre donc ni
/// le champ, ni sa touche, ni sa commande, et dit pourquoi. La note reste possible.
#[tokio::test]
async fn ac_p1_t9a_no_reply_field_on_spam_or_closed() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let me = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let url = format!("/c/WS-{n}");
    let any = "Cette demande est fermée ou classée en spam : elle ne reçoit plus de réponse.";
    let spam = "Cette demande est classée en spam : elle ne reçoit pas de réponse.";
    // Rien ne rouvre une demande fermée : la page ne le propose pas (P1-T22o).
    let closed = "Cette demande est fermée et ne se rouvre pas. Un nouveau message";
    let cases = [
        ("open", true, any),
        ("pending", true, any),
        ("resolved", true, any),
        ("spam", false, spam),
        ("closed", false, closed),
    ];
    for (status, offered, why) in cases {
        sqlx::query(
            "UPDATE conversations SET status = $2::conv_status,
                    status_by_kind = CASE WHEN $2 IN ('resolved', 'spam') THEN 'system' END WHERE number = $1",
        )
        .bind(n)
        .bind(status)
        .execute(&pool)
        .await?;
        let (_, html) = get(&app, &url, &me).await?;
        assert_eq!(html.contains(r#"<form class="reply" hidden"#), !offered, "{status}");
        assert_eq!(html.contains(r#"id="palette-action-reply""#), offered, "{status}");
        assert_eq!(html.contains(r#"<p class="thread-note" id="reply-closed" hidden>"#), offered, "{status}");
        assert!(html.contains(why) && html.contains(r#"id="note-body""#), "{status}");
    }
    Ok(())
}

/// P1-T15c (#61) : une autre demande en cours de la même personne est assignée à un autre agent, ou une réponse y
/// attend son envoi : l'envoi demande une confirmation (409, rien d'écrit, numéro de l'autre demande et raison,
/// bouton « Envoyer quand même » qui renvoie le formulaire avec ce qui a été montré). Assignée à soi, non assignée,
/// terminée : l'envoi part sans question. Un `confirm` qui ne dit pas ce qui a été montré fait reposer la question.
#[tokio::test]
async fn ac_p1_t15_send_requires_confirmation_when_other_open_request_assigned_elsewhere() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let me = signed_in(&app, &pool, "a@example.org", "agent").await?;
    signed_in(&app, &pool, "k@example.org", "agent").await?;
    sqlx::query("UPDATE agents SET display_name = 'Karim' WHERE email = 'k@example.org'").execute(&pool).await?;
    let n = conversation(&pool).await?;
    let other = other_request(&pool, n).await?;
    let assign = |who: String| {
        let pool = pool.clone();
        async move {
            sqlx::query("UPDATE conversations SET assignee_id = $1::uuid WHERE number = $2")
                .bind(who)
                .bind(other)
                .execute(&pool)
                .await
        }
    };
    assign(agent_id(&pool, "k@example.org").await?).await?;
    let version = form_version(&app, n, &me).await?;
    let (status, redirect, body) = post(&app, n, &me, form(&version, "Salam"), true).await?;
    assert_eq!((status, redirect), (StatusCode::CONFLICT, None), "{body}");
    assert!(body.contains("Cette personne a une autre demande en cours"), "{body}");
    let link = format!(r#"<a href="/c/WS-{other}" target="_blank" rel="noopener"><bdi>WS-{other}</bdi></a>"#);
    assert!(body.contains(&format!("{link} · Assignée à <bdi>Karim</bdi>")), "{body}");
    let shown = shown(&body)?;
    assert_eq!(queued(&pool).await?, (0, 0));
    for (bad, refused) in [
        ("0", StatusCode::CONFLICT),
        ("", StatusCode::CONFLICT),
        ("1", StatusCode::CONFLICT),
        ("1&confirm=1", StatusCode::BAD_REQUEST),
    ] {
        let (status, _, _) = post(&app, n, &me, format!("{}&confirm={bad}", form(&version, "Salam")), true).await?;
        assert_eq!(status, refused, "confirm={bad}");
    }
    assert_eq!(queued(&pool).await?, (0, 0));
    let (status, redirect, _) = post(&app, n, &me, format!("{}&{shown}", form(&version, "Salam")), true).await?;
    assert_eq!((status, redirect.is_some()), (StatusCode::OK, true));
    assert_eq!(queued(&pool).await?, (1, 1));
    // Réponse en file sur cette demande-ci : vue depuis l'autre demande (non assignée), elle fait confirmer.
    sqlx::query("UPDATE conversations SET assignee_id = NULL WHERE number = $1").bind(other).execute(&pool).await?;
    let version = form_version(&app, other, &me).await?;
    let (status, _, body) = post(&app, other, &me, form(&version, "Salam"), true).await?;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.contains(&format!("WS-{n}</bdi></a> · Une réponse attend son envoi")), "{body}");
    assert_eq!(queued(&pool).await?, (1, 1), "rien d'écrit après la question");
    // Fermée : refusée sans question (le contrôle vient après `decide`).
    sqlx::query("UPDATE conversations SET status = 'closed' WHERE number = $1").bind(other).execute(&pool).await?;
    let version = form_version(&app, other, &me).await?;
    let (status, _, body) = post(&app, other, &me, form(&version, "Salam"), true).await?;
    assert_eq!((status, body.contains("fermée")), (StatusCode::CONFLICT, true), "{body}");
    sqlx::query("UPDATE conversations SET status = 'open' WHERE number = $1").bind(other).execute(&pool).await?;
    // Non assignée, assignée à moi, ou terminée : l'envoi part sans question.
    sqlx::query("UPDATE outbox SET sent_at = now()").execute(&pool).await?;
    sqlx::query("UPDATE messages SET delivery = 'sent' WHERE delivery = 'queued'").execute(&pool).await?;
    let version = form_version(&app, n, &me).await?;
    assert_eq!(post(&app, n, &me, form(&version, "Non assignée"), true).await?.0, StatusCode::OK);
    sqlx::query("UPDATE messages SET delivery = 'sent' WHERE delivery = 'queued'").execute(&pool).await?;
    assign(agent_id(&pool, "a@example.org").await?).await?;
    let version = form_version(&app, n, &me).await?;
    assert_eq!(post(&app, n, &me, form(&version, "Encore"), true).await?.0, StatusCode::OK);
    assign(agent_id(&pool, "k@example.org").await?).await?;
    sqlx::query("UPDATE conversations SET status = 'resolved', status_by_kind = 'system' WHERE number = $1")
        .bind(other)
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE messages SET delivery = 'sent' WHERE delivery = 'queued'").execute(&pool).await?;
    let version = form_version(&app, n, &me).await?;
    assert_eq!(post(&app, n, &me, form(&version, "Enfin"), true).await?.0, StatusCode::OK);
    Ok(())
}

/// P1-T15c et F-WIDGET-4b : une demande d'un contact provisoire de la même adresse (n'importe qui peut taper l'adresse
/// d'un autre dans le widget), assignée à un autre agent, ne fait rien confirmer et n'est jamais nommée.
#[tokio::test]
async fn ac_p1_t15_send_confirmation_ignores_unconfirmed_address() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let me = signed_in(&app, &pool, "a@example.org", "agent").await?;
    signed_in(&app, &pool, "k@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let other: i64 = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name, unverified_email) VALUES ('Inconnu', 'nadia@example.net') RETURNING id)
         INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since, assignee_id)
         SELECT c.id, (SELECT mailbox_id FROM conversations WHERE number = $1), 'email', 'Provisoire', 'open', now(),
                (SELECT id FROM agents WHERE email = 'k@example.org') FROM c
         RETURNING number",
    )
    .bind(n)
    .fetch_one(&pool)
    .await?;
    let version = form_version(&app, n, &me).await?;
    let (status, redirect, body) = post(&app, n, &me, form(&version, "Salam"), true).await?;
    assert_eq!((status, redirect.is_some()), (StatusCode::OK, true), "{body}");
    assert!(!body.contains(&format!("WS-{other}")), "{body}");
    assert_eq!(queued(&pool).await?, (1, 1));
    Ok(())
}

/// Actions d'une macro insérée (P1-T12e2) : le formulaire de réponse les porte (`macro_tag` répété, `macro_assign`,
/// `macro_status`) ; elles partent en file avec la réponse ; une valeur hors liste ou un champ en double refuse la
/// réponse (422) sans rien écrire ; sans action, rien n'est enregistré.
#[tokio::test]
async fn ac_p1_t12_reply_carries_macro_actions() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let tag: String = sqlx::query_scalar(
        "INSERT INTO tags (slug, label, color) VALUES ('ecran', '{\"fr\":\"Écran\",\"ar\":\"شاشة\",\"en\":\"Screen\"}', '#336699')
         RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    for bad in ["&macro_status=spam", "&macro_assign=me&macro_assign=me", "&macro_tag=pas-un-id", "&macro_autre=1"] {
        let version = form_version(&app, n, &agent).await?;
        let (status, _, _) = post(&app, n, &agent, format!("{}{bad}", form(&version, "Salam")), true).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    }
    assert_eq!(queued(&pool).await?, (0, 0));
    let version = form_version(&app, n, &agent).await?;
    let (status, _, _) = post(&app, n, &agent, form(&version, "Salam"), true).await?;
    assert_eq!(status, StatusCode::OK);
    let version = form_version(&app, n, &agent).await?;
    let with = format!("{}&macro_tag={tag}&macro_assign=me&macro_status=snooze%3A3600", form(&version, "C'est réglé"));
    let (status, _, _) = post(&app, n, &agent, with, true).await?;
    assert_eq!(status, StatusCode::OK);
    let rows: Vec<(Vec<String>, Option<String>, Option<String>)> =
        sqlx::query_as("SELECT tags::text[], assign, status FROM reply_actions").fetch_all(&pool).await?;
    assert_eq!(rows, [(vec![tag], Some("me".to_owned()), Some("snooze:3600".to_owned()))]);
    // Formulaire le plus long permis : confirmation, 5 étiquettes, assignation et statut ; aucune action perdue.
    let mut tags = Vec::new();
    for slug in ["a", "b", "c", "d", "e"] {
        let id: String = sqlx::query_scalar(
            "INSERT INTO tags (slug, label, color) VALUES ($1, '{\"fr\":\"É\",\"ar\":\"ش\",\"en\":\"S\"}', '#336699')
             RETURNING id::text",
        )
        .bind(slug)
        .fetch_one(&pool)
        .await?;
        tags.push(format!("&macro_tag={id}"));
    }
    let version = form_version(&app, n, &agent).await?;
    let full = format!("{}&confirm=1{}&macro_assign=me&macro_status=resolve", form(&version, "Fin"), tags.concat());
    let (status, _, _) = post(&app, n, &agent, full.clone(), true).await?;
    assert_eq!(status, StatusCode::OK);
    let last: Option<String> =
        sqlx::query_scalar("SELECT status FROM reply_actions WHERE cardinality(tags) = 5").fetch_one(&pool).await?;
    assert_eq!(last.as_deref(), Some("resolve"), "le dixième champ est lu");
    // Un champ de plus : formulaire refusé (400, comme tout formulaire mal formé), rien n'est mis en file.
    let before = queued(&pool).await?;
    let version = form_version(&app, n, &agent).await?;
    let over =
        format!("{}&confirm=1{}&macro_assign=me&macro_status=resolve&body=x", form(&version, "Fin"), tags.concat());
    assert_eq!(post(&app, n, &agent, over, true).await?.0, StatusCode::BAD_REQUEST);
    assert_eq!(queued(&pool).await?, before);
    Ok(())
}

/// P1-T9c5 : le délai d'annulation vient de la configuration : la ligne d'outbox part à sa fin et le bouton
/// « Annuler l'envoi » porte ce temps restant.
#[tokio::test]
async fn ac_p1_t9c_cancel_window_from_settings() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_with(&pool, domain::reply::CancelWindow::parse(3)?)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    queued_reply(&app, &agent, n, &pool).await?;
    let not_before: i64 = sqlx::query_scalar("SELECT (extract(epoch FROM not_before) * 1000000)::bigint FROM outbox")
        .fetch_one(&pool)
        .await?;
    assert_eq!(not_before, NOW + 3_000_000);
    assert!(!claim_at(&pool, 2).await?, "pas de départ avant la fin des 3 s");
    assert!(claim_at(&pool, 3).await?, "part à la fin des 3 s");
    Ok(())
}

/// Délai réglé à 3 s : le bouton porte 3 000 ms.
#[tokio::test]
async fn ac_p1_t9c_cancel_button_follows_settings() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_with(&pool, domain::reply::CancelWindow::parse(3)?)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    queued_reply(&app, &agent, n, &pool).await?;
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert!(html.contains(r#"data-hide-after-ms="3000""#), "{html}");
    Ok(())
}

/// Délai réglé à 0 : aucun bouton d'annulation, l'annulation est refusée, la réponse part au premier passage.
#[tokio::test]
async fn ac_p1_t9c_zero_window_no_cancel() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_with(&pool, domain::reply::CancelWindow::parse(0)?)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let message = queued_reply(&app, &agent, n, &pool).await?;
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert!(!html.contains(&format!("/c/WS-{n}/cancel")), "{html}");
    assert_eq!(cancel(&app, n, &agent, &message, true).await?, StatusCode::CONFLICT);
    assert!(claim_at(&pool, 0).await?, "part tout de suite");
    Ok(())
}

/// P1-T21c, P1-T22b : l'annulation de 10 s ne vit pas sous le message mais juste au-dessus du champ, hors de la partie
/// qui défile ; le message garde sa pastille « en file d'envoi ».
#[tokio::test]
async fn ac_p1_t21_cancel_lives_in_bar() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    queued_reply(&app, &agent, n, &pool).await?;
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    let (_, below) = html.split_once("<div class=\"saisie\">").ok_or("zone de saisie absente")?;
    let (bar, _) = below.split_once("role=\"tablist\"").ok_or("champ absent")?;
    assert!(bar.contains(&format!("hx-post=\"/c/WS-{n}/cancel\"")) && bar.contains("data-hide-after-ms"), "{bar}");
    for article in html.split("<article").skip(1) {
        let article = article.split("</article>").next().unwrap_or_default();
        assert!(!article.contains("/cancel"), "plus d'annulation sous le message : {article}");
    }
    Ok(())
}

/// P1-T11c (F-COLLAB-4) : un collègue écrit une réponse sur la même demande (battement `composing` de moins de 30 s) :
/// l'envoi demande une confirmation qui le nomme (409, rien d'écrit), puis part une fois confirmé. Un collègue qui ne
/// fait que consulter ne fait rien confirmer.
#[tokio::test]
async fn ac_p1_t11_send_requires_confirmation_when_colleague_composing() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let me = signed_in(&app, &pool, "moi@example.org", "agent").await?;
    let bilal: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('b@example.org', 'Bilal', 'agent') RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let bilal = domain::AgentId::parse(&bilal)?;
    let now = Timestamp::from_unix_micros(NOW)?;
    let n = conversation(&pool).await?;
    let id: String =
        sqlx::query_scalar("SELECT id::text FROM conversations WHERE number = $1").bind(n).fetch_one(&pool).await?;
    let id = domain::ConversationId::parse(&id)?;
    store::presence::beat(&pool, id, bilal, PresenceKind::Composing, now).await?;
    let version = form_version(&app, n, &me).await?;
    let (status, redirect, body) = post(&app, n, &me, form(&version, "Salam"), true).await?;
    assert_eq!((status, redirect), (StatusCode::CONFLICT, None));
    assert!(body.contains("<bdi>Bilal</bdi> écrit une réponse à cette demande"), "{body}");
    assert_eq!(queued(&pool).await?, (0, 0), "rien n'est écrit avant la confirmation");
    let (status, redirect, _) =
        post(&app, n, &me, format!("{}&{}", form(&version, "Salam"), shown(&body)?), true).await?;
    assert_eq!((status, redirect.is_some()), (StatusCode::OK, true));

    // Page périmée et collègue qui écrit : la collision l'emporte (rien à confirmer sur une page à recharger).
    let stale = version.clone();
    store::presence::beat(&pool, id, bilal, PresenceKind::Composing, now).await?;
    let (status, _, body) = post(&app, n, &me, form(&stale, "Encore"), true).await?;
    assert_eq!((status, body.contains("confirm")), (StatusCode::CONFLICT, false), "{body}");
    store::presence::beat(&pool, id, bilal, PresenceKind::Viewing, now).await?;
    let version = form_version(&app, n, &me).await?;
    let (status, redirect, _) = post(&app, n, &me, form(&version, "Et la suite"), true).await?;
    assert_eq!((status, redirect.is_some()), (StatusCode::OK, true), "un collègue qui consulte ne gêne pas l'envoi");
    Ok(())
}

/// Valeur attendue de `HX-Location` : la page `path` relue et fusionnée dans `#main`, adresse remplacée.
fn refresh_of(path: &str) -> serde_json::Value {
    serde_json::json!({ "path": path, "target": "#main", "select": "#main", "swap": "outerMorph", "replace": path })
}

/// POST de `route` tel que l'envoie htmx depuis `from`, corps `body` ; renvoie le code et les en-têtes.
async fn raw_post(
    app: &Router,
    who: &Agent,
    (n, route): (i64, &str),
    from: &str,
    body: String,
) -> R<(StatusCode, axum::http::HeaderMap)> {
    let req = Request::post(format!("/c/WS-{n}/{route}"))
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
        .header("HX-CSRF", &who.token)
        .header("HX-Current-URL", from)
        .body(Body::from(body))?;
    let res = app.clone().oneshot(req).await?;
    Ok((res.status(), res.headers().clone()))
}

fn location_of(headers: &axum::http::HeaderMap) -> R<serde_json::Value> {
    Ok(serde_json::from_slice(headers.get("hx-location").ok_or("HX-Location absent")?.as_bytes())?)
}

/// P1-T20 (envoi sans rechargement) : une réponse acceptée relit la page sans la recharger (`HX-Location` fusionné
/// dans `#main`, vue gardée) ; jamais de `HX-Redirect`, qui rechargerait la page et ferait perdre au champ sa place.
#[tokio::test]
async fn ac_p1_t20_reply_sent_without_reload() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let version = form_version(&app, n, &agent).await?;
    let from = format!("{ORIGIN}/c/WS-{n}?view=mine");
    let (status, headers) = raw_post(&app, &agent, (n, "reply"), &from, form(&version, "Salam")).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get("hx-redirect").is_none(), "rechargement complet");
    assert_eq!(location_of(&headers)?, refresh_of(&format!("/c/WS-{n}?view=mine")));
    assert_eq!(queued(&pool).await?, (1, 1));
    Ok(())
}

/// P1-T20 : « Annuler l'envoi » relit la page sans la recharger, vue gardée.
#[tokio::test]
async fn ac_p1_t20_cancel_without_reload() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let message = queued_reply(&app, &agent, n, &pool).await?;
    let from = format!("{ORIGIN}/c/WS-{n}?view=pending");
    let (status, headers) = raw_post(&app, &agent, (n, "cancel"), &from, format!("message={message}")).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get("hx-redirect").is_none(), "rechargement complet");
    assert_eq!(location_of(&headers)?, refresh_of(&format!("/c/WS-{n}?view=pending")));
    Ok(())
}

/// P1-T20 : le renvoi (résultat inconnu) relit lui aussi la page sans la recharger, vue gardée.
#[tokio::test]
async fn ac_p1_t20_resend_without_reload() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let message = unknown_reply(&pool, &app, &agent, n).await?;
    let from = format!("{ORIGIN}/c/WS-{n}?view=pending");
    let (status, headers) = raw_post(&app, &agent, (n, "resend"), &from, format!("message={message}")).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get("hx-redirect").is_none(), "rechargement complet");
    assert_eq!(location_of(&headers)?, refresh_of(&format!("/c/WS-{n}?view=pending")));
    Ok(())
}

/// P3-T3b : la personne a dit « ce n'est pas moi ». L'agent qui ouvre la demande le lit, même sortie des indésirables ou
/// close ; plus une fois l'adresse prouvée.
#[tokio::test]
async fn ac_p3_t3_agent_reads_why_a_request_was_disowned() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    for (change, told) in [
        ("status = 'spam', status_by_kind = 'system'", false),
        ("disowned_at = now()", true),
        ("status = 'open', status_by_kind = NULL", true),
        ("status = 'closed'", true),
        (
            "confirmed_email = (SELECT email FROM contact_emails WHERE contact_id = conversations.contact_id LIMIT 1)",
            false,
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE conversations SET {change}"))).execute(&pool).await?;
        let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
        assert_eq!(html.contains(r#"<p class="thread-note" id="disowned">La personne qui a reçu"#), told, "{change}");
    }
    Ok(())
}

/// P1-T22r : un échec dit pourquoi et quoi faire ; une réponse partie, en file ou au résultat inconnu n'en dit rien.
#[tokio::test]
async fn ac_p1_t22_failed_reply_says_why_and_what_next() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    unknown_reply(&pool, &app, &agent, n).await?;
    for (delivery, error, said) in [
        ("failed", Some("smtp_permanent:550"), "ou l&#39;adresse d&#39;envoi de l&#39;équipe n&#39;est pas acceptée"),
        ("failed", Some("smtp_permanent:554"), "prévenez un administrateur"),
        ("failed", Some("smtp_permanent"), "Vérifiez l&#39;adresse avant"),
        ("failed", Some("no_recipient"), "aucune adresse email utilisable"),
        ("failed", Some("attachment_missing"), "un fichier joint n&#39;a pas pu être relu"),
        ("failed", Some("smtp_transient:451"), "ne répond pas, ou refuse"),
        ("failed", Some("network"), "ne répond pas, ou refuse"),
        ("failed", Some("tls"), "ne répond pas, ou refuse"),
        ("failed", Some("compose_failed"), "pas pu être préparé"),
        ("failed", None, "pas pu être préparé"),
        ("failed", Some("unknown_result"), ""),
        ("queued", Some("network"), ""),
        ("sent", None, ""),
    ] {
        sqlx::query("UPDATE messages SET delivery = $1::message_delivery").bind(delivery).execute(&pool).await?;
        sqlx::query("UPDATE outbox SET send_error = $1").bind(error).execute(&pool).await?;
        let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
        let why = html.split(r#"<p class="echec""#).nth(1).and_then(|rest| rest.split("</p>").next());
        assert_eq!(why.is_some(), !said.is_empty(), "{delivery} {error:?}");
        assert!(why.unwrap_or_default().contains(said), "{delivery} {error:?} : {why:?}");
    }
    Ok(())
}
