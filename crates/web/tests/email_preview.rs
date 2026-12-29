//! P1-T19c2 : « Aperçu de l'email » avant l'envoi. Données inventées, domaines example.*.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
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
const FRAME_CSP: &str = "default-src 'none'; img-src data:; style-src 'unsafe-inline'; form-action 'none'; \
     base-uri 'none'; frame-ancestors 'self'; sandbox allow-popups allow-popups-to-escape-sandbox";

fn app(pool: &PgPool) -> R<(Router, Arc<FakeClock>)> {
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
    Ok((web::router(settings, pool.clone(), clock.clone())?, clock))
}

/// Session d'un agent : cookies de session et de CSRF, jeton CSRF.
struct Agent {
    cookies: String,
    token: String,
}

async fn signed_in(app: &Router, pool: &PgPool, email: &str, name: &str, role: &str) -> R<Agent> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, $2, $3::agent_role) RETURNING id::text",
    )
    .bind(email)
    .bind(name)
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

/// Conversation ouverte d'un contact joignable, dans la langue `language`, avec un message reçu ; renvoie son numéro.
async fn conversation(pool: &PgPool, language: impl Into<Option<&str>>, received: &str) -> R<i64> {
    let number: i64 = sqlx::query_scalar(
        "WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
                    VALUES ('support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support')
                    ON CONFLICT (address) DO UPDATE SET address = EXCLUDED.address RETURNING id),
              c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT gen_random_uuid()::text || '@example.net', id FROM c)
         INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since, language)
         SELECT c.id, b.id, 'email', 'Écran', 'open', now(), $1 FROM c, b RETURNING number",
    )
    .bind(language.into())
    .fetch_one(pool)
    .await?;
    sqlx::query(
        "WITH c AS (SELECT id, contact_id FROM conversations WHERE number = $1),
              m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                    SELECT id, 'inbound', contact_id, $2 FROM c RETURNING id)
         INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category,
                                 rfc_message_id)
         SELECT id, sha256(convert_to(id::text, 'UTF8')), sha256(convert_to(id::text || 'r', 'UTF8')),
                'nadia@example.net', '{}', 'human', id::text || '@example.net' FROM m",
    )
    .bind(number)
    .bind(received)
    .execute(pool)
    .await?;
    Ok(number)
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

async fn send(app: &Router, req: Request<Body>) -> R<Answer> {
    let res = app.clone().oneshot(req).await?;
    let (status, headers) = (res.status(), res.headers().clone());
    Ok(Answer { status, headers, body: String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())? })
}

/// Demande d'aperçu telle que l'envoie htmx depuis le formulaire de réponse (champs `version` et `body`).
async fn ask(app: &Router, n: i64, who: &Agent, text: &str) -> R<Answer> {
    let body: String = url::form_urlencoded::byte_serialize(text.as_bytes()).collect();
    let req = Request::post(format!("/c/WS-{n}/preview"))
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header("HX-CSRF", &who.token)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
        .body(Body::from(format!("version=1&body={body}")))?;
    send(app, req).await
}

/// Ce que charge l'iframe de l'aperçu.
async fn frame(app: &Router, n: i64, who: &Agent) -> R<Answer> {
    send(app, Request::get(format!("/c/WS-{n}/preview")).header(header::COOKIE, &who.cookies).body(Body::empty())?)
        .await
}

fn header_of<'a>(answer: &'a Answer, name: &str) -> &'a str {
    answer.headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("")
}

