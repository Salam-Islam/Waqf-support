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

/// Le volet porte le compte de ma file en grand, puis les trois onglets À moi, Libres, Toutes, dans cet ordre ; les
/// autres vues sont derrière « + » ; la liste est dans le volet ; un bouton le replie (touche `[`).
#[tokio::test]
async fn ac_p1_t21_volet_count_and_three_tabs() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (me, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    for subject in ["un", "deux", "trois"] {
        let n = conversation(&pool, "Nadia", subject, "open", "normal").await?;
        assign(&pool, n, me).await?;
    }
    conversation(&pool, "Omar", "libre", "open", "normal").await?;
    let (_, html) = get(&app, "/inbox?view=open", &cookie).await?;
    let volet = html.split("<section class=\"zone volet\"").nth(1).ok_or("volet absent")?;
    let volet = volet.split("</section>").next().unwrap_or_default();
    assert!(volet.contains("<p class=\"compte\"><b>3</b> dans ma file</p>"), "compte de ma file : {volet}");
    let at = |needle: &str| volet.find(needle).ok_or_else(|| format!("{needle} absent : {volet}"));
    let order = [
        "id=\"view-mine\"",
        "À moi",
        "id=\"view-unassigned\"",
        "Libres",
        "id=\"view-open\"",
        "Toutes",
        "<summary",
        "view=pending\"",
        "view=snoozed\"",
        "view=resolved\"",
        "view=spam\"",
        "<li class=\"conversation\"",
    ];
    let positions = order.iter().map(|needle| at(needle)).collect::<Result<Vec<_>, _>>()?;
    assert!(positions.windows(2).all(|w| w[0] < w[1]), "ordre : {positions:?}");
    assert!(volet.contains("<button type=\"button\" id=\"volet-fold\" aria-expanded=\"true\" aria-controls=\"volet\""));
    assert!(volet.contains("<kbd dir=\"ltr\">[</kbd>"), "la touche du volet est montrée : {volet}");
    // Trois zones : le volet, la demande, puis les détails ; plus de colonne des vues à part.
    assert!(!html.contains("zone-views") && !html.contains("zone-list"), "{html}");
    // Une vue secondaire en cours se lit sur le « + » qui la cache.
    let (_, html) = get(&app, "/inbox?view=resolved", &cookie).await?;
    assert!(html.contains("<summary class=\"ici\"><span aria-hidden=\"true\">+</span> Résolues<span"), "{html}");
    Ok(())
}

/// Deux signes seulement dans la file : prioritaire (carré tourné plein) et réponse prête (carré en pointillé), chacun
/// avec son texte pour les lecteurs d'écran ; le volet compte les miens de chaque sorte, et rien quand il n'y en a pas.
#[tokio::test]
async fn ac_p1_t21_row_signs_priority_and_ready() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (me, cookie) = signed_in(&pool, "a@example.org", "agent").await?;
    let (other, _) = signed_in(&pool, "b@example.org", "agent").await?;
    let (_, html) = get(&app, "/inbox?view=open", &cookie).await?;
    assert!(!html.contains("class=\"marques\""), "aucune marque sans demande : {html}");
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
    let pri = "<i class=\"s-pri\"></i><span class=\"visually-hidden\">";
    let pret = "<i class=\"s-pret\"></i><span class=\"visually-hidden\">Réponse prête</span>";
    let line = row(&html, "sujet-urgent")?;
    assert!(line.contains(&format!("{pri}Priorité urgente</span>")) && !line.contains(pret), "{line}");
    let line = row(&html, "sujet-pret")?;
    assert!(line.contains(pret) && !line.contains("s-pri"), "{line}");
    // Le brouillon d'un collègue n'est pas une réponse prête pour moi.
    for subject in ["sujet-collegue", "sujet-envoye"] {
        assert!(!row(&html, subject)?.contains("s-pret"), "{subject}");
    }
    let line = row(&html, "sujet-autre")?;
    assert!(line.contains(&format!("{pri}Priorité haute</span>")) && !line.contains("s-pret"), "{line}");
    assert!(
        html.contains("<p class=\"marques\"><span><i class=\"s-pri\"></i>Prioritaires 1</span><span><i class=\"s-pret\"></i>Réponses prêtes 1</span></p>"),
        "{html}"
    );
    Ok(())
}
