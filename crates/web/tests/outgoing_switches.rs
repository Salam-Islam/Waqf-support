//! P2-T37b : page `/admin/sending`, ce que l'outil envoie par email, réglé à l'écran. Données inventées, domaines example.*.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use data_encoding::BASE64URL_NOPAD;
use domain::Timestamp;
use domain::outgoing::{Ground, Lock, Outgoing, Sending};
use domain::proof_of_work::Difficulty;
use domain::service_settings::ServiceSettings;
use sqlx::PgPool;
use store::service_settings::Live;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{CsrfKey, FormGround, IpHashKey, Options, PublicOrigin, Settings, Shared};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
/// 2026-12-01 12:26:40 UTC.
const NOW: i64 = 1_796_128_000_000_000;
const PAGE: &str = "/admin/sending";
const NOTHING: Outgoing = Outgoing { sending: Sending::Off, canary: false };

struct Quiet;

impl domain::ports::TaskHealth for Quiet {
    fn stalled(&self, _: Timestamp) -> Vec<&'static str> {
        Vec::new()
    }
}

/// L'application, et les réglages que ses tâches de fond liraient.
fn app(pool: &PgPool, start: Outgoing, lock: Option<Lock>, origin: &str) -> R<(Router, Live)> {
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
    let live = Live::new(ServiceSettings::default()).with_ground(Ground { start, lock, origin: origin.to_owned() });
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    let shared = Shared { service: Some(live.clone()), ..Shared::default() };
    let form_ground = Some(FormGround { difficulty: Difficulty::default(), privacy: None });
    let options = Options { form_ground, ..Options::default() };
    Ok((web::router_with_tasks(settings, pool.clone(), clock, Arc::new(Quiet), shared, options)?, live))
}

async fn account(pool: &PgPool, role: &str, seed: u8) -> R<String> {
    sqlx::query(
        "WITH a AS (INSERT INTO agents (email, display_name, role, created_at)
                    VALUES ($3 || '@example.org', $3, $3::agent_role, '2026-01-01') RETURNING id)
         INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, kind)
         SELECT sha256($1), id, t, t, t + interval '15 minutes', 'full' FROM a, to_timestamp($2 / 1000000) AS t",
    )
    .bind([seed; 32].as_slice())
    .bind(NOW)
    .bind(role)
    .execute(pool)
    .await?;
    Ok(format!("__Host-sid={}", BASE64URL_NOPAD.encode(&[seed; 32])))
}

async fn get(app: &Router, path: &str, cookie: &str) -> R<(StatusCode, String, String)> {
    let request = Request::get(path).header("x-waqf-client-ip", "192.0.2.7").header(header::COOKIE, cookie);
    let (parts, body) = app.clone().oneshot(request.body(Body::empty())?).await?.into_parts();
    let set = parts.headers.get(header::SET_COOKIE).map_or(Ok(""), |cookie| cookie.to_str())?.to_owned();
    Ok((parts.status, set, String::from_utf8(to_bytes(body, 1 << 20).await?.to_vec())?))
}

