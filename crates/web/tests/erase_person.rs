//! P2-T8b2 : page `/c/{numéro}/erase` (SPEC F-CONTACT-4, D3) : dire qui et combien, puis effacer avec la clé de
//! l'administrateur. Données inventées (`testkit::erasure`), domaines example.*.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use data_encoding::BASE64URL_NOPAD;
use domain::{ContactId, Timestamp};
use sqlx::PgPool;
use store::sessions::{ReauthPurpose, ReauthTokenHash};
use testkit::FakeClock;
use testkit::erasure::{KARIM, NADIA, NADIA_CONV, personal_data_left};
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;
const TOKEN: [u8; 32] = [7; 32];
const UNPROVEN: &str = "abord que la demande ";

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

/// Compte `email` de rôle `role` ; avec `session`, une session complète ouverte à NOW (jeton `[seed; 32]`).
async fn account(pool: &PgPool, email: &str, role: &str, session: Option<u8>) -> R<(String, String)> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role, created_at) VALUES ($1, $1, $2::agent_role, '2026-01-01')
         RETURNING id::text",
    )
    .bind(email)
    .bind(role)
    .fetch_one(pool)
    .await?;
    let Some(seed) = session else { return Ok((id, String::new())) };
    sqlx::query(
        "INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, kind)
         VALUES (sha256($1), $2::uuid, to_timestamp($3 / 1000000), to_timestamp($3 / 1000000),
                 to_timestamp($3 / 1000000) + interval '15 minutes', 'full')",
    )
    .bind([seed; 32].as_slice())
    .bind(&id)
    .bind(NOW)
    .execute(pool)
    .await?;
    Ok((id, format!("__Host-sid={}", BASE64URL_NOPAD.encode(&[seed; 32]))))
}

/// État laissé par une ré-authentification réussie à NOW de la session de `email`, pour `purpose`.
async fn reauthenticated(pool: &PgPool, email: &str, purpose: ReauthPurpose) -> R<()> {
    sqlx::query(
        "UPDATE sessions SET reauth_at = to_timestamp($1::bigint / 1000000), reauth_token_hash = $2
         WHERE agent_id = (SELECT id FROM agents WHERE email = $3)",
    )
    .bind(NOW)
    .bind(ReauthTokenHash::of(&TOKEN, purpose).as_bytes().as_slice())
    .bind(email)
    .execute(pool)
    .await?;
    Ok(())
}

async fn send(app: &Router, req: Request<Body>) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(req).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

async fn get(app: &Router, path: &str, session: &str) -> R<(StatusCode, String)> {
    send(app, Request::get(path).header(header::COOKIE, session).body(Body::empty())?).await
}

/// Envoi avec CSRF en JSON et, si `token`, le jeton de ré-authentification.
async fn post(app: &Router, path: &str, session: &str, body: &str, token: bool) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(Request::get("/login").header(header::COOKIE, session).body(Body::empty())?).await?;
    let cookie = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let csrf = after.split('"').next().ok_or("jeton mal formé")?;
    let mut req = Request::post(path)
        .header(header::COOKIE, format!("{cookie}; {session}"))
        .header("HX-CSRF", csrf)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json");
    if token {
        req = req.header("X-Waqf-Reauth", BASE64URL_NOPAD.encode(&TOKEN));
    }
    send(app, req.body(Body::from(body.to_owned()))?).await
}

/// La page d'effacement de la demande de Nadia.
async fn nadia(pool: &PgPool) -> R<String> {
    let number: i64 = sqlx::query_scalar("SELECT number FROM conversations WHERE id = $1::uuid")
        .bind(NADIA_CONV)
        .fetch_one(pool)
        .await?;
    Ok(format!("/c/WS-{number}/erase"))
}

