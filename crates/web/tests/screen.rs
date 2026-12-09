//! P1-T8d (maquette du 7 déc. 2026) : écran en quatre zones. Commit 1 : zone des vues et liste épurée, sur une vraie base.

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
    };
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router(settings, pool.clone(), clock)?)
}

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

/// Une conversation `subject` du contact `name`, statut et priorité donnés ; renvoie son numéro.
async fn conversation(
    pool: &PgPool,
    name: &str,
    subject: &str,
    status: &str,
    priority: &str,
    sensitive: bool,
) -> R<i64> {
    let number: i64 = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ($1) RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'c' || gen_random_uuid() || '@example.net', id FROM c)
         INSERT INTO conversations (contact_id, channel, subject, status, status_since, snoozed_until, status_by_kind, priority, sensitive)
         SELECT id, 'email', $2, $3::conv_status, now(), CASE WHEN $3 = 'snoozed' THEN now() + interval '1 day' END,
                CASE WHEN $3 IN ('resolved', 'spam') THEN 'system' END, $4::conv_priority, $5
         FROM c RETURNING number",
    )
    .bind(name)
    .bind(subject)
    .bind(status)
    .bind(priority)
    .bind(sensitive)
    .fetch_one(pool)
    .await?;
    Ok(number)
}

async fn message(pool: &PgPool, number: i64, kind: &str, body: &str) -> R<()> {
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, author_agent_id, body_text, delivery)
         SELECT c.id, $2::message_kind, CASE WHEN $2 = 'inbound' THEN c.contact_id END,
                CASE WHEN $2 <> 'inbound' THEN (SELECT id FROM agents LIMIT 1) END, $3,
                CASE WHEN $2 = 'public_reply' THEN 'sent' ELSE 'none' END::message_delivery
         FROM conversations c WHERE c.number = $1",
    )
    .bind(number)
    .bind(kind)
    .bind(body)
    .execute(pool)
    .await?;
    Ok(())
}

/// Marques de l'email reçu : `suspicion` non vide et/ou `sender_mismatch`, et dossier des indésirables.
async fn flag_last(pool: &PgPool, number: i64, suspicion: &str, mismatch: bool, junk: bool) -> R<()> {
    sqlx::query(
        "INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, suspicion,
                                 sender_mismatch, category, from_junk)
         SELECT m.id, sha256(convert_to(m.id::text, 'UTF8')), sha256(convert_to(m.id::text || 'r', 'UTF8')),
                'intrus@example.com', '{}', $2::text[], $3, 'human', $4
         FROM messages m JOIN conversations c ON c.id = m.conversation_id
         WHERE c.number = $1 AND m.kind = 'inbound' ORDER BY m.created_at DESC, m.id DESC LIMIT 1",
    )
    .bind(number)
    .bind(suspicion)
    .bind(mismatch)
    .bind(junk)
    .execute(pool)
    .await?;
    Ok(())
}

/// Dernière activité à `NOW` moins `ago_secs`.
async fn touched(pool: &PgPool, number: i64, ago_secs: i64) -> R<()> {
    sqlx::query("UPDATE conversations SET updated_at = to_timestamp($2::float8) WHERE number = $1")
        .bind(number)
        .bind((NOW / 1_000_000 - ago_secs) as f64)
        .execute(pool)
        .await?;
    Ok(())
}