/// Enregistre `sending` ; `canary` : la case est cochée.
async fn save(
    app: &Router,
    who: &str,
    version: impl std::fmt::Display,
    sending: &str,
    canary: bool,
) -> R<(StatusCode, String)> {
    let (_, set, html) = get(app, "/login", who).await?;
    let cookie = set.split(';').next().ok_or("pas de cookie")?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let csrf = after.split('"').next().ok_or("jeton mal formé")?;
    let canary = if canary { "&canary=1" } else { "" };
    let request = Request::post(PAGE)
        .header("x-waqf-client-ip", "192.0.2.7")
        .header(header::COOKIE, format!("{cookie}; {who}"))
        .header("HX-CSRF", csrf)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(format!("version={version}&sending={sending}{canary}")))?;
    let (parts, body) = app.clone().oneshot(request).await?.into_parts();
    let (status, html) = (parts.status, String::from_utf8(to_bytes(body, 1 << 20).await?.to_vec())?);
    // Un refus se dit comme une erreur, un enregistrement comme une bonne nouvelle.
    let refused = [StatusCode::FORBIDDEN, StatusCode::CONFLICT, StatusCode::UNPROCESSABLE_ENTITY].contains(&status);
    assert_eq!(html.contains(r#"role="alert" id="erreur-envoi""#), refused, "{status} : {html}");
    assert_eq!(html.contains(r#"role="status" class="fait""#), status == StatusCode::OK, "{status} : {html}");
    Ok((status, html))
}

async fn mailbox(pool: &PgPool, address: &str, known: bool) -> R {
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, plus_addressing,
                                enabled, sent_copy, sent_folder, authserv_id)
         VALUES ($1, 'reply.example.org', 'imap.example.org', 993, 'smtp.example.org', 587, 'mailbox-a', true, true, 'server',
                 CASE WHEN $2 THEN 'Sent' END, CASE WHEN $2 THEN 'mx.example.org' END)",
    )
    .bind(address)
    .bind(known)
    .execute(pool)
    .await?;
    Ok(())
}

const fn on(sending: Sending, canary: bool) -> Outgoing {
    Outgoing { sending, canary }
}

/// Un enregistrement vaut tout de suite pour les tâches, dans les deux sens, et il est au journal.
#[tokio::test]
async fn ac_p2_t37_sending_switch_applies_without_restart() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, live) = app(&pool, NOTHING, None, ORIGIN)?;
    let owner = account(&pool, "owner", 1).await?;
    assert_eq!(live.outgoing(), NOTHING);
    for (version, sending, canary, now) in [
        (0, "replies", false, on(Sending::Replies, false)),
        (1, "replies_acks", true, on(Sending::RepliesAndAcks, true)),
        (2, "off", false, NOTHING),
    ] {
        // Une version illisible n'est jamais celle de la base.
        assert_eq!(save(&app, &owner, "illisible", sending, canary).await?.0, StatusCode::CONFLICT);
        let (status, html) = save(&app, &owner, version, sending, canary).await?;
        assert!(status == StatusCode::OK && html.contains("Réglages enregistrés."), "{sending} : {html}");
        assert_eq!(live.outgoing(), now, "{sending}");
        assert!(html.contains(&format!(r#"value="{sending}" checked"#)), "{html}");
    }
    let (_, html) = save(&app, &owner, 3, "off", false).await?;
    assert!(html.contains("Aucun changement"), "{html}");
    assert_eq!(save(&app, &owner, 1, "replies", false).await?.0, StatusCode::CONFLICT);
    assert_eq!(save(&app, &owner, 3, "tout", false).await?.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(live.outgoing(), NOTHING);
    let journal: Vec<String> = sqlx::query_scalar(
        "SELECT concat_ws(' ', details->>'setting', details->>'from', details->>'to') FROM audit.audit_log
         WHERE action = 'settings.changed' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        journal,
        [
            "mail_sending off replies",
            "mail_sending replies replies_acks",
            "mail_canary off on",
            "mail_sending replies_acks off",
            "mail_canary on off"
        ]
    );
    Ok(())
}

/// Le fichier vaut jusqu'au premier enregistrement, même à valeur égale ; ensuite, plus jamais.
#[tokio::test]
async fn ac_p2_t37_sending_file_value_kept_until_first_save() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let owner = account(&pool, "owner", 1).await?;
    let start = on(Sending::RepliesAndAcks, true);
    let (first, live) = app(&pool, start, None, ORIGIN)?;
    let html = get(&first, PAGE, &owner).await?.2;
    assert!(html.contains(r#"value="replies_acks" checked"#), "{html}");
    assert!(html.contains(r#"name="canary" value="1" checked"#), "{html}");
    assert_eq!(live.outgoing(), start);
    assert_eq!(save(&first, &owner, 0, "replies_acks", true).await?.0, StatusCode::OK);
    let (_, restarted) = app(&pool, NOTHING, None, ORIGIN)?;
    restarted.reload(&pool).await?;
    assert_eq!(restarted.outgoing(), start);
    Ok(())
}

/// Une base copiée sur une autre installation n'écrit à personne avant qu'un propriétaire le confirme.
#[tokio::test]
async fn ac_p2_t37_copied_database_waits_for_the_owner() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (owner, admin) = (account(&pool, "owner", 1).await?, account(&pool, "admin", 2).await?);
    let (here, _) = app(&pool, NOTHING, None, ORIGIN)?;
    assert_eq!(save(&here, &owner, 0, "replies", true).await?.0, StatusCode::OK);
    let (there, live) = app(&pool, on(Sending::Replies, true), None, "https://copie.example.org")?;
    let html = get(&there, PAGE, &owner).await?.2;
    assert_eq!(live.outgoing(), NOTHING);
    assert!(
        html.contains("à une autre adresse de l'outil") || html.contains("à une autre adresse de l&#39;outil"),
        "{html}"
    );
    assert!(html.contains(r#"value="replies" checked"#), "{html}");
    let (locked, _) = app(&pool, NOTHING, Some(Lock::Server), "https://copie.example.org")?;
    let html = get(&locked, PAGE, &owner).await?.2;
    assert!(html.contains(r#"value="off" checked"#), "sous un verrou, la page montre ce qui part : {html}");
    for sending in ["replies", "off"] {
        assert_eq!(save(&there, &admin, 1, sending, false).await?.0, StatusCode::FORBIDDEN, "{sending}");
    }
    let hub = get(&there, "/admin", &owner).await?.2;
    assert!(hub.contains("À confirmer : une autre adresse"), "{hub}");
    assert!(!live.serves_team(), "les annonces à l'équipe attendent aussi");
    assert_eq!(live.outgoing(), NOTHING);
    assert_eq!(save(&there, &owner, 1, "replies", true).await?.0, StatusCode::OK);
    assert_eq!(live.outgoing(), on(Sending::Replies, true));
    assert_eq!(save(&there, &owner, 2, "off", true).await?.0, StatusCode::OK);
    let hub = get(&there, "/admin", &owner).await?.2;
    assert!(!hub.contains("À confirmer : une autre adresse"), "éteint ici, plus rien à confirmer : {hub}");
    Ok(())
}

/// Envoyer plus est au propriétaire ; envoyer moins, à un administrateur ; un verrou du serveur ne se lève pas ici.
#[tokio::test]
async fn ac_p2_t37_only_the_owner_sends_more() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (open, live) = app(&pool, NOTHING, None, ORIGIN)?;
    let (owner, admin) = (account(&pool, "owner", 1).await?, account(&pool, "admin", 2).await?);
    let agent = account(&pool, "agent", 3).await?;
    assert_eq!(get(&open, PAGE, &agent).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(save(&open, &agent, 0, "off", false).await?.0, StatusCode::NOT_FOUND);
    let html = get(&open, PAGE, &admin).await?.2;
    assert!(
        html.contains(r#"value="replies" disabled"#) && html.contains(r#"name="canary" value="1" disabled"#),
        "{html}"
    );
    for (sending, canary) in [("replies", false), ("off", true)] {
        let (status, html) = save(&open, &admin, 0, sending, canary).await?;
        assert!(status == StatusCode::FORBIDDEN && html.contains("Seul un propriétaire"), "{html}");
    }
    assert_eq!(save(&open, &owner, 0, "replies_acks", true).await?.0, StatusCode::OK);
    assert_eq!(save(&open, &admin, 1, "replies", false).await?.0, StatusCode::OK);
    assert_eq!(live.outgoing(), on(Sending::Replies, false));

    for (lock, message) in [
        (Lock::Server, "éteint sur le serveur"),
        (Lock::Secrets, "mots de passe des boîtes"),
        (Lock::ReplyKey, "reply_key"),
    ] {
        let (locked, live) = app(&pool, NOTHING, Some(lock), ORIGIN)?;
        let html = get(&locked, PAGE, &owner).await?.2;
        assert!(html.contains(message) && html.contains(r#"value="off" checked"#), "{html}");
        assert_eq!(save(&locked, &owner, 2, "replies", false).await?.0, StatusCode::UNPROCESSABLE_ENTITY, "{lock:?}");
        assert_eq!(live.outgoing(), NOTHING);
    }
    // Sous un verrou, régler le canari garde ce qui était choisi pour les personnes : rien à refaire une fois le verrou levé.
    let (locked, live) = app(&pool, NOTHING, Some(Lock::Server), ORIGIN)?;
    assert_eq!(save(&locked, &owner, 2, "off", true).await?.0, StatusCode::OK);
    assert_eq!(live.outgoing(), on(Sending::Off, true));
    let (_, unlocked) = app(&pool, NOTHING, None, ORIGIN)?;
    unlocked.reload(&pool).await?;
    assert_eq!(unlocked.outgoing(), on(Sending::Replies, true));
    Ok(())
}

/// Avant d'allumer, la page dit combien d'emails partiraient et nomme ce qui manque ; sans accusés, le formulaire est fermé.
#[tokio::test]
async fn ac_p2_t37_page_tells_what_leaves_and_what_is_missing() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, _) = app(&pool, NOTHING, None, ORIGIN)?;
    let owner = account(&pool, "owner", 1).await?;
    mailbox(&pool, "complete@example.org", true).await?;
    mailbox(&pool, "aide@example.org", false).await?;
    let html = get(&app, PAGE, &owner).await?.2;
    assert!(html.contains("Aucun email en attente."), "{html}");
    assert!(html.contains("aide@example.org") && !html.contains("complete@example.org"), "{html}");
    assert!(
        html.contains("Serveur qui vérifie les expéditeurs") && html.contains("Dossier des emails envoyés"),
        "{html}"
    );
    assert!(!html.contains("authserv_id") && html.contains(r#"href="/admin/mailboxes""#), "{html}");
    sqlx::query(
        "WITH k AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
              c AS (INSERT INTO conversations (subject, contact_id, mailbox_id, channel, status, status_since)
                    SELECT 'Écran', k.id, b.id, 'email', 'open', now() FROM k, mailboxes b WHERE b.address = 'aide@example.org' RETURNING id),
              m AS (INSERT INTO messages (conversation_id, kind, body_text, author_agent_id, delivery)
                    SELECT c.id, 'public_reply', 'Bonjour', a.id, 'queued' FROM c, agents a RETURNING id)
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, created_at)
         SELECT 'send_email', 'send_email:' || id, '{}', id, now() FROM m",
    )
    .execute(&pool)
    .await?;
    let html = get(&app, PAGE, &owner).await?.2;
    assert!(html.contains("1 réponse en attente : elle part dès que"), "{html}");
    // Une boîte coupée, encore en service pour l'envoi, enverrait : elle compte. Une annonce aussi, tant que rien n'est réglé.
    sqlx::query("UPDATE mailboxes SET enabled = false").execute(&pool).await?;
    sqlx::query("INSERT INTO outbox (kind, idempotency_key, payload, created_at) VALUES ('notify_agent', 'n:1', '{}', $1::timestamptz)")
        .bind("2026-12-01T12:00:00Z")
        .execute(&pool)
        .await?;
    let html = get(&app, PAGE, &owner).await?.2;
    assert!(html.contains("1 réponse en attente") && html.contains("Au plus 1 annonce"), "{html}");
    sqlx::query("UPDATE mailboxes SET enabled = true").execute(&pool).await?;
    let html = save(&app, &owner, 0, "replies", false).await?.1;
    assert!(!html.contains(r#"id="attente""#), "{html}");
    let closed = get(&app, "/admin/public", &owner).await?.2;
    assert!(closed.contains("les accusés de réception sont éteints"), "{closed}");
    save(&app, &owner, 1, "replies_acks", false).await?;
    let ready = get(&app, "/admin/public", &owner).await?.2;
    assert!(!ready.contains("les accusés de réception sont éteints"), "{ready}");
    Ok(())
}

/// Chaque choix que la page ferme : ce qui enverrait plus, sans le droit de le faire, ou malgré le serveur.
#[tokio::test]
async fn ac_p2_t37_page_closes_only_what_would_send_more() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (owner, admin) = (account(&pool, "owner", 1).await?, account(&pool, "admin", 2).await?);
    let (off, replies) = (on(Sending::Off, false), on(Sending::Replies, true));
    for (who, start, lock, closed) in [
        (&owner, off, None, ""),
        (&admin, off, None, "replies replies_acks 1"),
        (&admin, replies, None, "replies_acks"),
        (&owner, replies, Some(Lock::Server), "replies replies_acks"),
        (&owner, replies, Some(Lock::Secrets), "replies replies_acks 1"),
    ] {
        let html = get(&app(&pool, start, lock, "https://a.example.org")?.0, PAGE, who).await?.2;
        let inputs =
            html.split("<input ").filter(|input| input.split('>').next().is_some_and(|tag| tag.contains(" disabled")));
        let values: Vec<_> = inputs.filter_map(|input| input.split(r#"value=""#).nth(1)?.split('"').next()).collect();
        assert_eq!(values.join(" "), closed, "{start:?} {lock:?} : {html}");
    }
    Ok(())
}

/// P1-T27 : l'accueil des réglages dit qu'aucun accusé ne part seulement si une boîte en service n'en envoie pas.
#[tokio::test]
async fn ac_p1_t27_home_tells_when_no_receipt_leaves() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, _) = app(&pool, on(Sending::RepliesAndAcks, false), None, ORIGIN)?;
    let owner = account(&pool, "owner", 1).await?;
    let silent = "Aucun accusé de réception ne part";
    mailbox(&pool, "complete@example.org", true).await?;
    let html = get(&app, "/admin", &owner).await?.2;
    assert!(!html.contains(silent), "{html}");
    assert!(html.contains("Les réponses de l&#39;équipe et un accusé de réception"), "{html}");
    mailbox(&pool, "aide@example.org", false).await?;
    assert!(get(&app, "/admin", &owner).await?.2.contains(silent));
    Ok(())
}
