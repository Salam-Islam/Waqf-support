//! P1-T16d : page `/c/{numéro}/contact`, fiche contact corrigée par un agent. Données inventées, domaines example.*.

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
    number: i64,
}

async fn bench() -> R<Bench> {
    let (pool, db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let number = request(&pool, "Nadia B.", "nadia@example.org").await?;
    Ok(Bench { pool, _db: db, app, agent, number })
}

impl Bench {
    async fn open(&self) -> R<String> {
        let (status, html) = get(&self.app, &format!("/c/WS-{}/contact", self.number), &self.agent).await?;
        assert_eq!(status, StatusCode::OK);
        Ok(html)
    }

    async fn send(&self, form: String) -> R<(StatusCode, Option<String>, String)> {
        post(&self.app, self.number, "contact", &self.agent, form, true).await
    }

    /// Nom, langue, mosquée et notes de la fiche, tels qu'en base.
    async fn card(&self) -> R<String> {
        Ok(sqlx::query_scalar(
            "SELECT concat_ws('|', coalesce(display_name, '-'), coalesce(locale, '-'), coalesce(mosque_ref, '-'), coalesce(notes, '-'))
             FROM contacts ORDER BY created_at, id LIMIT 1",
        )
        .fetch_one(&self.pool)
        .await?)
    }
}

/// Le formulaire de la page, avec ces quatre champs.
fn filled(html: &str, [name, language, mosque, notes]: [&str; 4]) -> R<String> {
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    for hidden in ["contact", "revision"] {
        let field = format!(r#"<input type="hidden" name="{hidden}" value=""#);
        let value = html.split(&field).nth(1).and_then(|rest| rest.split('"').next()).ok_or(hidden)?;
        form.append_pair(hidden, value);
    }
    form.append_pair("name", name).append_pair("language", language);
    form.append_pair("mosque", mosque).append_pair("notes", notes);
    Ok(form.finish())
}

fn alert(html: &str) -> R<&str> {
    Ok(html.split(r#"<p role="alert""#).nth(1).and_then(|rest| rest.split("</p>").next()).ok_or("alerte")?)
}

/// De la demande à la fiche corrigée, et retour : ce qui est écrit se lit dans le panneau, échappé.
#[tokio::test]
async fn ac_p1_t16_card_edited_from_the_request() -> R<()> {
    let b = bench().await?;
    let request = format!("/c/WS-{}", b.number);
    let (_, page) = get(&b.app, &request, &b.agent).await?;
    assert!(page.contains(&format!(r#"href="{request}/contact""#)));
    assert!(!page.contains("fiche-notes") && !page.contains("<dt>Mosquée</dt>"), "rien de vide n'est montré");
    let html = b.open().await?;
    assert!(html.contains(r#"value="Nadia B.""#) && !html.contains(r#"role="alert""#) && !html.contains(" selected"));

    let form = filled(&html, [" Nadia Benali ", "ar", "Mosquée <des> Lilas", "Imam.\r\n<b>Le soir</b> "])?;
    let (status, ..) = post(&b.app, b.number, "contact", &b.agent, form.clone(), false).await?;
    assert_eq!((status, b.card().await?.as_str()), (StatusCode::FORBIDDEN, "Nadia B.|-|-|-"), "sans CSRF");
    let (status, to, _) = b.send(form).await?;
    assert_eq!((status, to), (StatusCode::OK, Some(format!("{request}?fiche=edited"))));
    for (uri, said) in [(format!("{request}?fiche=edited"), true), (format!("{request}?fiche=x"), false)] {
        let (_, page) = get(&b.app, &uri, &b.agent).await?;
        assert_eq!(page.contains("La fiche contact est enregistrée."), said, "{uri}");
    }
    assert_eq!(b.card().await?, "Nadia Benali|ar|Mosquée <des> Lilas|Imam.\n<b>Le soir</b>");

    let (_, page) = get(&b.app, &request, &b.agent).await?;
    for wanted in [
        "Nadia Benali",
        "<dt>Parle</dt><dd>Arabe</dd>",
        "<dt>Mosquée</dt><dd><bdi>Mosquée &#60;des&#62; Lilas</bdi></dd>",
        "<p class=\"fiche-notes\" dir=\"auto\">Imam.\n&#60;b&#62;Le soir&#60;/b&#62;</p>",
    ] {
        assert!(page.contains(wanted), "{wanted}");
    }
    // Vider un champ l'efface.
    let html = b.open().await?;
    assert!(html.contains(r#"<option value="ar" lang="ar" selected>"#));
    let (status, ..) = b.send(filled(&html, ["", "", "", ""])?).await?;
    assert_eq!((status, b.card().await?.as_str()), (StatusCode::OK, "-|-|-|-"));
    Ok(())
}

/// Un nom venu d'un email, une langue hors de la liste et des notes trop longues (deux fiches réunies) restent tels quels tant que
/// l'agent n'y touche pas.
#[tokio::test]
async fn ac_p1_t16_card_untouched_fields_are_kept() -> R<()> {
    let b = bench().await?;
    let (name, notes) =
        (format!("Nadia\u{202e}\t{}", "n".repeat(90)), format!("un\ndeux\t\u{202e}{}", "م".repeat(6_000)));
    sqlx::query("UPDATE contacts SET display_name = $1, locale = 'wo', notes = $2")
        .bind(&name)
        .bind(&notes)
        .execute(&b.pool)
        .await?;
    let html = b.open().await?;
    assert!(html.contains(r#"<option value="wo" lang="wo" selected>WO</option>"#));
    let shown_name = name.replace('\u{202e}', "").replace('\t', " ");
    let shown_notes = notes.replace('\u{202e}', "").replace('\t', " ");
    assert!(html.contains(&shown_name) && html.contains(&shown_notes) && !html.contains('\u{202e}'));
    let (status, ..) = b.send(filled(&html, [&shown_name, "wo", "lilas", &shown_notes.replace('\n', "\r\n")])?).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(b.card().await?, format!("{name}|wo|lilas|{notes}"));
    Ok(())
}

/// Chaque refus dit pourquoi, marque le champ, garde la saisie, et n'écrit rien.
#[tokio::test]
async fn ac_p1_t16_card_refusals_keep_what_was_typed() -> R<()> {
    let b = bench().await?;
    let html = b.open().await?;
    let long = "é".repeat(2_001);
    for (fields, field, why) in [
        (["a\u{202e}b", "fr", "lilas", "note"], "name", "Ce nom"),
        (["Nadia", "xx", "lilas", "note"], "language", "Choisissez une langue"),
        (["Nadia", "fr", "a\nb", "note"], "mosque", "Cette mosquée"),
        (["Nadia", "fr", "lilas", &long], "notes", "trop longues"),
    ] {
        let (status, _, page) = b.send(filled(&html, fields)?).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{field}");
        assert!(alert(&page)?.contains(why) && !alert(&page)?.contains("href"), "{field}");
        let marked =
            page.split(&format!(r#" name="{field}""#)).nth(1).and_then(|rest| rest.split('>').next()).ok_or(field)?;
        assert!(marked.contains(r#"aria-invalid="true" aria-describedby="fiche-erreur"#), "{field} : {marked}");
        assert_eq!(page.matches("aria-invalid").count(), 1, "{field}");
        assert!(page.contains(r#"value="lilas""#) || field == "mosque", "{field}");
    }
    assert_eq!(b.card().await?, "Nadia B.|-|-|-");

    // Un collègue l'a corrigée entre-temps : renvoyer la même page reste refusé.
    sqlx::query("UPDATE contacts SET notes = 'du collègue'").execute(&b.pool).await?;
    let (status, _, page) = b.send(filled(&html, ["Nadia", "fr", "lilas", "ma note"])?).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        alert(&page)?.contains("a changé depuis")
            && alert(&page)?.contains(&format!(r#"href="/c/WS-{}/contact""#, b.number))
    );
    assert!(page.contains("ma note") && !page.contains("aria-invalid"));
    let (status, ..) = b.send(filled(&page, ["Nadia", "fr", "lilas", "ma note"])?).await?;
    assert_eq!(status, StatusCode::CONFLICT, "la page garde la révision qu'elle a lue");
    assert_eq!(b.card().await?, "Nadia B.|-|-|du collègue");

    // Fiche tenue par une fusion : l'agent peut réessayer.
    let html = b.open().await?;
    let mut held = b.pool.begin().await?;
    sqlx::query("SELECT 1 FROM contacts FOR UPDATE").execute(&mut *held).await?;
    let (status, _, page) = b.send(filled(&html, ["Nadia", "fr", "lilas", "ma note"])?).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(alert(&page)?.contains("en cours d’utilisation") && !alert(&page)?.contains("href"));
    held.rollback().await?;
    Ok(())
}

/// L'observateur lit la fiche sans la corriger ; une fiche effacée ou une demande inconnue n'a pas de page ; une panne n'est pas
/// une fiche introuvable.
#[tokio::test]
async fn ac_p1_t16_card_needs_the_right_and_a_living_card() -> R<()> {
    let b = bench().await?;
    sqlx::query("UPDATE contacts SET notes = 'imam'").execute(&b.pool).await?;
    let form = filled(&b.open().await?, ["Nadia", "", "", ""])?;
    let viewer = signed_in(&b.app, &b.pool, "v@example.org", "viewer").await?;
    let (request, card) = (format!("/c/WS-{}", b.number), format!("/c/WS-{}/contact", b.number));
    let (_, page) = get(&b.app, &request, &viewer).await?;
    assert!(page.contains(">imam</p>") && !page.contains(&card));
    assert_eq!(get(&b.app, &card, &viewer).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(post(&b.app, b.number, "contact", &viewer, form.clone(), true).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(b.send("name=x".into()).await?.0, StatusCode::BAD_REQUEST);
    for unknown in ["/c/WS-9999/contact", "/c/n-importe/contact"] {
        assert_eq!(get(&b.app, unknown, &b.agent).await?.0, StatusCode::NOT_FOUND);
    }
    assert_eq!(b.card().await?, "Nadia B.|-|-|imam");

    sqlx::query("INSERT INTO erasure_followups (contact_id, queued_at) SELECT id, now() FROM contacts")
        .execute(&b.pool)
        .await?;
    assert!(!get(&b.app, &request, &b.agent).await?.1.contains(&card), "effacement en cours");
    assert_eq!(get(&b.app, &card, &b.agent).await?.0, StatusCode::NOT_FOUND);
    sqlx::query("DELETE FROM erasure_followups").execute(&b.pool).await?;

    let gone = self::request(&b.pool, "Partie", "p@example.net").await?;
    sqlx::query("SELECT erase_contact(id, now()) FROM contacts WHERE display_name = 'Partie'").execute(&b.pool).await?;
    let (_, page) = get(&b.app, &format!("/c/WS-{gone}"), &b.agent).await?;
    assert!(!page.contains(&format!("/c/WS-{gone}/contact")));
    assert_eq!(get(&b.app, &format!("/c/WS-{gone}/contact"), &b.agent).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(post(&b.app, gone, "contact", &b.agent, form.clone(), true).await?.0, StatusCode::NOT_FOUND);

    sqlx::query("ALTER TABLE erasure_followups RENAME TO erasure_followups_x").execute(&b.pool).await?;
    assert_eq!(get(&b.app, &card, &b.agent).await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(b.send(form).await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}

/// Droit retiré pendant l'envoi : 403, rien d'écrit (AC-RBAC-6-4).
#[tokio::test]
async fn ac_p2_t39_card_refused_when_the_right_is_lost() -> R<()> {
    let b = bench().await?;
    let form = filled(&b.open().await?, ["Nadia", "fr", "lilas", "note"])?;
    let mut removal = b.pool.begin().await?;
    sqlx::query("UPDATE agents SET role = 'viewer'").execute(&mut *removal).await?;
    let (sent, committed) = tokio::join!(b.send(form), release(&b.pool, removal));
    committed?;
    assert_eq!(sent?.0, StatusCode::FORBIDDEN);
    assert_eq!(b.card().await?, "Nadia B.|-|-|-");
    Ok(())
}

/// Valide `removal` quand le geste l'attend, et pas avant : la base montre l'attente.
async fn release(pool: &PgPool, removal: sqlx::Transaction<'static, sqlx::Postgres>) -> R<()> {
    testkit::db::wait_for_locks(pool, 1).await?;
    Ok(removal.commit().await?)
}