/// La demande d'aperçu rend une iframe isolée ; l'iframe charge l'email tel qu'il partirait (mise en forme, signature
/// au nom de l'agent, message cité, numéro), dans la langue du contact, sous la CSP stricte des emails affichés.
#[tokio::test]
async fn ac_p1_t19c_preview_shows_the_email_in_an_isolated_frame() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, _) = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "Aïcha", "agent").await?;
    let n = conversation(&pool, "fr", "L'écran reste <noir>.").await?;
    let asked =
        ask(&app, n, &agent, "Bonjour,\n\nAppuyez sur **Enregistrer** : [le guide](https://example.org/g).").await?;
    assert_eq!(asked.status, StatusCode::OK, "{}", asked.body);
    assert_eq!(header_of(&asked, "cache-control"), "no-store");
    let iframe = format!(
        "<iframe src=\"/c/WS-{n}/preview\" sandbox=\"allow-popups allow-popups-to-escape-sandbox\" \
         referrerpolicy=\"no-referrer\" title=\"Aperçu de l&#39;email\""
    );
    assert!(asked.body.contains(&iframe), "{}", asked.body);
    assert!(!asked.body.contains("Enregistrer"), "le texte ne revient pas dans la page : {}", asked.body);

    let shown = frame(&app, n, &agent).await?;
    assert_eq!(shown.status, StatusCode::OK);
    assert_eq!(header_of(&shown, "content-security-policy"), FRAME_CSP);
    assert_eq!(header_of(&shown, "content-type"), "text/html; charset=utf-8");
    assert_eq!(header_of(&shown, "cache-control"), "no-store");
    assert_eq!(header_of(&shown, "referrer-policy"), "no-referrer");
    let html = &shown.body;
    // Seul ajout à l'email : un lien cliqué dans l'aperçu s'ouvre dans un autre onglet.
    assert!(
        html.starts_with("<!DOCTYPE html>\n<html lang=\"fr\" dir=\"ltr\"><head><base target=\"_blank\"><meta"),
        "{html}"
    );
    assert_eq!(html.matches("<base").count(), 1);
    assert!(html.contains("<strong>Enregistrer</strong>"), "{html}");
    assert!(html.contains("<a href=\"https://example.org/g\" style=\"color:#2a3c9c\">le guide</a>"), "{html}");
    assert!(html.contains("Aïcha</strong><br>Waqf Support"), "signature : {html}");
    assert!(html.contains("Votre message :") && html.contains("L&#39;écran reste &lt;noir&gt;."), "citation : {html}");
    assert!(html.contains(&format!(">WS-{n}</span>")), "numéro : {html}");

    // En arabe : l'email est écrit de droite à gauche, avec les textes fixes en arabe.
    let n = conversation(&pool, "ar", "مرحبا").await?;
    assert_eq!(ask(&app, n, &agent, "وعليكم السلام").await?.status, StatusCode::OK);
    let shown = frame(&app, n, &agent).await?;
    assert!(shown.body.starts_with("<!DOCTYPE html>\n<html lang=\"ar\" dir=\"rtl\">"), "{}", shown.body);
    assert!(shown.body.contains("رسالتكم:"), "{}", shown.body);
    Ok(())
}

/// L'aperçu ne cite que ce que l'email citerait : rien si le dernier message reçu n'est pas écrit par un humain, ni
/// s'il n'a pas d'identifiant de message.
#[tokio::test]
async fn ac_p1_t19c_preview_quotes_only_what_the_email_would_quote() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, _) = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "Aïcha", "agent").await?;
    let changes = [
        "UPDATE email_meta e SET category = 'bulk' FROM messages m JOIN conversations c ON c.id = m.conversation_id
         WHERE e.message_id_pk = m.id AND c.number = $1",
        "UPDATE email_meta e SET rfc_message_id = NULL FROM messages m JOIN conversations c ON c.id = m.conversation_id
         WHERE e.message_id_pk = m.id AND c.number = $1",
    ];
    for change in changes {
        let n = conversation(&pool, "fr", "Texte reçu à ne pas citer").await?;
        assert_eq!(ask(&app, n, &agent, "Bonjour").await?.status, StatusCode::OK);
        assert!(frame(&app, n, &agent).await?.body.contains("Texte reçu à ne pas citer"), "cité avant : {change}");
        sqlx::query(change).bind(n).execute(&pool).await?;
        assert_eq!(ask(&app, n, &agent, "Bonjour").await?.status, StatusCode::OK);
        let shown = frame(&app, n, &agent).await?.body;
        assert!(
            shown.contains("Bonjour") && !shown.contains("Texte reçu") && !shown.contains("Votre message"),
            "{change}"
        );
    }
    Ok(())
}

/// Un aperçu n'écrit rien : ni message, ni file d'envoi, ni événement, ni audit, et la version ne bouge pas.
#[tokio::test]
async fn ac_p1_t19c_preview_writes_nothing() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, _) = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "Aïcha", "agent").await?;
    let n = conversation(&pool, "fr", "Salam").await?;
    let state = "SELECT (SELECT count(*) FROM messages) || ' ' || (SELECT count(*) FROM outbox) || ' ' ||
                        (SELECT count(*) FROM conversation_events) || ' ' || (SELECT count(*) FROM audit.audit_log) || ' ' ||
                        (SELECT count(*) FROM outbound_emails) || ' ' ||
                        (SELECT string_agg(version::text || updated_at::text, ',') FROM conversations)";
    let before: String = sqlx::query_scalar(state).fetch_one(&pool).await?;
    assert_eq!(ask(&app, n, &agent, "Un brouillon").await?.status, StatusCode::OK);
    assert_eq!(frame(&app, n, &agent).await?.status, StatusCode::OK);
    let after: String = sqlx::query_scalar(state).fetch_one(&pool).await?;
    assert_eq!(before, after);
    Ok(())
}

