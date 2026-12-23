//! P1-T21b (direction cible, `docs/design/CIBLE.md`) : coquille en trois zones, volet de la file avec son compte, trois onglets et deux signes.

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
async fn conversation(pool: &PgPool, name: &str, subject: &str, status: &str, priority: &str) -> R<i64> {
    let number: i64 = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ($1) RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'c' || gen_random_uuid() || '@example.net', id FROM c)
         INSERT INTO conversations (contact_id, channel, subject, status, status_since, snoozed_until, status_by_kind, priority)
         SELECT id, 'email', $2, $3::conv_status, now(), CASE WHEN $3 = 'snoozed' THEN now() + interval '1 day' END,
                CASE WHEN $3 IN ('resolved', 'spam') THEN 'system' END, $4::conv_priority
         FROM c RETURNING number",
    )
    .bind(name)
    .bind(subject)
    .bind(status)
    .bind(priority)
    .fetch_one(pool)
    .await?;
    Ok(number)
}

/// Brouillon non vide de l'agent `agent` sur la demande `number` : une réponse est prête, pas encore envoyée.
async fn draft(pool: &PgPool, number: i64, agent: AgentId) -> R<()> {
    sqlx::query(
        "INSERT INTO drafts (conversation_id, agent_id, body, base_version, updated_at)
         SELECT id, $2::uuid, 'Bonjour', version, now() FROM conversations WHERE number = $1",
    )
    .bind(number)
    .bind(agent.to_string())
    .execute(pool)
    .await?;
    Ok(())
}

async fn assign(pool: &PgPool, number: i64, agent: AgentId) -> R<()> {
    sqlx::query("UPDATE conversations SET assignee_id = $2::uuid WHERE number = $1")
        .bind(number)
        .bind(agent.to_string())
        .execute(pool)
        .await?;
    Ok(())
}

/// Le fragment `<li class="conversation"…>` de la conversation dont le sujet est `subject`.
fn row<'a>(html: &'a str, subject: &str) -> Result<&'a str, String> {
    let found = html.split("<li class=\"conversation\"").skip(1).find(|f| f.contains(&format!("<bdi>{subject}</bdi>")));
    found.and_then(|f| f.split("</li>").next()).ok_or_else(|| format!("ligne introuvable pour {subject}"))
}

/// P1-T22c (DIRECTION §2) : une icône et un mot par entrée de la navigation, dans l'ordre ; la liste porte trois
/// onglets pour « À moi » et « Toutes » et aucun ailleurs ; une vue n'a qu'une place dans la page.
#[tokio::test]
async fn ac_p1_t22_navigation_and_tabs() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (me, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    for (subject, status) in [("un", "open"), ("deux", "open"), ("trois", "pending")] {
        let n = conversation(&pool, "Nadia", subject, status, "normal").await?;
        assign(&pool, n, me).await?;
    }
    conversation(&pool, "Omar", "libre", "open", "normal").await?;
    let (_, html) = get(&app, "/inbox?view=mine-pending", &cookie).await?;
    let link = |html: &str, id: &str| -> Result<String, String> {
        let rest = html.split(&format!("<a id=\"{id}\"")).nth(1).ok_or_else(|| format!("{id} absent : {html}"))?;
        Ok(rest.split("</a>").next().unwrap_or_default().to_owned())
    };
    // La navigation compte ce qui est à traiter ; « Toutes » n'a pas de nombre, elle ne demande rien.
    for (id, count) in
        [("view-mine", Some(2)), ("view-unassigned", Some(1)), ("view-mentions", None), ("view-open", None)]
    {
        let entry = link(&html, id)?;
        assert!(entry.contains(&format!("waqf-icons.svg#{id}\"")), "une icône : {entry}");
        let shown = count.map(|n| format!("<span class=\"count\">{n}</span>"));
        assert_eq!(entry.contains("class=\"count\""), shown.is_some(), "{entry}");
        assert!(shown.is_none_or(|shown| entry.contains(&shown)), "{entry}");
    }
    // L'onglet ouvert est la page courante ; l'entrée qui le contient est marquée sans prendre sa place.
    assert!(
        link(&html, "tab-mine-pending")?.contains("aria-current=\"page\">En attente <span class=\"count\">1</span>")
    );
    assert!(link(&html, "view-mine")?.contains("aria-current=\"true\""));
    assert!(!link(&html, "tab-mine")?.contains("aria-current"), "{html}");
    assert!(!link(&html, "view-open")?.contains("aria-current"), "{html}");
    assert!(html.contains("<h2 id=\"list-title\">À moi</h2>"), "{html}");
    assert!(html.contains("<bdi>trois</bdi>") && !html.contains("<bdi>un</bdi>"), "{html}");
    let (_, all) = get(&app, "/inbox?view=open", &cookie).await?;
    for id in ["tab-open", "tab-pending", "tab-snoozed"] {
        link(&all, id)?;
    }
    assert!(!all.contains("id=\"tab-mine\""), "les onglets d'une seule entrée : {all}");
    // L'entrée de la navigation et son premier onglet mènent à la même vue ; les autres onglets n'ont qu'un lien.
    for (view, links) in [("open", 2), ("pending", 1), ("snoozed", 1), ("mine", 1)] {
        assert_eq!(all.matches(&format!(" href=\"/inbox?view={view}\"")).count(), links, "{view}");
    }
    for view in ["unassigned", "mentions", "resolved", "spam", "late"] {
        let (_, html) = get(&app, &format!("/inbox?view={view}"), &cookie).await?;
        assert!(!html.contains("class=\"liste-onglets\""), "{view} : {html}");
        assert_eq!(html.matches("aria-current=\"page\"").count(), 1, "{view}");
        assert_eq!(html.matches(&format!(" href=\"/inbox?view={view}\"")).count(), 1, "{view} : une seule place");
    }
    // Le bouton replie la liste, jamais la navigation.
    assert!(html.contains("id=\"volet-fold\" aria-expanded=\"true\" aria-controls=\"liste\""), "{html}");
    Ok(())
}