/// Le fragment `<li class="conversation"…>` de la conversation dont le sujet est `subject`.
fn row<'a>(html: &'a str, subject: &str) -> Result<&'a str, String> {
    let found = html.split("<li class=\"conversation\"").skip(1).find(|f| f.contains(&format!("<bdi>{subject}</bdi>")));
    found.and_then(|f| f.split("</li>").next()).ok_or_else(|| format!("ligne introuvable pour {subject}"))
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8d_list_shows_only_exceptions(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    // Ordinaire : ouverte, priorité normale, le contact a écrit en dernier.
    let plain = conversation(&pool, "Nadia", "sujet-ordinaire", "open", "normal", false).await?;
    message(&pool, plain, "inbound", "Salam").await?;
    touched(&pool, plain, 12 * 60).await?;
    // Réponse déjà donnée : rien n'est attendu, le nom n'est pas en gras.
    let answered = conversation(&pool, "Bilal", "sujet-repondu", "open", "normal", false).await?;
    message(&pool, answered, "inbound", "question").await?;
    message(&pool, answered, "public_reply", "réponse").await?;
    // Suspect ET expéditeur différent : une seule marque. Plus un courrier indésirable.
    let odd = conversation(&pool, "Karim", "sujet-suspect", "open", "high", false).await?;
    message(&pool, odd, "inbound", "Urgent").await?;
    flag_last(&pool, odd, "{dmarc_not_pass}", true, true).await?;
    // Priorité basse : pas de marque. Statut « en attente » : marque de statut.
    let pending = conversation(&pool, "Samia", "sujet-attente", "pending", "low", false).await?;
    message(&pool, pending, "inbound", "Merci").await?;
    let urgent = conversation(&pool, "Omar", "sujet-urgent", "open", "urgent", false).await?;
    message(&pool, urgent, "inbound", "Vite").await?;

    let (_, open) = get(&app, "/inbox?view=open", &cookie).await?;
    let line = row(&open, "sujet-ordinaire")?;
    assert!(!line.contains("Ouverte") && !line.contains("badge"), "aucun badge pour une ligne ordinaire : {line}");
    assert!(!line.contains("class=\"mark"), "aucune marque : {line}");
    assert!(line.contains("class=\"conv-name is-awaiting\""), "gras si la réponse est attendue : {line}");
    assert!(
        line.contains("<span class=\"visually-hidden\"> Réponse attendue</span>"),
        "texte pour lecteur d'écran : {line}"
    );
    assert!(line.contains("<span class=\"avatar\" aria-hidden=\"true\">N</span>"), "initiale du contact : {line}");
    assert!(line.contains(">12 min</time>"), "heure relative : {line}");
    assert!(!line.contains("<time dir="), "une durée n'est pas une date : pas de dir : {line}");
    assert!(line.contains("title=\"") && line.contains(" UTC\""), "date complète en infobulle : {line}");
    assert!(!open.contains("Réponse attendue</span></p>"), "plus de badge « Réponse attendue »");

    let line = row(&open, "sujet-repondu")?;
    assert!(line.contains("class=\"conv-name\"") && !line.contains("is-awaiting"), "normal si répondu : {line}");
    assert!(!line.contains("visually-hidden"), "{line}");

    let line = row(&open, "sujet-suspect")?;
    assert_eq!(line.matches("Expéditeur non vérifié").count(), 1, "une seule marque pour suspect + différent : {line}");
    assert!(line.contains("Courrier indésirable") && line.contains("Priorité haute"), "{line}");
    assert_eq!(line.matches("class=\"mark").count(), 3, "{line}");
    assert!(!line.contains("Suspect") && !line.contains("Expéditeur différent"), "anciennes marques retirées : {line}");

    assert!(row(&open, "sujet-urgent")?.contains("Priorité urgente"));
    let (_, pending_view) = get(&app, "/inbox?view=pending", &cookie).await?;
    let line = row(&pending_view, "sujet-attente")?;
    assert!(line.contains(">En attente<"), "statut affiché s'il n'est pas « ouverte » : {line}");
    assert!(!line.contains("Priorité"), "priorité basse : pas de marque : {line}");
    assert!(!line.contains("is-awaiting"), "en attente du contact : aucune réponse attendue de notre part : {line}");
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8d_sensitive_row_hides_preview(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "admin").await?;
    let n = conversation(&pool, "Association", "sujet-sensible", "open", "normal", true).await?;
    message(&pool, n, "inbound", "contenu-confidentiel").await?;
    let (_, html) = get(&app, "/inbox?view=open", &agent).await?;
    let line = row(&html, "sujet-sensible")?;
    assert!(line.contains("Sensible, aperçu masqué") && !line.contains("class=\"preview\""), "{line}");
    assert!(!html.contains("contenu-confidentiel"), "{html}");
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8d_relative_time_rendered(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    for (subject, ago) in [("t-now", 10), ("t-hours", 3 * 3600 + 5), ("t-old", 40 * 86_400)] {
        let n = conversation(&pool, "Nadia", subject, "open", "normal", false).await?;
        touched(&pool, n, ago).await?;
    }
    let (_, html) = get(&app, "/inbox?view=open", &cookie).await?;
    assert!(
        row(&html, "t-now")?.contains(">à l&#39;instant</time>")
            || row(&html, "t-now")?.contains(">à l'instant</time>")
    );
    assert!(row(&html, "t-hours")?.contains(">3 h</time>"), "{}", row(&html, "t-hours")?);
    // 40 jours avant le 2026-11-30 : 2026-10-21 (date UTC, sans heure).
    assert!(row(&html, "t-old")?.contains(">2026-10-21</time>"), "{}", row(&html, "t-old")?);
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8d_views_grouped_with_counts(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let (_, viewer) = signed_in(&pool, "v@example.org", "viewer").await?;
    conversation(&pool, "Nadia", "libre", "open", "normal", false).await?;
    conversation(&pool, "Nadia", "sensible", "open", "normal", true).await?;
    let (_, html) = get(&app, "/inbox?view=pending", &agent).await?;
    let at = |needle: &str| html.find(needle).ok_or_else(|| format!("{needle} absent : {html}"));
    // Premier groupe : Ma boîte, Non assignées, Toutes ouvertes ; second groupe titré « Vues » : le reste.
    let order = [
        "view=mine\"",
        "view=unassigned\"",
        "view=open\"",
        ">Vues<",
        "view=pending\"",
        "view=sensitive\"",
        "view=resolved\"",
        "view=spam\"",
    ];
    let positions = order.iter().map(|needle| at(needle)).collect::<Result<Vec<_>, _>>()?;
    assert!(positions.windows(2).all(|w| w[0] < w[1]), "ordre des vues : {positions:?}");
    assert!(html.contains("Boîte de réception"), "titre de la zone");
    assert_eq!(html.matches("aria-current=\"page\"").count(), 1, "une seule vue courante");
    assert!(
        html.contains("<a id=\"view-pending\" href=\"/inbox?view=pending\" aria-current=\"page\">"),
        "vue courante : {html}"
    );
    assert!(html.contains("Ma boîte") && html.contains("En attente du contact") && html.contains("Toutes ouvertes"));
    assert!(html.contains("<span class=\"count\">1</span>"), "compteur : {html}");
    assert!(html.contains("Aïcha"), "nom de l'agent connecté en bas de la zone");
    assert!(html.contains("id=\"shortcuts-open\""), "bouton des raccourcis");
    let (_, html) = get(&app, "/inbox?view=open", &viewer).await?;
    assert!(!html.contains("view=sensitive") && html.contains("view=spam"), "un viewer ne voit pas Sensibles");
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8d_empty_main_zone_and_single_main(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    for (lang, phrase) in [("fr", "Choisissez une demande dans la liste"), ("en", "Choose a request from the list")] {
        let req =
            Request::get("/inbox?view=open").header(header::COOKIE, &cookie).header(header::ACCEPT_LANGUAGE, lang);
        let res = app.clone().oneshot(req.body(Body::empty())?).await?;
        let html = String::from_utf8_lossy(&to_bytes(res.into_body(), 1 << 22).await?).into_owned();
        assert!(html.contains(phrase), "{lang} : {html}");
        assert_eq!(html.matches("<main id=\"main\"").count(), 1);
        assert_eq!(html.matches("<h1").count(), 1, "un seul titre de niveau 1");
    }
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8d_row_links_keep_view(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let n = conversation(&pool, "Nadia", "en-attente", "pending", "normal", false).await?;
    let o = conversation(&pool, "Nadia", "ouverte", "open", "normal", false).await?;
    let (_, html) = get(&app, "/inbox?view=pending", &cookie).await?;
    assert!(row(&html, "en-attente")?.contains(&format!("href=\"/c/WS-{n}?view=pending\"")), "{html}");
    let (_, html) = get(&app, "/inbox?view=open", &cookie).await?;
    assert!(row(&html, "ouverte")?.contains(&format!("href=\"/c/WS-{o}?view=open\"")), "{html}");
    assert_eq!(row(&html, "ouverte")?.matches("<a ").count(), 1, "un seul lien par ligne (lien étiré)");
    Ok(())
}

/// Heure relative en arabe (« 4 س ») : pas de `dir="ltr"` (le texte s'afficherait à l'envers) ; une date, elle, reste en `ltr`.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8d_relative_time_has_no_ltr_in_arabic(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    for (subject, ago) in [("t-hours", 4 * 3600 + 5), ("t-old", 40 * 86_400)] {
        let n = conversation(&pool, "Nadia", subject, "open", "normal", false).await?;
        touched(&pool, n, ago).await?;
    }
    let req = Request::get("/inbox?view=open").header(header::COOKIE, &cookie).header(header::ACCEPT_LANGUAGE, "ar");
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let html = String::from_utf8_lossy(&to_bytes(res.into_body(), 1 << 22).await?).into_owned();
    let hours = row(&html, "t-hours")?;
    assert!(hours.contains(">4 س</time>") && !hours.contains("<time dir="), "{hours}");
    let old = row(&html, "t-old")?;
    assert!(old.contains("<time dir=\"ltr\" datetime=") && old.contains(">2026-10-21</time>"), "{old}");
    Ok(())
}