/// Réservé à qui peut répondre : un `viewer` reçoit 403, un inconnu va à la connexion, une demande sans jeton CSRF
/// est refusée ; une conversation inconnue donne 404.
#[tokio::test]
async fn ac_p1_t19c_preview_needs_the_right_to_reply() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, _) = app(&pool)?;
    let viewer = signed_in(&app, &pool, "v@example.org", "Vera", "viewer").await?;
    let agent = signed_in(&app, &pool, "a@example.org", "Aïcha", "agent").await?;
    let n = conversation(&pool, "fr", "Salam").await?;
    assert_eq!(ask(&app, n, &viewer, "Bonjour").await?.status, StatusCode::FORBIDDEN);
    assert_eq!(frame(&app, n, &viewer).await?.status, StatusCode::NOT_FOUND, "rien n'a été rangé pour lui");
    let nobody = Agent { cookies: String::new(), token: agent.token.clone() };
    assert_eq!(ask(&app, n, &nobody, "Bonjour").await?.status, StatusCode::FORBIDDEN, "CSRF : pas de cookie");
    let anonymous = frame(&app, n, &nobody).await?;
    assert_eq!(
        (anonymous.status, header_of(&anonymous, "location")),
        (StatusCode::SEE_OTHER, format!("/login?next=%2Fc%2FWS-{n}%2Fpreview").as_str())
    );
    let no_token = Agent { cookies: agent.cookies.clone(), token: String::new() };
    assert_eq!(ask(&app, n, &no_token, "Bonjour").await?.status, StatusCode::FORBIDDEN);
    assert_eq!(ask(&app, n + 1000, &agent, "Bonjour").await?.status, StatusCode::NOT_FOUND);
    assert_eq!(ask(&app, n, &agent, "Bonjour").await?.status, StatusCode::OK);
    Ok(())
}

/// L'aperçu n'est servi qu'à la session qui l'a demandé, pour la conversation demandée, une seule fois, et pendant
/// `PREVIEW_VALIDITY` au plus. Un nouvel aperçu remplace le précédent.
#[tokio::test]
async fn ac_p1_t19c_preview_is_private_single_use_and_short_lived() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, clock) = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "Aïcha", "agent").await?;
    let other = signed_in(&app, &pool, "b@example.org", "Bilal", "agent").await?;
    let n = conversation(&pool, "fr", "Salam").await?;
    let elsewhere = conversation(&pool, "fr", "Salam").await?;
    assert_eq!(frame(&app, n, &agent).await?.status, StatusCode::NOT_FOUND, "rien de demandé");

    assert_eq!(ask(&app, n, &agent, "Premier texte").await?.status, StatusCode::OK);
    assert_eq!(frame(&app, n, &other).await?.status, StatusCode::NOT_FOUND, "autre session");
    assert_eq!(frame(&app, elsewhere, &agent).await?.status, StatusCode::NOT_FOUND, "autre conversation");
    // La demande pour une autre conversation n'a pas consommé l'aperçu ; la lecture, si.
    assert!(frame(&app, n, &agent).await?.body.contains("Premier texte"));
    // Déjà servi : 404, avec une explication lisible dans l'iframe (même CSP), sans rien de l'aperçu.
    let gone = frame(&app, n, &agent).await?;
    assert_eq!((gone.status, header_of(&gone, "content-security-policy")), (StatusCode::NOT_FOUND, FRAME_CSP));
    assert!(gone.body.contains("<p>Cet aperçu n&#39;est plus disponible."), "{}", gone.body);
    assert!(!gone.body.contains("Premier texte"), "{}", gone.body);

    assert_eq!(ask(&app, n, &agent, "Premier texte").await?.status, StatusCode::OK);
    assert_eq!(ask(&app, n, &agent, "Second texte").await?.status, StatusCode::OK);
    let shown = frame(&app, n, &agent).await?.body;
    assert!(shown.contains("Second texte") && !shown.contains("Premier texte"), "{shown}");

    assert_eq!(ask(&app, n, &agent, "Texte gardé").await?.status, StatusCode::OK);
    clock.advance(limits::PREVIEW_VALIDITY - std::time::Duration::from_micros(1))?;
    assert_eq!(frame(&app, n, &agent).await?.status, StatusCode::OK, "juste avant l'échéance");
    assert_eq!(ask(&app, n, &agent, "Texte périmé").await?.status, StatusCode::OK);
    clock.advance(limits::PREVIEW_VALIDITY)?;
    assert_eq!(frame(&app, n, &agent).await?.status, StatusCode::NOT_FOUND, "à l'échéance");
    Ok(())
}

