//! P1-T10 : note interne écrite depuis la page d'une demande, lue par l'équipe seulement (SPEC F-COLLAB-2,
//! AC-MAIL-OUT-3). Données inventées, domaines example.*.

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

/// Destination d'une réponse acceptée : `HX-Redirect` (autre page), ou la page relue sans rechargement (`HX-Location`,
/// P1-T20c).
fn destination(headers: &header::HeaderMap) -> Option<String> {
    if let Some(to) = headers.get("hx-redirect") {
        return to.to_str().ok().map(str::to_owned);
    }
    let location: serde_json::Value = serde_json::from_slice(headers.get("hx-location")?.as_bytes()).ok()?;
    location.get("path")?.as_str().map(str::to_owned)
}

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

/// POST du formulaire tel que l'envoie htmx (`application/x-www-form-urlencoded`), avec ou sans jeton CSRF.
async fn post(
    app: &Router,
    n: i64,
    route: &str,
    who: &Agent,
    form: String,
    csrf: bool,
) -> R<(StatusCode, Option<String>, String)> {
    let mut req = Request::post(format!("/c/WS-{n}/{route}"))
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8");
    if csrf {
        req = req.header("HX-CSRF", &who.token);
    }
    let res = app.clone().oneshot(req.body(Body::from(form))?).await?;
    let status = res.status();
    let redirect = destination(res.headers());
    Ok((status, redirect, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

fn note(text: &str) -> String {
    url::form_urlencoded::Serializer::new(String::new()).append_pair("body", text).finish()
}

/// Message reçu du contact, pour que la file et la recherche aient un texte à montrer.
async fn inbound(pool: &PgPool, n: i64, text: &str) -> R<()> {
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
         SELECT id, 'inbound', contact_id, $2 FROM conversations WHERE number = $1",
    )
    .bind(n)
    .bind(text)
    .execute(pool)
    .await?;
    Ok(())
}

/// Un agent écrit une note : elle s'ajoute au fil, marquée « Note interne », avec son auteur et la mise en forme
/// limitée (gras) ; rien ne part (aucune ligne d'outbox) et la page se recharge sur la demande.
#[tokio::test]
async fn ac_p1_t10_note_posted_and_shown_apart() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    inbound(&pool, n, "Salam").await?;
    let (_, page) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert!(page.contains(r#"id="note-body""#), "champ de note absent");
    let version = page.split(r#"name="version" value=""#).nth(1).and_then(|v| v.split('"').next()).ok_or("version")?;
    let reply = format!("version={version}&body=Wa+alaykum+salam");
    assert!(page.contains(r#"id="palette-action-note""#), "commande de la palette absente");
    let (status, redirect, _) =
        post(&app, n, "note", &agent, note("Vu au téléphone : **ne pas** relancer <b>x</b>"), true).await?;
    assert_eq!((status, redirect.as_deref()), (StatusCode::OK, Some(format!("/c/WS-{n}").as_str())));
    let (_, page) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    let article = page.split(r#"<article class="message note"#).nth(1).ok_or("note absente du fil")?;
    let article = article.split("</article>").next().ok_or("note mal fermée")?;
    assert!(article.contains("Note interne"), "{article}");
    assert!(article.contains("<bdi>Aïcha</bdi>"), "{article}");
    assert!(article.contains("<strong>ne pas</strong> relancer &#60;b&#62;x&#60;/b&#62;"), "{article}");
    let outbox: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox").fetch_one(&pool).await?;
    assert_eq!(outbox, 0);
    // Une réponse préparée avant la note est refusée comme périmée (F-COLLAB-4) : l'agent relit la note avant d'envoyer.
    let (status, _, _) = post(&app, n, "reply", &agent, reply, true).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    Ok(())
}

/// Refus : un lecteur (403, sans champ de note), sans jeton CSRF (403), texte vide ou trop long (422, rien d'écrit),
/// champ en trop ou absent (400), demande inconnue (404).
#[tokio::test]
async fn ac_p1_t10_note_refusals() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let n = conversation(&pool).await?;
    let (_, page) = get(&app, &format!("/c/WS-{n}"), &viewer).await?;
    assert!(!page.contains(r#"id="note-body""#) && !page.contains("palette-action-note"));
    assert_eq!(post(&app, n, "note", &viewer, note("Note"), true).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(post(&app, n, "note", &agent, note("Note"), false).await?.0, StatusCode::FORBIDDEN);
    let (status, _, text) = post(&app, n, "note", &agent, note(" \n "), true).await?;
    assert_eq!((status, text.as_str()), (StatusCode::UNPROCESSABLE_ENTITY, "La note est vide."));
    let long = "a".repeat(domain::limits::NOTE_MAX_CHARS + 1);
    let (status, _, text) = post(&app, n, "note", &agent, note(&long), true).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}");
    for form in [format!("{}&body=b", note("a")), format!("{}&version=1", note("a")), "text=a".into(), String::new()] {
        assert_eq!(post(&app, n, "note", &agent, form, true).await?.0, StatusCode::BAD_REQUEST);
    }
    assert_eq!(post(&app, n + 1, "note", &agent, note("Note"), true).await?.0, StatusCode::NOT_FOUND);
    let messages: i64 = sqlx::query_scalar("SELECT count(*) FROM messages").fetch_one(&pool).await?;
    assert_eq!(messages, 0);
    Ok(())
}

/// Une note n'apparaît jamais là où le contact ou un aperçu de la file pourrait la lire : ni l'aperçu de la file, ni la
/// recherche. (La page de suivi du contact, F-WIDGET-5, viendra avec P3 : son test portera le même nom de tâche.)
#[tokio::test]
async fn ac_p1_t10_note_absent_from_contact_views() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    inbound(&pool, n, "Bonjour, mon écran reste noir.").await?;
    assert_eq!(post(&app, n, "note", &agent, note("Mot-de-passe-zebre"), true).await?.0, StatusCode::OK);
    let (_, inbox) = get(&app, "/inbox?view=unassigned", &agent).await?;
    assert!(inbox.contains("mon écran reste noir"), "l'aperçu montre le message reçu");
    assert!(!inbox.contains("zebre"), "la note ne doit pas servir d'aperçu");
    let (_, found) = get(&app, "/search?q=zebre&period=all", &agent).await?;
    assert!(!found.contains(&format!("WS-{n}")), "la recherche ne lit pas les notes");
    let (_, found) = get(&app, "/search?q=noir&period=all", &agent).await?;
    assert!(found.contains(&format!("WS-{n}")), "la recherche trouve le message reçu");
    Ok(())
}

/// P1-T10b : un collègue nommé `@nom` (casse libre) est gardé avec la note et affiché sous elle (« Pour : ») ; l'auteur
/// qui se nomme lui-même, un nom inconnu ou un lecteur ne le sont pas.
#[tokio::test]
async fn ac_p1_t10_note_mentions_shown() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    sqlx::query(
        "INSERT INTO agents (email, display_name, role) VALUES ('y@example.org', 'Youssef', 'agent'),
                                                                ('v@example.org', 'Victor', 'viewer')",
    )
    .execute(&pool)
    .await?;
    let n = conversation(&pool).await?;
    let text = "Merci @youssef ; @Aïcha, @Victor et @Personne ne sont pas notifiés.";
    assert_eq!(post(&app, n, "note", &agent, note(text), true).await?.0, StatusCode::OK);
    let named: Vec<String> = sqlx::query_scalar(
        "SELECT a.display_name FROM note_mentions m JOIN agents a ON a.id = m.agent_id ORDER BY a.display_name",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(named, ["Youssef"]);
    let (_, page) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert!(page.contains(r#"<p class="note-pour">Pour : <bdi>Youssef</bdi></p>"#), "{page}");
    // La liste de choix propose les collègues, jamais soi-même ni un lecteur.
    assert!(page.contains(r#"<option value="Youssef">"#), "{page}");
    assert!(!page.contains(r#"<option value="Aïcha">"#) && !page.contains(r#"<option value="Victor">"#), "{page}");
    // Un nom porteur d'un caractère de contrôle est reconnu sous la forme que la page montre (et insère).
    sqlx::query(r"INSERT INTO agents (email, display_name, role) VALUES ('s@example.org', E'Sami\u202eK', 'agent')")
        .execute(&pool)
        .await?;
    let (_, page) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    let shown = page.split(r#"<option value=""#).find(|o| o.starts_with("Sami")).and_then(|o| o.split('"').next());
    let shown = shown.ok_or("Sami absent de la liste")?.to_string();
    assert_eq!(post(&app, n, "note", &agent, note(&format!("Vu avec @{shown}")), true).await?.0, StatusCode::OK);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM note_mentions m JOIN agents a ON a.id = m.agent_id WHERE a.email = 's@example.org'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(count, 1);
    Ok(())
}

/// P1-T10c : la personne nommée voit la demande dans sa vue « Mentions », avec le nombre de mentions non lues et une
/// marque sur la ligne ; l'auteur qui rouvre la demande ne la marque pas lue pour elle ; l'ouvrir elle-même la marque
/// lue (le compteur disparaît, la ligne reste, sans la marque).
#[tokio::test]
async fn ac_p1_t10_mention_notified_in_tool() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let author = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let named = signed_in(&app, &pool, "y@example.org", "agent").await?;
    sqlx::query("UPDATE agents SET display_name = 'Youssef' WHERE email = 'y@example.org'").execute(&pool).await?;
    let n = conversation(&pool).await?;
    let (_, inbox) = get(&app, "/inbox", &named).await?;
    assert!(inbox.contains(r##"#view-mentions"/></svg>Mentions</a>"##), "vue sans compteur : {inbox}");
    assert_eq!(post(&app, n, "note", &author, note("@Youssef tu peux voir ?"), true).await?.0, StatusCode::OK);
    let (_, author_inbox) = get(&app, "/inbox?view=mentions", &author).await?;
    assert!(!author_inbox.contains(&format!("/c/WS-{n}?")), "l'auteur n'est pas nommé : {author_inbox}");
    assert_eq!(get(&app, &format!("/c/WS-{n}"), &author).await?.0, StatusCode::OK);
    let (_, list) = get(&app, "/inbox?view=mentions", &named).await?;
    assert!(
        list.contains(r##"#view-mentions"/></svg>Mentions <span class="count">1</span></a>"##),
        "compteur des mentions non lues : {list}"
    );
    assert!(list.contains(&format!("/c/WS-{n}?view=mentions")), "{list}");
    assert!(list.contains("mark-mention"), "marque de la ligne : {list}");
    assert_eq!(get(&app, &format!("/c/WS-{n}?view=mentions"), &named).await?.0, StatusCode::OK);
    let (_, list) = get(&app, "/inbox?view=mentions", &named).await?;
    assert!(list.contains(r##"#view-mentions"/></svg>Mentions</a>"##), "mention lue : plus de compteur : {list}");
    assert!(list.contains(&format!("/c/WS-{n}?view=mentions")) && !list.contains("mark-mention"), "{list}");
    Ok(())
}

/// P1-T20c : une note ajoutée relit la page sans la recharger (`HX-Location` fusionné dans `#main`, vue gardée) : le
/// brouillon de réponse en cours reste dans son champ. Jamais de `HX-Redirect`.
#[tokio::test]
async fn ac_p1_t20_note_added_without_reload() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let req = Request::post(format!("/c/WS-{n}/note"))
        .header(header::COOKIE, &agent.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
        .header("HX-CSRF", &agent.token)
        .header("HX-Current-URL", format!("{ORIGIN}/c/WS-{n}?view=mine"))
        .body(Body::from(note("Rappelé ce matin")))?;
    let res = app.clone().oneshot(req).await?;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers().get("hx-redirect").is_none(), "rechargement complet");
    let location: serde_json::Value =
        serde_json::from_slice(res.headers().get("hx-location").ok_or("HX-Location")?.as_bytes())?;
    let path = format!("/c/WS-{n}?view=mine");
    let expected = serde_json::json!({
        "path": path, "target": "#main", "select": "#main", "swap": "outerMorph", "replace": path,
    });
    assert_eq!(location, expected);
    Ok(())
}

/// Audit du 22 déc. 2026 (E4) : une relecture de fond (`X-Waqf-Background` : temps réel, pastille d'envoi) ne marque
/// pas une mention lue, l'agent n'a peut-être rien vu ; ouvrir la demande, si. La pastille d'envoi porte l'en-tête.
#[tokio::test]
async fn ac_p1_t10_background_read_keeps_mention_unread() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let author = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let named = signed_in(&app, &pool, "y@example.org", "agent").await?;
    sqlx::query("UPDATE agents SET display_name = 'Youssef' WHERE email = 'y@example.org'").execute(&pool).await?;
    let n = conversation(&pool).await?;
    assert_eq!(post(&app, n, "note", &author, note("@Youssef tu peux voir ?"), true).await?.0, StatusCode::OK);
    let uri = format!("/c/WS-{n}");
    let req = Request::get(&uri).header(header::COOKIE, &named.cookies).header("X-Waqf-Background", "1");
    assert_eq!(app.clone().oneshot(req.body(Body::empty())?).await?.status(), StatusCode::OK);
    let count = r#"Mentions <span class="count">1</span></a>"#;
    let (_, list) = get(&app, "/inbox", &named).await?;
    assert!(list.contains(count), "toujours non lue : {list}");
    assert_eq!(get(&app, &uri, &named).await?.0, StatusCode::OK);
    let (_, list) = get(&app, "/inbox", &named).await?;
    assert!(!list.contains(count), "lue en ouvrant la demande : {list}");
    let page = include_str!("../templates/message.html");
    let badge =
        page.split(r##"hx-select="#delivery-"##).nth(1).and_then(|s| s.split('>').next()).ok_or("pas de pastille")?;
    assert!(badge.contains(r#"hx-headers='{"X-Waqf-Background":"1"}'"#), "{badge}");
    Ok(())
}

/// Droit retiré pendant l'envoi : 403, rien d'écrit. Demande tenue par une fusion ou un effacement : 409 et un mot qui le dit.
#[tokio::test]
async fn ac_p2_t39_note_refused_when_the_right_is_lost() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let mut held = pool.begin().await?;
    sqlx::query("SELECT 1 FROM conversations FOR UPDATE").execute(&mut *held).await?;
    let (status, _, text) = post(&app, n, "note", &agent, note("Note"), true).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(text.starts_with("Note pas enregistrée"), "{text}");
    held.rollback().await?;
    let mut removal = pool.begin().await?;
    sqlx::query("UPDATE agents SET role = 'viewer'").execute(&mut *removal).await?;
    let (sent, committed) = tokio::join!(post(&app, n, "note", &agent, note("Note"), true), release(&pool, removal));
    committed?;
    assert_eq!(sent?.0, StatusCode::FORBIDDEN);
    let messages: i64 = sqlx::query_scalar("SELECT count(*) FROM messages").fetch_one(&pool).await?;
    assert_eq!(messages, 0);
    // Une panne n'est pas une attente.
    sqlx::query("UPDATE agents SET role = 'agent'").execute(&pool).await?;
    sqlx::query("ALTER TABLE note_mentions RENAME TO note_mentions_x").execute(&pool).await?;
    let (status, ..) = post(&app, n, "note", &agent, note("Note"), true).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}

/// Valide `removal` quand le geste l'attend, et pas avant : la base montre l'attente.
async fn release(pool: &PgPool, removal: sqlx::Transaction<'static, sqlx::Postgres>) -> R<()> {
    testkit::db::wait_for_locks(pool, 1).await?;
    Ok(removal.commit().await?)
}