fn body(contact: &str, apart: &[&str]) -> String {
    let apart: Vec<String> = apart.iter().map(|id| format!("{id:?}")).collect();
    format!(r#"{{"contact":"{contact}","apart":[{}],"merged":[]}}"#, apart.join(","))
}

/// D3 : ni page ni geste sans le droit ; le lien n'est montré qu'à qui peut. Il faut la clé, pour ce geste ; la page
/// relue dit que c'est fait, et plus rien de la personne ne reste.
#[tokio::test]
async fn ac_p2_t8b_erase_screen_needs_the_right_and_the_key() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    let app = app(&pool)?;
    let page = nadia(&pool).await?;
    let request = page.trim_end_matches("/erase").to_owned();
    let link = format!(r#"href="{page}""#);
    let (_, agent) = account(&pool, "g@example.org", "agent", Some(1)).await?;
    assert_eq!(get(&app, &page, &agent).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(post(&app, &page, &agent, &body(NADIA, &[]), true).await?.0, StatusCode::NOT_FOUND);
    assert!(!get(&app, &request, &agent).await?.1.contains(&link));
    let (_, admin) = account(&pool, "a@example.org", "admin", Some(2)).await?;
    assert!(get(&app, &request, &admin).await?.1.contains(&link));
    assert_eq!(get(&app, "/c/WS-999999/erase", &admin).await?.0, StatusCode::NOT_FOUND);
    for (language, title) in [("fr", "Effacer une personne"), ("en", "Erase a person"), ("ar", "محو بيانات شخص")]
    {
        let (status, html) = get(&app, &page, &format!("{admin}; __Host-waqf-lang={language}")).await?;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains(&format!("<h1>{title}</h1>")) && !html.contains(">erase-"), "{language} : {html}");
        for shown in ["nadia-nom", "nadia-perso@example.net", "nadia-pro@example.org", "<dd>4</dd>", "<dd>3</dd>"] {
            assert!(html.contains(shown), "{shown} : {html}");
        }
    }
    let erase = async |body: String, token| Ok::<_, Box<dyn Error>>(post(&app, &page, &admin, &body, token).await?.0);
    assert_eq!(erase(body(NADIA, &[]), false).await?, StatusCode::UNAUTHORIZED);
    reauthenticated(&pool, "a@example.org", ReauthPurpose::ManageTeam).await?;
    assert_eq!(erase(body(NADIA, &[]), true).await?, StatusCode::UNAUTHORIZED, "autre geste");
    reauthenticated(&pool, "a@example.org", ReauthPurpose::ErasePerson(ContactId::parse(KARIM)?)).await?;
    assert_eq!(erase(body(NADIA, &[]), true).await?, StatusCode::UNAUTHORIZED, "clé donnée pour une autre personne");
    reauthenticated(&pool, "a@example.org", ReauthPurpose::ErasePerson(ContactId::parse(NADIA)?)).await?;
    assert_eq!(erase(body("x", &[]), true).await?, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(erase(body(NADIA, &["x"]), true).await?, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(erase(body(KARIM, &[]), true).await?, StatusCode::CONFLICT, "la page montrait une autre personne");
    assert_eq!(erase(body(NADIA, &[]), true).await?, StatusCode::NO_CONTENT);
    assert!(personal_data_left(&pool, None, "nadia").await?.is_empty());
    assert!(!personal_data_left(&pool, None, "karim").await?.is_empty());
    let html = get(&app, &page, &admin).await?.1;
    assert!(html.contains("Cette personne est effacée.") && !html.contains("erase-person"), "{html}");
    Ok(())
}

/// Ce qui empêche ou avertit : une réponse en file (réessayer), une fiche liée apparue depuis (page périmée), une fiche
/// liée montrée (elle reste), une adresse jamais confirmée.
#[tokio::test]
async fn ac_p2_t8b_erase_screen_says_what_stands_in_the_way() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    let app = app(&pool)?;
    let page = nadia(&pool).await?;
    let (_, admin) = account(&pool, "a@example.org", "admin", Some(1)).await?;
    let proof = |answer: &'static str| {
        sqlx::query(
            "UPDATE email_meta SET auth_results = jsonb_build_object('dmarc', $1::text, 'dmarc_from', 'example.net')",
        )
        .bind(answer)
        .execute(&pool)
    };
    // Une seule adresse, dont le seul email est prouvé ou non.
    sqlx::raw_sql(
        "DELETE FROM contact_emails WHERE email = 'nadia-pro@example.org'; UPDATE contacts SET unverified_email = NULL",
    )
    .execute(&pool)
    .await?;
    proof("none").await?;
    let html = get(&app, &page, &admin).await?.1;
    assert!(html.contains(UNPROVEN) && html.contains("(non confirmée)"), "{html}");
    assert!(html.contains("autre, effacés aussi : 1."), "{html}");
    assert!(!html.contains("autres expéditeurs dans ses demandes"), "{html}");
    proof("pass").await?;
    let html = get(&app, &page, &admin).await?.1;
    assert!(
        !html.contains(UNPROVEN) && !html.contains("(non confirmée)") && !html.contains("Une autre fiche"),
        "{html}"
    );
    let other = "0190a8f0-0000-7000-8000-0000000000c5";
    sqlx::raw_sql(
        "UPDATE outbox SET sent_at = NULL WHERE message_id = '0190a8f0-0000-7000-8000-0000000002f1';
         INSERT INTO contacts (id, unverified_email) VALUES ('0190a8f0-0000-7000-8000-0000000000c5', 'nadia-perso@example.net');
         INSERT INTO contact_emails (email, contact_id) VALUES ('v@example.org', '0190a8f0-0000-7000-8000-0000000000c5')",
    )
    .execute(&pool)
    .await?;
    let html = get(&app, &page, &admin).await?.1;
    assert!(html.contains("Une autre fiche utilise une de ces adresses") && html.contains(other), "{html}");
    let erase = async |apart: &[&str]| {
        reauthenticated(&pool, "a@example.org", ReauthPurpose::ErasePerson(ContactId::parse(NADIA)?)).await?;
        Ok::<_, Box<dyn Error>>(post(&app, &page, &admin, &body(NADIA, apart), true).await?.0)
    };
    assert_eq!(erase(&[]).await?, StatusCode::CONFLICT, "fiche liée pas encore vue");
    assert_eq!(erase(&[other]).await?, StatusCode::LOCKED, "réponse en file");
    assert!(!personal_data_left(&pool, None, "nadia-nom").await?.is_empty(), "rien n'a changé");
    sqlx::query("UPDATE outbox SET sent_at = now() WHERE sent_at IS NULL").execute(&pool).await?;
    assert_eq!(erase(&[other]).await?, StatusCode::NO_CONTENT);
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM contacts WHERE id = $1::uuid AND erased_at IS NULL")
        .bind(other)
        .fetch_one(&pool)
        .await?;
    assert_eq!(kept, 1, "l'autre fiche reste");
    assert!(get(&app, &page, &admin).await?.1.contains("Une autre fiche signalée avant l&#39;effacement reste."));

    // Un email dont DMARC échoue, tel que la réception l'écrit : l'adresse annoncée est montrée, et sa vraie fiche aussi.
    let forged: i64 = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('usurpateur') RETURNING id),
              v AS (INSERT INTO conversations (contact_id, channel, status, status_since)
                    SELECT id, 'email', 'open', now() FROM c RETURNING id, contact_id, number),
              m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                    SELECT id, 'inbound', contact_id, 'effacez-moi' FROM v RETURNING id),
              e AS (INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category)
                    SELECT id, sha256('f'), sha256('f'), 'karim-perso@example.net', '{}', 'human' FROM m)
         SELECT number FROM v",
    )
    .fetch_one(&pool)
    .await?;
    let karim: i64 =
        sqlx::query_scalar("SELECT number FROM conversations WHERE subject = 'karim-sujet'").fetch_one(&pool).await?;
    // Sa vraie fiche a une adresse prouvée, mais quelqu'un a écrit sous cette adresse : la page avertit aussi.
    let html = get(&app, &format!("/c/WS-{karim}/erase"), &admin).await?.1;
    assert!(html.contains(UNPROVEN) && !html.contains("(non confirmée)"), "{html}");
    assert!(html.contains("autres expéditeurs dans ses demandes"), "{html}");
    let html = get(&app, &format!("/c/WS-{forged}/erase"), &admin).await?.1;
    let shown =
        [UNPROVEN, "karim-perso@example.net</bdi> (non confirmée)", "Une autre fiche", &format!("/c/WS-{karim}")];
    assert!(shown.iter().all(|text| html.contains(text)), "{html}");
    sqlx::raw_sql("ALTER TABLE reply_files RENAME TO absente").execute(&pool).await?;
    assert_eq!(get(&app, &page, &admin).await?.0, StatusCode::INTERNAL_SERVER_ERROR, "jamais une page vide");
    Ok(())
}