/// Un texte vide ou trop long n'ouvre pas d'aperçu : le message d'état du formulaire l'explique (htmx le place dans
/// `#reply-status`) et rien n'est rangé. Un formulaire mal formé est refusé.
#[tokio::test]
async fn ac_p1_t19c_preview_of_empty_or_too_long_text_is_explained() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, _) = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "Aïcha", "agent").await?;
    let n = conversation(&pool, "fr", "Salam").await?;
    let empty = ask(&app, n, &agent, "  \n ").await?;
    assert_eq!((empty.status, header_of(&empty, "hx-retarget")), (StatusCode::UNPROCESSABLE_ENTITY, "#reply-status"));
    assert_eq!(empty.body, "La réponse est vide.");
    let long = ask(&app, n, &agent, &"a".repeat(limits::REPLY_MAX_CHARS + 1)).await?;
    assert_eq!((long.status, header_of(&long, "hx-retarget")), (StatusCode::UNPROCESSABLE_ENTITY, "#reply-status"));
    assert!(!long.body.is_empty() && !long.body.contains("<iframe"), "{}", long.body);
    assert_eq!(frame(&app, n, &agent).await?.status, StatusCode::NOT_FOUND);
    assert_eq!(ask(&app, n, &agent, &"a".repeat(limits::REPLY_MAX_CHARS)).await?.status, StatusCode::OK);

    let malformed = Request::post(format!("/c/WS-{n}/preview"))
        .header(header::COOKIE, &agent.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header("HX-CSRF", &agent.token)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
        .body(Body::from("body=a&body=b"))?;
    assert_eq!(send(&app, malformed).await?.status, StatusCode::BAD_REQUEST);
    Ok(())
}

/// Le champ de réponse offre « Aperçu de l'email » (caché sans script, comme les boutons de mise en forme) et la
/// page porte le dialogue qui le reçoit ; un `viewer`, sans champ de réponse, n'a ni l'un ni l'autre.
#[tokio::test]
async fn ac_p1_t19c_reply_field_offers_the_email_preview() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, _) = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "Aïcha", "agent").await?;
    let n = conversation(&pool, "fr", "Salam").await?;
    let page =
        send(&app, Request::get(format!("/c/WS-{n}")).header(header::COOKIE, &agent.cookies).body(Body::empty())?)
            .await?
            .body;
    // `hx-sync` : un double clic ne demande qu'un aperçu ; `data-failed` : le texte montré si la demande échoue.
    let button = format!(
        "<button type=\"button\" class=\"btn-3 reply-preview\" data-morph-keep=\"hidden\" hx-post=\"/c/WS-{n}/preview\" \
         hx-target=\"#email-preview-body\" hx-sync=\"this:drop\" data-failed=\"L&#39;aperçu n&#39;a pas pu être préparé."
    );
    assert!(page.contains("aria-label=\"Aperçu de l&#39;email\" hidden>Aperçu</button>"), "{page}");
    assert!(page.contains(&button), "{page}");
    assert!(
        page.contains("<dialog id=\"email-preview\" hx-morph-skip aria-labelledby=\"email-preview-title\">"),
        "{page}"
    );
    assert!(page.contains("<h2 id=\"email-preview-title\">Aperçu de l&#39;email</h2>"), "{page}");
    assert!(page.contains("<div id=\"email-preview-body\"></div>"), "{page}");
    let viewer = signed_in(&app, &pool, "v@example.org", "Vera", "viewer").await?;
    let page =
        send(&app, Request::get(format!("/c/WS-{n}")).header(header::COOKIE, &viewer.cookies).body(Body::empty())?)
            .await?
            .body;
    assert!(!page.contains("email-preview") && !page.contains("reply-preview"), "{page}");
    Ok(())
}

