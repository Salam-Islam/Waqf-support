//! P1-T16b : page `/c/{numéro}/merge`, fusion de deux fiches contact. Données inventées, domaines example.*.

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
/// Une fiche `name` avec son adresse et une demande ouverte ; renvoie le numéro de la demande.
async fn request(pool: &PgPool, name: &str, email: &str) -> R<i64> {
    Ok(sqlx::query_scalar(
        "WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
                    VALUES ('support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support')
                    ON CONFLICT (address) DO UPDATE SET address = EXCLUDED.address RETURNING id),
              c AS (INSERT INTO contacts (display_name) VALUES ($1) RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT $2::citext, id FROM c)
         INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
         SELECT c.id, b.id, 'email', 'Sujet ' || $1, 'open', now() FROM c, b RETURNING number",
    )
    .bind(name)
    .bind(email)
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

struct Bench {
    pool: PgPool,
    _db: testkit::db::TestDb,
    app: Router,
    agent: Agent,
    /// Demandes de Nadia (travail) et de Nadia (maison).
    work: i64,
    home: i64,
}

async fn bench() -> R<Bench> {
    let (pool, db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let work = request(&pool, "Nadia B.", "nadia@example.org").await?;
    let home = request(&pool, "Nadia <b>maison</b>", "nadia@example.net").await?;
    Ok(Bench { pool, _db: db, app, agent, work, home })
}

/// Le formulaire de confirmation de la page, tel que le navigateur l'enverrait.
fn confirmation(html: &str) -> R<String> {
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    for name in ["with", "kept", "kept_count", "other", "other_count"] {
        let field = format!(r#"<input type="hidden" name="{name}" value=""#);
        let value = html.split(&field).nth(1).and_then(|rest| rest.split('"').next()).ok_or(name)?;
        form.append_pair(name, value);
    }
    Ok(form.finish())
}

async fn merged(pool: &PgPool) -> R<i64> {
    Ok(sqlx::query_scalar("SELECT count(*) FROM contacts WHERE merged_into IS NOT NULL").fetch_one(pool).await?)
}

/// De la fiche au résultat : lien, recherche par adresse ou par numéro, comparaison, fusion, puis l'autre adresse dans la
/// fiche. Rien n'est écrit avant la confirmation.
#[tokio::test]
async fn ac_p1_t16_merge_from_the_request() -> R<()> {
    let b = bench().await?;
    let (_, page) = get(&b.app, &format!("/c/WS-{}", b.work), &b.agent).await?;
    assert!(page.contains(&format!(r#"href="/c/WS-{}/merge""#, b.work)));
    assert!(!page.contains("Autres adresses"));
    let (status, page) = get(&b.app, &format!("/c/WS-{}/merge", b.work), &b.agent).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains(r#"name="with""#) && !page.contains(r#"name="kept""#) && !page.contains(r#"role="alert""#));

    let mut seen = String::new();
    for with in [format!("WS-{}", b.home), format!("ws-{}", b.home), b.home.to_string(), " Nadia@example.net ".into()] {
        let form = format!("with={}", url::form_urlencoded::byte_serialize(with.as_bytes()).collect::<String>());
        let (status, _, html) = post(&b.app, b.work, "merge", &b.agent, form, true).await?;
        assert_eq!(status, StatusCode::OK, "{with}");
        for wanted in ["nadia@example.org", "nadia@example.net", "Nadia B.", "&#60;b&#62;maison", "ne se défait pas"] {
            assert!(html.contains(wanted), "{with} : {wanted}");
        }
        assert!(html.contains(&format!(r#"href="/c/WS-{}""#, b.home)));
        seen = html;
    }
    assert_eq!(merged(&b.pool).await?, 0);

    let form = confirmation(&seen)?;
    let (status, ..) = post(&b.app, b.work, "merge", &b.agent, form.clone(), false).await?;
    assert_eq!((status, merged(&b.pool).await?), (StatusCode::FORBIDDEN, 0), "sans CSRF");
    let (status, to, _) = post(&b.app, b.work, "merge", &b.agent, form.clone(), true).await?;
    let done = format!("/c/WS-{}?fiche=merged", b.work);
    assert_eq!((status, to.as_ref()), (StatusCode::OK, Some(&done)));
    assert!(get(&b.app, &done, &b.agent).await?.1.contains("Les deux fiches sont fusionnées."));
    assert_eq!(merged(&b.pool).await?, 1);
    for (number, other) in [(b.work, "nadia@example.net"), (b.home, "nadia@example.org")] {
        let (_, page) = get(&b.app, &format!("/c/WS-{number}"), &b.agent).await?;
        let list = page.split("Autres adresses").nth(1).and_then(|rest| rest.split("</ul>").next()).ok_or("liste")?;
        assert_eq!(list.matches("<li>").count(), 1);
        assert!(list.contains(other), "{list}");
    }
    // La page d'effacement porte la fiche rangée : l'effacement refuse si elle a changé depuis.
    let admin = signed_in(&b.app, &b.pool, "admin@example.org", "admin").await?;
    let shell: String =
        sqlx::query_scalar("SELECT id::text FROM contacts WHERE merged_into IS NOT NULL").fetch_one(&b.pool).await?;
    let (_, page) = get(&b.app, &format!("/c/WS-{}/erase", b.work), &admin).await?;
    assert!(page.contains(&format!(r#"data-apart="" data-merged="{shell} ""#)));
    let (status, _, html) = post(&b.app, b.work, "merge", &b.agent, form, true).await?;
    assert_eq!(status, StatusCode::CONFLICT, "deux fois");
    assert!(html.contains("a changé entre-temps") && !html.contains(r#"name="kept""#));
    Ok(())
}

/// Chaque refus dit pourquoi, au même endroit, et n'offre pas de confirmer.
#[tokio::test]
async fn ac_p1_t16_merge_page_says_why_not() -> R<()> {
    let b = bench().await?;
    let typed = request(&b.pool, "Formulaire", "f@example.net").await?;
    sqlx::query("UPDATE contacts SET unverified_email = 'f@example.net' WHERE display_name = 'Formulaire'")
        .execute(&b.pool)
        .await?;
    let gone = request(&b.pool, "Partie", "p@example.net").await?;
    sqlx::query("SELECT erase_contact(id, now()) FROM contacts WHERE display_name = 'Partie'").execute(&b.pool).await?;
    request(&b.pool, "Grande", "grande@example.net").await?;
    sqlx::query(
        "INSERT INTO contact_emails (email, contact_id) SELECT 'g' || n || '@example.net', id
         FROM contacts, generate_series(1, 19) AS n WHERE display_name = 'Grande'",
    )
    .execute(&b.pool)
    .await?;
    for (with, status, why) in [
        ("personne%40example.net".to_owned(), StatusCode::UNPROCESSABLE_ENTITY, "Aucune fiche"),
        ("pas+une+adresse".to_owned(), StatusCode::UNPROCESSABLE_ENTITY, "Aucune fiche"),
        ("a%40b%40c".to_owned(), StatusCode::UNPROCESSABLE_ENTITY, "Aucune fiche"),
        (b.work.to_string(), StatusCode::UNPROCESSABLE_ENTITY, "déjà la même fiche"),
        (typed.to_string(), StatusCode::UNPROCESSABLE_ENTITY, "n’est pas confirmée"),
        (gone.to_string(), StatusCode::UNPROCESSABLE_ENTITY, "est effacée"),
        ("grande%40example.net".to_owned(), StatusCode::UNPROCESSABLE_ENTITY, "trop de demandes"),
        (String::new(), StatusCode::CONFLICT, "Aucune fiche"),
    ] {
        let (got, _, html) = post(&b.app, b.work, "merge", &b.agent, format!("with={with}"), true).await?;
        assert_eq!(got, status, "{with}");
        let alert =
            html.split(r#"<p role="alert""#).nth(1).and_then(|rest| rest.split("</p>").next()).ok_or("alerte")?;
        assert!(alert.contains(why), "{with} : {alert}");
        assert!(!html.contains(r#"name="kept""#), "{with}");
    }
    // Une fiche jamais confirmée ou effacée n'offre pas la fusion ; une demande inconnue non plus.
    for number in [typed, gone] {
        let (_, page) = get(&b.app, &format!("/c/WS-{number}"), &b.agent).await?;
        assert!(!page.contains("/merge"), "{number}");
        assert_eq!(get(&b.app, &format!("/c/WS-{number}/merge"), &b.agent).await?.0, StatusCode::NOT_FOUND);
    }
    assert_eq!(get(&b.app, "/c/WS-9999/merge", &b.agent).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(get(&b.app, "/c/n-importe/merge", &b.agent).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(merged(&b.pool).await?, 0);
    Ok(())
}

/// On ne garde que la fiche de la demande ouverte ; un formulaire abîmé est refusé ; l'observateur ne fusionne pas.
#[tokio::test]
async fn ac_p1_t16_merge_is_checked_again() -> R<()> {
    let b = bench().await?;
    let (_, _, html) = post(&b.app, b.work, "merge", &b.agent, format!("with={}", b.home), true).await?;
    assert!(html.contains("<bdi>Nadia B.</bdi>"), "le nom de chaque fiche est montré");
    let form = confirmation(&html)?;
    let (status, ..) = post(&b.app, b.home, "merge", &b.agent, form.clone(), true).await?;
    assert_eq!(status, StatusCode::CONFLICT, "une autre demande");
    for bad in [
        "kept=x&other=y".to_owned(),
        form.replace("other_count=1", "other_count=x"),
        form.replace("&other=", "&autre="),
    ] {
        let (status, ..) = post(&b.app, b.work, "merge", &b.agent, bad.clone(), true).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }
    let viewer = signed_in(&b.app, &b.pool, "v@example.org", "viewer").await?;
    let (_, page) = get(&b.app, &format!("/c/WS-{}", b.work), &viewer).await?;
    assert!(!page.contains("/merge"));
    assert_eq!(get(&b.app, &format!("/c/WS-{}/merge", b.work), &viewer).await?.0, StatusCode::NOT_FOUND);
    let (status, ..) = post(&b.app, b.work, "merge", &viewer, form, true).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(merged(&b.pool).await?, 0);

    // La base manque : erreur, sans rien dire de faux.
    sqlx::query("ALTER TABLE contacts RENAME COLUMN notes TO notes_x").execute(&b.pool).await?;
    let (_, _, html) = post(&b.app, b.work, "merge", &b.agent, format!("with={}", b.home), true).await?;
    let (status, ..) = post(&b.app, b.work, "merge", &b.agent, confirmation(&html)?, true).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    sqlx::query("ALTER TABLE contact_emails RENAME TO contact_emails_x").execute(&b.pool).await?;
    let (status, _) = get(&b.app, &format!("/c/WS-{}/merge", b.work), &b.agent).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "une panne n'est pas une fiche introuvable");
    Ok(())
}

/// Droit retiré pendant l'envoi : 403, rien d'écrit (AC-RBAC-6-4).
#[tokio::test]
async fn ac_p2_t39_merge_refused_when_the_right_is_lost() -> R<()> {
    let b = bench().await?;
    let (_, _, html) = post(&b.app, b.work, "merge", &b.agent, format!("with={}", b.home), true).await?;
    let form = confirmation(&html)?;
    let mut removal = b.pool.begin().await?;
    sqlx::query("UPDATE agents SET role = 'viewer'").execute(&mut *removal).await?;
    let (sent, committed) =
        tokio::join!(post(&b.app, b.work, "merge", &b.agent, form, true), release(&b.pool, removal));
    committed?;
    assert_eq!(sent?.0, StatusCode::FORBIDDEN);
    assert_eq!(merged(&b.pool).await?, 0);
    Ok(())
}

/// Valide `removal` quand le geste l'attend, et pas avant : la base montre l'attente.
async fn release(pool: &PgPool, removal: sqlx::Transaction<'static, sqlx::Postgres>) -> R<()> {
    testkit::db::wait_for_locks(pool, 1).await?;
    Ok(removal.commit().await?)
}