/// La ligne dit en toutes lettres ce qui est prioritaire et là où mon brouillon attend (P1-T22c) ; rien sur les autres.
#[tokio::test]
async fn ac_p1_t21_row_signs_priority_and_ready() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (me, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let (other, _) = signed_in(&pool, "b@example.org", "agent").await?;
    let urgent = conversation(&pool, "Omar", "sujet-urgent", "open", "urgent").await?;
    let ready = conversation(&pool, "Nadia", "sujet-pret", "open", "normal").await?;
    let theirs = conversation(&pool, "Samia", "sujet-autre", "open", "high").await?;
    for n in [urgent, ready] {
        assign(&pool, n, me).await?;
    }
    draft(&pool, ready, me).await?;
    draft(&pool, theirs, other).await?;
    // Relecture : le brouillon d'un collègue sur une demande qui m'est assignée ne compte pas pour moi ; un brouillon
    // déjà envoyé (`body` nul) non plus ; une demande résolue n'est plus dans ma file, même prioritaire.
    let mine_theirs = conversation(&pool, "Bilal", "sujet-collegue", "open", "normal").await?;
    assign(&pool, mine_theirs, me).await?;
    draft(&pool, mine_theirs, other).await?;
    let sent = conversation(&pool, "Hind", "sujet-envoye", "open", "normal").await?;
    assign(&pool, sent, me).await?;
    draft(&pool, sent, me).await?;
    sqlx::query(
        "UPDATE drafts SET body = NULL WHERE conversation_id = (SELECT id FROM conversations WHERE number = $1)",
    )
    .bind(sent)
    .execute(&pool)
    .await?;
    let done = conversation(&pool, "Yanis", "sujet-resolu", "resolved", "urgent").await?;
    assign(&pool, done, me).await?;
    let (_, html) = get(&app, "/inbox?view=open", &cookie).await?;
    let pri = "<span class=\"mark mark-priority\">";
    let pret = "<span class=\"mark mark-ready\">Mon brouillon</span>";
    let line = row(&html, "sujet-urgent")?;
    assert!(line.contains(&format!("{pri}Priorité urgente</span>")) && !line.contains(pret), "{line}");
    let line = row(&html, "sujet-pret")?;
    assert!(line.contains(pret) && !line.contains("mark-priority"), "{line}");
    // Le brouillon d'un collègue n'est pas une réponse prête pour moi.
    for subject in ["sujet-collegue", "sujet-envoye"] {
        assert!(!row(&html, subject)?.contains("mark-ready"), "{subject}");
    }
    let line = row(&html, "sujet-autre")?;
    assert!(line.contains(&format!("{pri}Priorité haute</span>")) && !line.contains("mark-ready"), "{line}");
    Ok(())
}