/// La table des aperçus ne refuse jamais parce qu'elle est pleine (un agent ne peut pas en priver un autre) : le plus
/// ancien cède sa place, un aperçu périmé ne compte pas, et remplacer le sien n'évince personne.
#[test]
fn ac_p1_t19c_preview_table_never_refuses_when_full() -> R<()> {
    let at = |secs: i64| Timestamp::from_unix_micros(NOW + secs * 1_000_000);
    let table = web::pending::Pending::<u8, &str>::new(std::time::Duration::from_secs(60), 2);
    assert!(table.put_evicting(1, "un", at(0)?) && table.put_evicting(2, "deux", at(1)?));
    assert!(table.put_evicting(2, "deux bis", at(2)?), "remplacer le sien");
    assert_eq!(table.take(&1, at(2)?), Some("un"), "remplacer le sien n'évince personne");
    assert!(table.put_evicting(1, "un bis", at(3)?));
    assert!(table.put_evicting(3, "trois", at(4)?), "table pleine : jamais de refus");
    assert_eq!(table.take(&2, at(5)?), None, "le plus ancien a cédé sa place");
    assert_eq!((table.take(&1, at(5)?), table.take(&3, at(5)?)), (Some("un bis"), Some("trois")));

    assert!(table.put_evicting(4, "quatre", at(10)?) && table.put_evicting(5, "cinq", at(50)?));
    // À 70 s, « quatre » est périmé : il est retiré, « cinq » reste.
    assert!(table.put_evicting(6, "six", at(70)?));
    assert_eq!((table.take(&5, at(71)?), table.take(&6, at(71)?)), (Some("cinq"), Some("six")));
    Ok(())
}

/// P2-T32b : l'aperçu montre la signature réglée, dans la langue de la demande, et c'est celle qui part en file.
#[tokio::test]
async fn ac_p2_t32_preview_shows_the_signature_that_is_queued() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, _clock) = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "Aïcha", "agent").await?;
    let n = conversation(&pool, "ar", "السلام عليكم").await?;
    sqlx::query(
        "UPDATE service_settings SET signature_fr = 'En français', signature_ar = '<دعم>', tool_name = 'Aide <1>'",
    )
    .execute(&pool)
    .await?;
    assert_eq!(ask(&app, n, &agent, "وعليكم السلام").await?.status, StatusCode::OK);
    let html = frame(&app, n, &agent).await?.body;
    assert!(html.contains("<span dir=\"auto\">&lt;دعم&gt;</span></td>"), "{html}");
    assert!(html.contains(">Aide &lt;1&gt;</span></p>"), "{html}");
    assert!(!html.contains("En français") && !html.contains("Waqf Support"), "{html}");
    let req = Request::post(format!("/c/WS-{n}/reply"))
        .header(header::COOKIE, &agent.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header("HX-CSRF", &agent.token)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
        .body(Body::from("version=0&body=Salam"))?;
    assert!(send(&app, req).await?.status.is_success());
    let frozen: Vec<Option<String>> =
        sqlx::query_scalar("SELECT signatures FROM outbox WHERE kind = 'send_email'").fetch_one(&pool).await?;
    assert_eq!(frozen, [Some("En français".to_owned()), Some("<دعم>".to_owned()), None]);
    Ok(())
}

/// P1-T22n : sans langue connue, l'aperçu suit la langue réglée, et c'est elle qui part en file.
#[tokio::test]
async fn ac_p1_t22_preview_follows_the_set_language() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, _clock) = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "Aïcha", "agent").await?;
    let n = conversation(&pool, None, "?").await?;
    for lang in ["fr", "en", "ar"] {
        sqlx::query("UPDATE team_settings SET responses_unknown_lang = $1").bind(lang).execute(&pool).await?;
        assert_eq!(ask(&app, n, &agent, "Salam").await?.status, StatusCode::OK);
        let html = frame(&app, n, &agent).await?.body;
        assert!(html.contains(&format!("<html lang=\"{lang}\"")), "{lang} : {html}");
    }
    let req = Request::post(format!("/c/WS-{n}/reply"))
        .header(header::COOKIE, &agent.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header("HX-CSRF", &agent.token)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
        .body(Body::from("version=0&body=Salam"))?;
    assert!(send(&app, req).await?.status.is_success());
    let frozen: Option<String> =
        sqlx::query_scalar("SELECT language FROM outbox WHERE kind = 'send_email'").fetch_one(&pool).await?;
    assert_eq!(frozen.as_deref(), Some("ar"));
    Ok(())
}
