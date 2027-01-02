//! P1-T8d (maquette du 7 déc. 2026) : écran en quatre zones. Commit 2 : la conversation sur le même écran (liste, bulles, panneau de détails), sur une vraie base.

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

/// Une conversation du contact `contact` (créé au besoin par `new_contact`), `age_secs` avant `NOW` ; renvoie son numéro.
async fn conv(pool: &PgPool, contact: &str, subject: &str, status: &str, age_secs: i64) -> R<i64> {
    let number: i64 = sqlx::query_scalar(
        "INSERT INTO conversations (contact_id, channel, subject, status, status_since, status_by_kind, updated_at)
         SELECT $1::uuid, 'email', $2, $3::conv_status, now(), CASE WHEN $3 IN ('resolved', 'spam') THEN 'system' END,
                to_timestamp($4::float8)
         RETURNING number",
    )
    .bind(contact)
    .bind(subject)
    .bind(status)
    .bind((NOW / 1_000_000 - age_secs) as f64)
    .fetch_one(pool)
    .await?;
    Ok(number)
}

/// Un contact `name`, de l'adresse `address` (vérifiée ou non) ; renvoie son identifiant.
async fn new_contact(pool: &PgPool, name: &str, address: &str, verified: bool) -> R<String> {
    let id: String = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ($1) RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id, status) SELECT $2, id, CASE WHEN $3 THEN 'verified' ELSE 'unverified' END::email_status FROM c)
         SELECT id::text FROM c",
    )
    .bind(name)
    .bind(address)
    .bind(verified)
    .fetch_one(pool)
    .await?;
    Ok(id)
}

/// Un message de `kind` à `NOW - age_secs`, `delivery` pour une réponse ; `warned` : trois avertissements.
async fn msg(pool: &PgPool, number: i64, kind: &str, body: &str, age_secs: i64, delivery: &str, warned: bool) -> R<()> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, author_agent_id, body_text, delivery, created_at)
         SELECT c.id, $2::message_kind, CASE WHEN $2::text = 'inbound' THEN c.contact_id END,
                CASE WHEN $2 <> 'inbound' THEN (SELECT id FROM agents ORDER BY created_at LIMIT 1) END, $3, $4::message_delivery,
                to_timestamp($5::float8)
         FROM conversations c WHERE c.number = $1 RETURNING id::text",
    )
    .bind(number)
    .bind(kind)
    .bind(body)
    .bind(delivery)
    .bind((NOW / 1_000_000 - age_secs) as f64)
    .fetch_one(pool)
    .await?;
    if warned {
        sqlx::query(
            "INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, suspicion,
                                     sender_mismatch, category, from_junk)
             VALUES ($1::uuid, sha256(convert_to($1, 'UTF8')), sha256(convert_to($1 || 'r', 'UTF8')), 'intrus@example.com', '{}',
                     '{dmarc_not_pass,display_name_impersonation}', true, 'human', false)",
        )
        .bind(&id)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// Les messages reçus le sont par email, comme la réception l'écrit : sans `email_meta`, ils viennent du site (P1-T22q).
async fn by_email(pool: &PgPool) -> R<()> {
    sqlx::raw_sql(
        "INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category)
         SELECT id, sha256(convert_to(id::text, 'UTF8')), sha256(convert_to(id || 'r', 'UTF8')), 'membre@example.net', '{}', 'human'
         FROM messages m WHERE kind = 'inbound' AND NOT EXISTS (SELECT 1 FROM email_meta e WHERE e.message_id_pk = m.id)",
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// La page sans la palette de commandes (qui cite des libellés d'action sans qu'ils soient affichés).
fn without_palette(html: &str) -> String {
    match html
        .split_once("<dialog id=\"palette\"")
        .and_then(|(before, rest)| Some((before, rest.split_once("</dialog>")?.1)))
    {
        Some((before, after)) => format!("{before}{after}"),
        None => html.to_owned(),
    }
}

/// Les lignes `<li class="conversation"…>` de la page, dans l'ordre.
fn rows(html: &str) -> Vec<&str> {
    html.split("<li class=\"conversation\"").skip(1).filter_map(|f| f.split("</li>").next()).collect()
}

#[tokio::test]
async fn ac_p1_t8d_conversation_keeps_list() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "admin").await?;
    let (_, viewer) = signed_in(&pool, "v@example.org", "viewer").await?;
    let c = new_contact(&pool, "Nadia", "nadia@example.net", true).await?;
    let waiting = conv(&pool, &c, "sujet-attente", "pending", 600).await?;
    let open = conv(&pool, &c, "sujet-ouvert", "open", 700).await?;
    let other = conv(&pool, &c, "sujet-autre", "open", 800).await?;
    // La vue demandée reste affichée à côté de la conversation ; la ligne ouverte porte aria-current et son lien garde la vue.
    let (status, html) = get(&app, &format!("/c/WS-{waiting}?view=pending"), &agent).await?;
    assert_eq!(status, StatusCode::OK);
    let lines = rows(&html);
    assert_eq!(lines.len(), 1, "la vue « en attente » n'a qu'une demande : {html}");
    assert!(html.contains("<li class=\"conversation\" aria-current=\"true\">"), "{html}");
    assert!(
        html.contains("<a id=\"tab-pending\" href=\"/inbox?view=pending\" aria-current=\"page\">"),
        "vue courante : {html}"
    );
    assert_eq!(html.matches("<li class=\"conversation\" aria-current=\"true\">").count(), 1);
    // Vue absente ou invalide : « Toutes ouvertes » ; la ligne de la conversation ouverte y est marquée.
    for uri in [format!("/c/WS-{open}"), format!("/c/WS-{open}?view=zzz"), format!("/c/WS-{open}?view=")] {
        let (status, html) = get(&app, &uri, &agent).await?;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(html.contains("<a id=\"tab-open\" href=\"/inbox?view=open\" aria-current=\"page\">"), "{uri} : {html}");
        let marked: Vec<_> = html
            .split("<li class=\"conversation\"")
            .skip(1)
            .filter(|f| f.starts_with(" aria-current=\"true\""))
            .collect();
        assert_eq!(marked.len(), 1, "{uri}");
        assert!(marked.iter().all(|l| l.contains("sujet-ouvert")), "{uri} : la bonne ligne est marquée");
    }
    // Un viewer voit la même liste et ouvre toute demande (toute l'équipe voit tout, décision du 9 déc. 2026).
    let (status, html) = get(&app, &format!("/c/WS-{open}?view=open"), &viewer).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("sujet-ouvert") && html.contains("sujet-autre"), "{html}");
    assert_eq!(get(&app, &format!("/c/WS-{other}?view=open"), &viewer).await?.0, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t8d_bubbles_inbound_outbound() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let c = new_contact(&pool, "Imam Youssef", "imam@example.org", true).await?;
    let n = conv(&pool, &c, "Horaires", "open", 100).await?;
    msg(&pool, n, "inbound", "premier-message", 40 * 86_400, "none", false).await?;
    msg(&pool, n, "public_reply", "réponse-envoyée", 600, "sent", false).await?;
    msg(&pool, n, "inbound", "dernier-message", 120, "none", true).await?;
    msg(&pool, n, "public_reply", "réponse-échouée", 60, "failed", false).await?;
    let (_, page) = get(&app, &format!("/c/WS-{n}?view=open"), &agent).await?;
    // Seule la zone principale : la liste à côté montre déjà l'aperçu du dernier message.
    let html = page.split_once("<main id=\"main\">").map(|(_, main)| main).ok_or("zone principale")?;
    let at = |needle: &str| html.find(needle).ok_or_else(|| format!("{needle} absent : {html}"));
    let order = ["premier-message", "réponse-envoyée", "dernier-message", "réponse-échouée"];
    let positions = order.iter().map(|t| at(t)).collect::<Result<Vec<_>, _>>()?;
    assert!(positions.windows(2).all(|w| w[0] < w[1]), "ordre chronologique : {positions:?}");
    let articles: Vec<&str> = html.split("<article ").skip(1).filter_map(|a| a.split("</article>").next()).collect();
    assert_eq!(articles.len(), 4);
    let kinds: Vec<bool> = articles.iter().map(|a| a.starts_with("class=\"message message-inbound\"")).collect();
    assert_eq!(kinds, [true, false, true, false], "reçu au début, réponse de l'agent à la fin");
    assert!(articles.iter().all(|a| a.starts_with("class=\"message message-")));
    for a in &articles {
        assert!(a.contains("<div class=\"bubble\">") && a.contains("<p class=\"message-meta\">"), "{a}");
    }
    // Ligne d'auteur : auteur, heure seule (le jour est porté par le séparateur de jour), état d'envoi.
    assert!(articles[0].contains(">00:53 UTC</time>"), "{}", articles[0]);
    assert!(articles.iter().all(|a| !a.contains(" · ")), "plus de point médian entre auteur, heure et état");
    assert!(articles[1].contains("<bdi>Aïcha</bdi>") && articles[1].contains(">00:43 UTC</time>"), "{}", articles[1]);
    assert!(articles[1].contains("class=\"badge-delivery\">envoyée</span>"), "{}", articles[1]);
    assert!(
        articles[3].contains("badge badge-danger") && articles[3].contains("échec de l&#39;envoi"),
        "{}",
        articles[3]
    );
    assert!(articles.iter().all(|a| a.contains("<time dir=\"ltr\" datetime=\"20")));
    assert!(articles[0].contains("<bdi>Imam Youssef</bdi>"), "{}", articles[0]);
    // Avertissements : tous visibles, dans un seul encadré role="note" au-dessus de la bulle, une ligne chacun.
    let warned = articles[2];
    assert_eq!(warned.matches("role=\"note\"").count(), 1, "{warned}");
    let (note, bubble) = warned.split_once("<div class=\"bubble\">").ok_or("bulle")?;
    assert_eq!(note.matches("<p>").count(), 3, "trois avertissements, une ligne chacun : {note}");
    for text in ["Adresse réelle", "DMARC", "imite notre organisation"] {
        assert!(note.contains(text), "{text} : {note}");
    }
    assert!(!bubble.contains("role=\"note\"") && bubble.contains("dernier-message"));
    assert!(!articles[0].contains("role=\"note\"") && !articles[1].contains("role=\"note\""));
    Ok(())
}

/// P1-T8e : un séparateur par jour (UTC) avant le premier message de ce jour, « Aujourd'hui » pour le jour courant,
/// sans étoile depuis P1-T21c (le motif n'a que quatre places, CIBLE §5).
#[tokio::test]
async fn ac_p1_t8e_day_separators() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let c = new_contact(&pool, "Imam Youssef", "imam@example.org", true).await?;
    let n = conv(&pool, &c, "Horaires", "open", 100).await?;
    msg(&pool, n, "inbound", "premier-message", 40 * 86_400, "none", false).await?;
    msg(&pool, n, "public_reply", "réponse-envoyée", 600, "sent", false).await?;
    msg(&pool, n, "inbound", "dernier-message", 120, "none", false).await?;
    let (_, page) = get(&app, &format!("/c/WS-{n}?view=open"), &agent).await?;
    let html = page.split_once("<main id=\"main\">").map(|(_, main)| main).ok_or("zone principale")?;
    let at = |needle: &str| html.find(needle).ok_or_else(|| format!("{needle} absent : {html}"));
    let days: Vec<&str> = html.split("<p class=\"day\">").skip(1).filter_map(|d| d.split("</p>").next()).collect();
    assert_eq!(days.len(), 2, "trois messages sur deux jours : {days:?}");
    assert!(days[0].contains(r#"<time dir="ltr" datetime="2026-10-21">2026-10-21</time>"#), "{days:?}");
    assert!(days[1].contains("Aujourd'hui") || days[1].contains("Aujourd&#39;hui"), "{days:?}");
    assert!(days.iter().all(|d| !d.contains("khatim")), "{days:?}");
    let (first, today, second) = (at("premier-message")?, at("<p class=\"day\">Aujourd")?, at("réponse-envoyée")?);
    assert!(at("<p class=\"day\">")? < first && first < today && today < second && second < at("dernier-message")?);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t8d_details_panel() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (me, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let (_, viewer) = signed_in(&pool, "v@example.org", "viewer").await?;
    let verified = new_contact(&pool, "Nadia", "nadia@example.net", true).await?;
    let unverified = new_contact(&pool, "Bilal", "bilal@example.net", false).await?;
    let free = conv(&pool, &verified, "libre", "open", 60).await?;
    let taken = conv(&pool, &unverified, "pris", "open", 60).await?;
    sqlx::query("UPDATE conversations SET assignee_id = $2::uuid WHERE number = $1")
        .bind(taken)
        .bind(me.to_string())
        .execute(&pool)
        .await?;
    let done = conv(&pool, &verified, "close", "resolved", 60).await?;
    let (_, html) = get(&app, &format!("/c/WS-{free}?view=open"), &agent).await?;
    let (_, aside) = html.split_once("<details class=\"fiche\"").ok_or("panneau de détails absent")?;
    // Le statut est dans l'en-tête, plus dans le panneau (P1-T20 : chaque fait une fois).
    assert!(aside.contains(">Priorité</label>"), "{aside}");
    assert!(aside.contains("<dl"), "liste de définitions : {aside}");
    // Priorité et langue : envoyées seulement à l'envoi du formulaire (bouton « Enregistrer » à la
    // suite de la liste) : aucun envoi au changement de valeur (WCAG 3.2.2).
    for route in ["priority", "language"] {
        let form =
            aside.split(&format!("hx-post=\"/c/WS-{free}/{route}\"")).nth(1).ok_or(format!("formulaire {route}"))?;
        let form = form.split("</form>").next().ok_or("fin")?;
        // Le navigateur ne remet pas une valeur non enregistrée après un rechargement (sinon la liste montrerait une
        // valeur que la base n'a pas, sans bouton pour l'enregistrer).
        assert!(form.contains("autocomplete=\"off\""), "{route} : {form}");
        assert!(
            form.contains("name=\"version\"") && form.contains("<select") && form.contains("data-save-when-changed"),
            "{route} : {form}"
        );
        let (_, after_select) = form.split_once("</select>").ok_or("liste")?;
        assert!(after_select.contains("<button") && after_select.contains(">Enregistrer</button>"), "{route} : {form}");
    }
    assert!(!html.contains("hx-trigger=\"change") && !html.contains("delay:"), "aucun envoi au changement");
    // « Me l'assigner » : sans assigné, avec sa propre identité ; absent si quelqu'un est assigné.
    let header = between(&html, "<header class=\"conv-header\">", "</header>")?;
    let own = header.split("Me l").next().ok_or("bouton")?;
    assert!(
        own.rsplit("<form").next().is_some_and(|f| f.contains(&format!("value=\"{me}\"")) && f.contains("/assign")),
        "{own}"
    );
    let (_, html) = get(&app, &format!("/c/WS-{taken}?view=open"), &agent).await?;
    assert!(!html.contains("Me l&#39;assigner") && !html.contains("Me l'assigner"), "déjà assignée");
    // L'état de l'adresse ne se dit que s'il y a un problème, à côté du nom (P1-T21c, CIBLE §2 principe 6).
    assert!(html.contains("adresse non confirmée") && !html.contains("Adresse vérifiée"), "{html}");
    let (_, html) = get(&app, &format!("/c/WS-{free}?view=open"), &agent).await?;
    assert!(!html.contains("Adresse vérifiée") && !html.contains("adresse non confirmée"));
    assert!(html.contains("<bdi dir=\"ltr\">nadia@example.net</bdi>"));
    // P1-T22b : tous les gestes sur la demande sont dans l'en-tête, nommés en toutes lettres ; 1 jour porte le raccourci z,
    // « Résoudre » le raccourci e ; le panneau de droite n'en a aucun.
    let page = without_palette(&html);
    let (head, side) = page.split_once("<details class=\"fiche\"").ok_or("panneau")?;
    for gesture in ["Passer à", "Mettre en pause", "Autres actions", "Classer en spam", "Résoudre"] {
        assert!(head.contains(gesture) && !side.contains(gesture), "{gesture} : {page}");
    }
    let one_day = r#"<button id="status-snooze" data-shortcut="z">1 jour</button>"#;
    assert!(head.contains(one_day) && head.contains("data-shortcut=\"e\""), "{head}");
    assert_eq!(head.matches("/status\"").count(), 7, "Résoudre, spam et les cinq délais de pause");
    let (_, html) = get(&app, &format!("/c/WS-{done}?view=open"), &agent).await?;
    assert!(html.contains(">Rouvrir</button>") && html.contains("class=\"menu autres vide\""), "{html}");
    // Un viewer : rien à modifier.
    let (_, html) = get(&app, &format!("/c/WS-{free}?view=open"), &viewer).await?;
    // Le menu du profil (langue, déconnexion : P1-T20d) concerne l'agent, pas la conversation : hors du contrôle.
    let html = match html.split_once("<details class=\"profile-menu\" data-menu>") {
        Some((before, rest)) => {
            let (menu, after) = rest.split_once("</details>").ok_or("fin du menu du profil")?;
            let posts = menu.matches("hx-post=").count();
            let allowed =
                menu.matches("hx-post=\"/preferences/language\"").count() + menu.matches("hx-post=\"/logout\"").count();
            assert_eq!((posts, allowed), (4, 4), "{menu}");
            format!("{before}{after}")
        }
        None => html,
    };
    // Sauf le battement de présence (P1-T11c), qui dit « consulte » sans agir sur la demande.
    let presence = format!(r#"<form id="presence" hx-morph-skip hx-post="/c/WS-{free}/presence" "#);
    let (before, after) = html.split_once(&presence).ok_or("battement de présence")?;
    let (beat, after) = after.split_once("</form>").ok_or("fin du battement")?;
    assert!(!beat.contains("<form") && beat.contains(r#"name="kind" value="viewing""#), "{beat}");
    let html = format!("{before}{after}");
    for forbidden in ["hx-post", "Me l&#39;assigner", "Autres actions", "<select"] {
        assert!(!html.contains(forbidden), "{forbidden} : {html}");
    }
    assert!(html.contains(">Priorité<") && html.contains("nadia@example.net"), "le viewer lit les détails");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t8d_recent_requests_same_contact() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "admin").await?;
    let nadia = new_contact(&pool, "Nadia", "nadia@example.net", true).await?;
    let other = new_contact(&pool, "Omar", "omar@example.net", true).await?;
    let current = conv(&pool, &nadia, "courante", "open", 10).await?;
    let mut older = Vec::new();
    for i in 0..7 {
        older.push(conv(&pool, &nadia, &format!("ancienne-{i}"), "resolved", 1_000 + i * 1_000).await?);
    }
    conv(&pool, &other, "autre-contact", "open", 20).await?;
    let admin_change = conv(&pool, &nadia, "changement-admin", "open", 500).await?;
    let (_, html) = get(&app, &format!("/c/WS-{current}?view=open"), &agent).await?;
    let (_, aside) = html.split_once("<details class=\"fiche\"").ok_or("panneau")?;
    assert!(aside.contains("Demandes récentes"), "{aside}");
    // Les demandes listées, sans le lien « Voir tout l'historique » (P1-T15b) qui suit la liste.
    let (_, list) = aside.split_once("<ul class=\"recent\">").ok_or("liste")?;
    let (list, _) = list.split_once("</ul>").ok_or("liste")?;
    let listed = list.matches("href=\"/c/WS-").count();
    assert_eq!(listed, 5, "au plus 5 : {aside}");
    assert!(!aside.contains(&format!("href=\"/c/WS-{current}\"")), "pas la conversation courante");
    assert!(!aside.contains("autre-contact"), "pas un autre contact");
    assert_eq!(aside.matches("?view=open\"").count(), listed, "chaque lien garde la vue de la liste : {aside}");
    // Les plus récentes d'abord, avec leur sujet : changement-admin (500 s), puis ancienne-0 (1 000 s), 1, 2, 3.
    assert!(aside.contains(&format!("WS-{admin_change}?view=open\"")), "{aside}");
    let positions: Vec<_> = ["changement-admin", "ancienne-0", "ancienne-1", "ancienne-2", "ancienne-3"]
        .iter()
        .filter_map(|s| aside.find(s))
        .collect();
    assert_eq!(positions.len(), 5, "{aside}");
    assert!(positions.windows(2).all(|w| w[0] < w[1]) && !aside.contains("ancienne-4"), "{aside}");
    assert!(aside.contains("Résolue"), "statut de chaque demande : {aside}");
    // Sans autre demande : la section est absente.
    let alone = new_contact(&pool, "Seule", "seule@example.net", true).await?;
    let n = conv(&pool, &alone, "unique", "open", 10).await?;
    let (_, html) = get(&app, &format!("/c/WS-{n}?view=open"), &agent).await?;
    assert!(!html.contains("Demandes récentes"));
    let _ = older;
    Ok(())
}

#[tokio::test]
async fn ac_p1_t8d_no_fake_controls() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let c = new_contact(&pool, "Nadia", "nadia@example.net", true).await?;
    let n = conv(&pool, &c, "Horaires", "open", 60).await?;
    msg(&pool, n, "inbound", "Salam", 60, "none", false).await?;
    let (_, html) = get(&app, &format!("/c/WS-{n}?view=open"), &agent).await?;
    // « Note interne » et « Ajouter la note » existent depuis P1-T10.
    for fake in ["Ctrl+K", "Macros"] {
        assert!(!html.contains(fake), "{fake} n'existe pas encore : {html}");
    }
    // Zone de réponse : étiquette masquée mais présente, destinataire sur sa ligne (P1-T20), bouton « Envoyer ».
    assert!(html.contains("<label class=\"visually-hidden\" for=\"reply-body\">"), "{html}");
    assert!(
        html.contains(
            "<p class=\"reply-recipient\" id=\"reply-recipient\">À <bdi dir=\"ltr\">nadia@example.net</bdi></p>"
        ),
        "{html}"
    );
    assert!(html.contains("placeholder=\"Votre réponse…\""), "{html}");
    assert!(html.contains("<button class=\"btn\" aria-keyshortcuts=\"Control+Enter Meta+Enter\" title=\"Envoyer (Ctrl Entrée)\">Envoyer</button>"), "{html}");
    Ok(())
}

/// Les `<article …>` de la zone principale, dans l'ordre.
/// L'identifiant de chaque message (`id="msg-…"`, P1-T8c) est retiré : les assertions portent sur le reste.
fn articles(page: &str) -> Vec<String> {
    let main = page.split_once("<main id=\"main\">").map_or(page, |(_, main)| main);
    let unnamed = |a: &str| match a.split_once(" id=\"msg-") {
        Some((before, after)) => after.split_once('"').map_or(a.to_owned(), |(_, rest)| format!("{before}{rest}")),
        None => a.to_owned(),
    };
    main.split("<article ").skip(1).filter_map(|a| a.split("</article>").next()).map(unnamed).collect()
}

/// P1-T19b : le texte d'un message devient paragraphes, listes et liens fabriqués par nous ; rien de ce qui est reçu
/// n'est interprété. Un lien s'ouvre dans un autre onglet, sans référent, et son texte est son adresse.
#[tokio::test]
async fn ac_p1_t19_message_text_is_formatted() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let c = new_contact(&pool, "Imam Youssef", "imam@example.org", true).await?;
    let n = conv(&pool, &c, "Horaires", "open", 100).await?;
    let body = "Salam,\nvoici <b>deux</b> points :\n\n- un\n- deux\n\n1. ouvrir\n2. régler\n\nVoir https://example.org/aide?page=2.";
    msg(&pool, n, "inbound", body, 120, "none", false).await?;
    let (_, page) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    let all = articles(&page);
    let a = all.first().ok_or("message")?;
    assert!(a.contains("<p dir=\"auto\">Salam,<br>voici "), "{a}");
    assert!(
        !a.contains("<b>") && (a.contains("&#60;b&#62;deux") || a.contains("&lt;b&gt;deux")),
        "balise reçue échappée : {a}"
    );
    assert!(a.contains("<ul dir=\"auto\"><li>un</li><li>deux</li></ul>"), "{a}");
    assert!(a.contains("<ol dir=\"auto\"><li>ouvrir</li><li>régler</li></ol>"), "{a}");
    let link = "<a href=\"https://example.org/aide?page=2\" target=\"_blank\" rel=\"noopener noreferrer\"><bdi dir=\"ltr\">https://example.org/aide?page=2</bdi></a>.";
    assert!(a.contains(link), "{a}");
    assert!(!a.contains("<pre"), "plus de bloc de texte brut pour le message affiché : {a}");
    Ok(())
}

/// P1-T19b : dans un message signalé (expéditeur douteux), une adresse reste du texte : aucun lien à cliquer.
#[tokio::test]
async fn ac_p1_t19_flagged_message_has_no_clickable_link() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let c = new_contact(&pool, "Imam Youssef", "imam@example.org", true).await?;
    let n = conv(&pool, &c, "Horaires", "open", 100).await?;
    msg(&pool, n, "inbound", "Cliquez sur https://example.org/piege vite", 120, "none", true).await?;
    let (_, page) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    let all = articles(&page);
    let a = all.first().ok_or("message")?;
    assert!(a.contains("role=\"note\""), "le message est bien signalé : {a}");
    assert!(!a.contains("<a "), "{a}");
    assert!(a.contains("Cliquez sur <bdi dir=\"ltr\">https://example.org/piege</bdi> vite"), "{a}");
    Ok(())
}

/// P1-T19b : au-dessus du message, l'initiale, le nom, l'heure et le canal ; deux messages qui se suivent du même
/// auteur, le même jour, sont groupés (la classe `message-grouped` masque l'initiale et le nom du second).
#[tokio::test]
async fn ac_p1_t19_header_and_grouped_messages() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let c = new_contact(&pool, "imam Youssef", "imam@example.org", true).await?;
    let n = conv(&pool, &c, "Horaires", "open", 100).await?;
    msg(&pool, n, "inbound", "veille", 86_400 + 400, "none", false).await?;
    msg(&pool, n, "inbound", "premier", 400, "none", false).await?;
    msg(&pool, n, "inbound", "second", 300, "none", false).await?;
    msg(&pool, n, "public_reply", "réponse", 200, "sent", false).await?;
    msg(&pool, n, "inbound", "signalé", 100, "none", true).await?;
    msg(&pool, n, "inbound", "après", 50, "none", false).await?;
    by_email(&pool).await?;
    let (_, page) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    let all = articles(&page);
    let [day_before, first, second, reply, flagged, after] = all.as_slice() else {
        return Err(format!("six messages attendus : {}", all.len()).into());
    };
    // Initiales de l'auteur (P1-T22b), décoratives, au premier message d'une suite ; le nom reste écrit.
    for a in [day_before, first, flagged, after] {
        assert!(a.starts_with("class=\"message message-inbound\">"), "{a}");
        assert!(a.contains("aria-hidden=\"true\">IY</span>") && a.contains("<bdi>imam Youssef</bdi>"), "{a}");
    }
    assert!(!second.contains(">IY<"), "{second}");
    // L'en-tête précède la bulle ; un message reçu dit son canal.
    let (head, _) = first.split_once("<div class=\"bubble\">").ok_or("bulle")?;
    assert!(
        head.contains("<p class=\"message-meta\">")
            && head.contains("#mail\"/></svg><span class=\"visually-hidden\">email</span></span>"),
        "{head}"
    );
    assert!(second.starts_with("class=\"message message-inbound message-grouped\">"), "{second}");
    assert!(second.contains("<bdi>imam Youssef</bdi>"), "le nom reste écrit, le style le masque : {second}");
    assert!(second.contains("<time dir=\"ltr\" datetime=\"20"), "l'heure reste : {second}");
    assert!(reply.starts_with("class=\"message message-outbound\">"), "{reply}");
    assert!(!reply.contains("#mail"), "{reply}");
    Ok(())
}

/// P1-T19b : un long message est raccourci, avec une commande « Afficher la suite » ; un message court ne l'a pas.
#[tokio::test]
async fn ac_p1_t19_long_message_is_folded() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let c = new_contact(&pool, "Imam Youssef", "imam@example.org", true).await?;
    let n = conv(&pool, &c, "Horaires", "open", 100).await?;
    let lines = |count: usize| (0..count).map(|i| format!("ligne {i}")).collect::<Vec<_>>().join("\n");
    msg(&pool, n, "inbound", &lines(domain::limits::MESSAGE_FOLD_LINES), 300, "none", false).await?;
    msg(&pool, n, "public_reply", &"mot ".repeat(domain::limits::MESSAGE_FOLD_CHARS / 4), 250, "sent", false).await?;
    msg(&pool, n, "inbound", &lines(domain::limits::MESSAGE_FOLD_LINES + 1), 200, "none", false).await?;
    msg(&pool, n, "inbound", &"mot ".repeat(domain::limits::MESSAGE_FOLD_CHARS / 4 + 1), 100, "none", false).await?;
    let (_, page) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    let all = articles(&page);
    let [short, at_limit, many_lines, many_chars] = all.as_slice() else {
        return Err("quatre messages attendus".into());
    };
    // Exactement à la limite (de lignes, puis de caractères) : pas raccourci.
    for a in [short, at_limit] {
        assert!(a.contains("<div class=\"rich\">") && !a.contains("Afficher la suite"), "{a}");
    }
    for a in [many_lines, many_chars] {
        assert!(a.contains("<div class=\"rich rich-long\">"), "{a}");
        assert!(a.contains("<input type=\"checkbox\"") && a.contains("Afficher la suite"), "{a}");
        assert!(a.contains("Réduire"), "{a}");
    }
    Ok(())
}

/// P1-T19c : dans une réponse écrite par un agent, `**texte**` s'affiche en gras et `[libellé](adresse)` en lien qui
/// montre son libellé. Le même texte reçu d'un contact reste écrit tel quel : ni gras, ni libellé.
#[tokio::test]
async fn ac_p1_t19c_agent_reply_shows_bold_and_labelled_link() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let c = new_contact(&pool, "Imam Youssef", "imam@example.org", true).await?;
    let n = conv(&pool, &c, "Horaires", "open", 100).await?;
    let body = "Appuyez sur **Enregistrer**, puis lisez [le guide \"complet\"](https://example.org/aide?page=2).";
    msg(&pool, n, "inbound", body, 120, "none", false).await?;
    msg(&pool, n, "public_reply", body, 60, "sent", false).await?;
    let (_, page) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    let all = articles(&page);
    let (received, reply) = (all.first().ok_or("message reçu")?, all.get(1).ok_or("réponse")?);
    assert!(reply.contains("Appuyez sur <strong>Enregistrer</strong>, puis lisez "), "{reply}");
    let link =
        "<a href=\"https://example.org/aide?page=2\" target=\"_blank\" rel=\"noopener noreferrer\"><bdi>le guide ";
    assert!(reply.contains(link) && !reply.contains("\"complet\"") && reply.contains("complet"), "{reply}");
    assert!(!reply.contains("**") && !reply.contains("]("), "{reply}");
    assert!(!received.contains("<strong>Enregistrer") && received.contains("**Enregistrer**"), "{received}");
    assert!(received.contains("](<a href=\"https://example.org/aide?page=2\""), "l'adresse reste visible : {received}");
    Ok(())
}

/// P1-T19c : le champ de réponse porte trois boutons de mise en forme (gras, liste, lien), nommés pour un lecteur
/// d'écran, qui n'envoient pas le formulaire ; cachés tant que le script ne les a pas montrés. Un lecteur seul
/// (sans droit de répondre) ne les a pas.
#[tokio::test]
async fn ac_p1_t19c_reply_field_has_format_buttons() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let c = new_contact(&pool, "Imam Youssef", "imam@example.org", true).await?;
    let n = conv(&pool, &c, "Horaires", "open", 100).await?;
    msg(&pool, n, "inbound", "Salam", 120, "none", false).await?;
    let (_, page) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    let tools =
        page.split("<div class=\"reply-tools\"").nth(1).and_then(|s| s.split("</div>").next()).ok_or("boutons")?;
    assert!(
        tools.starts_with(" data-morph-keep=\"hidden\" role=\"group\" aria-label=\"Mise en forme\" data-full=\"Plus assez de place dans le texte pour cette mise en forme.\" hidden>"),
        "{tools}"
    );
    for (format, name) in [("bold", "Gras"), ("list", "Liste"), ("link", "Lien")] {
        let button =
            format!("<button type=\"button\" class=\"icon-button\" data-format=\"{format}\" aria-label=\"{name}\"");
        assert!(tools.contains(&button), "{format} : {tools}");
    }
    assert_eq!(tools.matches("<button ").count(), 3);
    assert!(page.contains("/static/waqf-compose.js"), "le script des boutons est servi par l'application");
    let (_, viewer) = signed_in(&pool, "v@example.org", "viewer").await?;
    let (_, page) = get(&app, &format!("/c/WS-{n}"), &viewer).await?;
    assert!(!page.contains("reply-tools"), "pas de champ de réponse, pas de boutons");
    Ok(())
}

/// P1-T31 : la note interne a les mêmes boutons que la réponse, et l'aide ne montre plus leur syntaxe.
#[tokio::test]
async fn ac_p1_t31_note_has_the_format_buttons() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let c = new_contact(&pool, "Imam Youssef", "imam@example.org", true).await?;
    let n = conv(&pool, &c, "Horaires", "open", 100).await?;
    msg(&pool, n, "inbound", "Salam", 120, "none", false).await?;
    let (_, page) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    let (reply, note) = page.split_once("<form class=\"note-form\"").ok_or("note")?;
    let note = note.split("</form>").next().ok_or("fin")?;
    let tools = |form: &str| {
        form.split_once("<div class=\"reply-tools\"").and_then(|(_, s)| Some(s.split_once("</div>")?.0.to_owned()))
    };
    assert!(tools(note).is_some_and(|t| t.matches("data-format=").count() == 3), "{note}");
    assert_eq!(tools(note), tools(reply), "les mêmes boutons");
    assert!(note.contains("prévient un collègue") && !note.contains("**"), "{note}");
    Ok(())
}

/// Date de réception de la demande `number`, `age_hours` avant `NOW`.
async fn received(pool: &PgPool, number: i64, age_hours: i64) -> R<()> {
    sqlx::query("UPDATE conversations SET created_at = to_timestamp($2::float8) WHERE number = $1")
        .bind(number)
        .bind((NOW / 1_000_000 - age_hours * 3_600) as f64)
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn ac_p1_t15_banner_shows_open_duplicates_with_assignee() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    sqlx::query("INSERT INTO agents (email, display_name, role) VALUES ('y@example.org', 'Yusuf', 'agent')")
        .execute(&pool)
        .await?;
    let nadia = new_contact(&pool, "Nadia", "nadia@example.net", false).await?;
    let current = conv(&pool, &nadia, "Horaires faux", "open", 10).await?;
    received(&pool, current, 0).await?;
    // Assignée à Yusuf, reçue il y a 3 jours, autre objet : en cours, sans doublon.
    let assigned = conv(&pool, &nadia, "Écran noir", "open", 100).await?;
    received(&pool, assigned, 72).await?;
    sqlx::query(
        "UPDATE conversations SET assignee_id = (SELECT id FROM agents WHERE display_name = 'Yusuf') WHERE number = $1",
    )
    .bind(assigned)
    .execute(&pool)
    .await?;
    // Reçue il y a 2 h, non assignée : doublon possible.
    let twin = conv(&pool, &nadia, "Mauvais horaires", "pending", 50).await?;
    received(&pool, twin, 2).await?;
    // Résolue : dans le panneau, pas dans le bandeau.
    let done = conv(&pool, &nadia, "Ancienne", "resolved", 500).await?;
    received(&pool, done, 1).await?;
    // En pause depuis 10 jours : en cours.
    let paused = conv(&pool, &nadia, "En pause", "open", 150).await?;
    received(&pool, paused, 240).await?;
    sqlx::query(
        "UPDATE conversations SET status = 'snoozed', snoozed_until = now() + interval '1 day' WHERE number = $1",
    )
    .bind(paused)
    .execute(&pool)
    .await?;
    // Contact provisoire de la même adresse : signalé dans le panneau, jamais compté comme « cette personne ».
    let widget: String = sqlx::query_scalar(
        "INSERT INTO contacts (display_name, unverified_email) VALUES ('Inconnu', 'NADIA@example.net') RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let stranger = conv(&pool, &widget, "Texte d'un inconnu", "open", 20).await?;
    let (_, html) = get(&app, &format!("/c/WS-{current}?view=open"), &agent).await?;
    let (_, banner) = html.split_once("class=\"warnings history\"").ok_or("bandeau absent")?;
    let (banner, _) = banner.split_once("</details>").ok_or("bandeau")?;
    assert!(banner.contains("Autres demandes en cours : <span class=\"count\">3</span>"), "{banner}");
    assert!(banner.contains(&format!("href=\"/c/WS-{paused}?view=open\"")), "{banner}");
    assert!(!banner.contains(&format!("WS-{stranger}")), "adresse non confirmée hors du bandeau : {banner}");
    assert!(banner.contains(&format!("href=\"/c/WS-{assigned}?view=open\"")), "{banner}");
    assert!(banner.contains(&format!("href=\"/c/WS-{twin}?view=open\"")), "{banner}");
    assert!(!banner.contains(&format!("WS-{done}")), "une demande résolue n'alerte pas : {banner}");
    let item = |n: i64| banner.split("<li").find(|li| li.contains(&format!("WS-{n}?"))).unwrap_or_default();
    let yusuf = item(assigned);
    assert!(yusuf.contains("Assignée à") && yusuf.contains("Yusuf") && !yusuf.contains("Doublon possible"), "{yusuf}");
    let twin_item = item(twin);
    assert!(twin_item.contains("Non assignée") && twin_item.contains("Doublon possible"), "{twin_item}");
    // Ouverte après la fermeture de la demande lue (P1-T22o) : sa suite, jamais « doublon ».
    sqlx::query("UPDATE conversations SET previous_conversation_id = (SELECT id FROM conversations WHERE number = $1) WHERE number = $2")
        .bind(current)
        .bind(twin)
        .execute(&pool)
        .await?;
    let (_, later) = get(&app, &format!("/c/WS-{current}?view=open"), &agent).await?;
    assert!(later.contains("Suite de cette demande") && !later.contains("Doublon possible"), "{later}");
    assert!(!html.contains("Suite de cette demande"), "{html}");
    let (_, aside) = html.split_once("<details class=\"fiche\"").ok_or("panneau")?;
    assert!(aside.contains(&format!("WS-{done}?view=open")), "le panneau garde l'historique : {aside}");
    let marked = aside.split("<li").find(|li| li.contains(&format!("WS-{stranger}?"))).ok_or("provisoire")?;
    assert!(marked.contains("adresse non confirmée"), "{marked}");
    assert_eq!(aside.matches("adresse non confirmée").count(), 1, "{aside}");
    // Arabe : numéros et noms isolés du sens de lecture.
    let req = axum::http::Request::get(format!("/c/WS-{current}?view=open"))
        .header(axum::http::header::COOKIE, &agent)
        .header(axum::http::header::ACCEPT_LANGUAGE, "ar")
        .body(axum::body::Body::empty())?;
    let res = tower::ServiceExt::oneshot(app.clone(), req).await?;
    let ar = String::from_utf8_lossy(&axum::body::to_bytes(res.into_body(), 1 << 22).await?).into_owned();
    assert!(ar.contains(&format!("<bdi dir=\"ltr\">WS-{twin}</bdi>")) && ar.contains("<bdi>Yusuf</bdi>"), "{ar}");
    // Seule demande en cours de l'adresse : pas de bandeau.
    let omar = new_contact(&pool, "Omar", "omar@example.net", false).await?;
    let alone = conv(&pool, &omar, "Seul", "open", 10).await?;
    let (_, html) = get(&app, &format!("/c/WS-{alone}?view=open"), &agent).await?;
    assert!(!html.contains("warnings history"), "{html}");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t15_unverified_contact_page_shows_count_only() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let nadia = new_contact(&pool, "Nadia", "nadia@example.net", false).await?;
    conv(&pool, &nadia, "secret-de-la-fiche", "open", 100).await?;
    conv(&pool, &nadia, "autre-secret", "resolved", 200).await?;
    let widget: String = sqlx::query_scalar(
        "INSERT INTO contacts (display_name, unverified_email) VALUES ('Inconnu', 'Nadia@example.net') RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let current = conv(&pool, &widget, "courante", "open", 10).await?;
    let fiche: Vec<i64> = sqlx::query_scalar("SELECT number FROM conversations WHERE contact_id = $1::uuid")
        .bind(&nadia)
        .fetch_all(&pool)
        .await?;
    let (_, html) = get(&app, &format!("/c/WS-{current}?view=open"), &agent).await?;
    // La liste de gauche montre toute la vue (droits de l'agent) ; la demande et son panneau ne relient rien.
    let (_, html) = html.split_once("<header class=\"conv-header\">").ok_or("demande")?;
    for secret in ["secret-de-la-fiche", "autre-secret", "Autres demandes en cours", "Résolue"] {
        assert!(!html.contains(secret), "{secret} : {html}");
    }
    for n in fiche {
        assert!(!html.contains(&format!("WS-{n}?")), "aucun lien vers la fiche : {html}");
    }
    assert!(html.contains("Autres demandes de cette adresse : <span class=\"count\">2</span>"), "{html}");
    assert!(html.contains("Adresse non confirmée"), "{html}");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t15_banner_count_is_exact_beyond_the_list() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let nadia = new_contact(&pool, "Nadia", "nadia@example.net", false).await?;
    let current = conv(&pool, &nadia, "courante", "open", 10).await?;
    for i in 0..7 {
        conv(&pool, &nadia, &format!("en-cours-{i}"), "open", 100 + i).await?;
    }
    let (_, html) = get(&app, &format!("/c/WS-{current}?view=open"), &agent).await?;
    let (_, banner) = html.split_once("class=\"warnings history\"").ok_or("bandeau absent")?;
    let (banner, _) = banner.split_once("</details>").ok_or("bandeau")?;
    // Cinq listées au plus, mais le nombre exact.
    assert!(banner.contains("<span class=\"count\">7</span>"), "{banner}");
    assert_eq!(banner.matches("<li>").count(), 5, "{banner}");
    Ok(())
}

/// P1-T15b : page d'historique de l'adresse, par pages bornées, la plus récente d'abord, reliée depuis « Détails ».
#[tokio::test]
async fn ac_p1_t15_history_is_bounded_and_paginated() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let page = usize::from(domain::limits::HISTORY_PAGE_MAX);
    let nadia = new_contact(&pool, "Nadia", "nadia@example.net", false).await?;
    // Reçues dans l'ordre d'insertion (`created_at` par défaut) : `courante` est la plus ancienne.
    let current = conv(&pool, &nadia, "courante", "open", 10).await?;
    for i in 0..page + 1 {
        conv(&pool, &nadia, &format!("suivante-{i:02}"), "resolved", 10).await?;
    }
    let omar = new_contact(&pool, "Omar", "omar@example.net", false).await?;
    conv(&pool, &omar, "omar-secret", "open", 10).await?;

    let (_, details) = get(&app, &format!("/c/WS-{current}?view=open"), &agent).await?;
    let history = format!("/c/WS-{current}/history");
    assert!(details.contains(&format!("href=\"{history}\"")), "lien « voir tout » : {details}");

    let (code, first) = get(&app, &history, &agent).await?;
    assert_eq!(code, StatusCode::OK);
    assert!(first.contains("<title>Historique de l&#39;adresse"), "{first}");
    assert!(first.contains("<span class=\"count\">27</span>"), "nombre exact : {first}");
    assert!(!first.contains("omar-secret"), "{first}");
    assert_eq!(first.matches("<tr class=\"history-row").count(), page, "page bornée : {first}");
    let (_, body) = first.split_once("<tbody>").ok_or("tableau")?;
    let newest = body.find(&format!("suivante-{page:02}")).ok_or("plus récente")?;
    let next_one = body.find(&format!("suivante-{:02}", page - 1)).ok_or("suivante")?;
    assert!(newest < next_one, "plus récente d'abord");
    assert!(!first.contains("courante"), "la plus ancienne est en page 2 : {first}");
    let (_, rest) = first.split_once(&format!("href=\"{history}?before=WS-")).ok_or("page suivante")?;
    let (cursor, _) = rest.split_once('"').ok_or("curseur")?;

    let (code, second) = get(&app, &format!("{history}?before=WS-{cursor}"), &agent).await?;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(second.matches("<tr class=\"history-row").count(), 2, "{second}");
    assert_eq!(second.matches("Cette demande").count(), 1, "seule la demande d'où l'on vient : {second}");
    assert!(second.contains("<bdi>courante</bdi> · <strong>Cette demande"), "{second}");
    assert!(!first.contains("Cette demande"), "{first}");
    assert!(!second.contains("?before="), "dernière page : {second}");
    assert!(second.contains(&format!("href=\"{history}\"")), "retour aux plus récentes : {second}");

    // Curseur illisible ou demande inconnue : 404 ; sans session : vers la connexion.
    assert_eq!(get(&app, &format!("{history}?before=zz"), &agent).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(get(&app, "/c/WS-999999/history", &agent).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(get(&app, &history, "__Host-sid=x").await?.0, StatusCode::SEE_OTHER);
    Ok(())
}

/// P1-T15b (F-WIDGET-4b) : la page d'historique d'une demande d'adresse non confirmée n'en donne que le nombre.
#[tokio::test]
async fn ac_p1_t15_history_page_of_unverified_contact_is_count_only() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let nadia = new_contact(&pool, "Nadia", "nadia@example.net", false).await?;
    conv(&pool, &nadia, "secret-de-la-fiche", "open", 100).await?;
    let widget: String = sqlx::query_scalar(
        "INSERT INTO contacts (display_name, unverified_email) VALUES ('Inconnu', 'nadia@example.net') RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let current = conv(&pool, &widget, "courante", "open", 10).await?;
    let (_, details) = get(&app, &format!("/c/WS-{current}?view=open"), &agent).await?;
    assert!(!details.contains("/history"), "aucun lien : {details}");
    let (code, html) = get(&app, &format!("/c/WS-{current}/history"), &agent).await?;
    assert_eq!(code, StatusCode::OK);
    assert!(!html.contains("secret-de-la-fiche") && !html.contains("history-row"), "{html}");
    assert!(html.contains("Autres demandes de cette adresse : <span class=\"count\">1</span>"), "{html}");
    Ok(())
}

/// Essai du 15 déc. : chaque fait se lit une fois. Le statut est dans l'en-tête (pastille), plus dans le panneau ; une
/// demande en pause y dit seulement quand elle reprend. L'adresse du destinataire tient sur une ligne au-dessus du champ,
/// avec la mise en garde si elle n'est pas vérifiée, et ne se répète pas dans le texte d'attente du champ. Le canal de
/// chaque message est une icône, son nom reste lu par les lecteurs d'écran.
#[tokio::test]
async fn ac_p1_t20_conversation_shows_each_fact_once() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let bilal = new_contact(&pool, "Bilal", "bilal@example.net", false).await?;
    let paused = conv(&pool, &bilal, "En attente", "open", 60).await?;
    msg(&pool, paused, "inbound", "Salam", 60, "none", false).await?;
    by_email(&pool).await?;
    sqlx::query(
        "UPDATE conversations SET status = 'snoozed', snoozed_until = to_timestamp($2::float8) WHERE number = $1",
    )
    .bind(paused)
    .bind((NOW / 1_000_000 + 86_400) as f64)
    .execute(&pool)
    .await?;
    let (_, html) = get(&app, &format!("/c/WS-{paused}"), &agent).await?;
    let (_, aside) = html.split_once("<details class=\"fiche\"").ok_or("panneau de détails absent")?;
    assert!(!aside.contains(">Statut<") && !aside.contains("En pause"), "{aside}");
    // P1-T21c : la reprise se lit sur la ligne d'état de l'en-tête, plus dans les détails.
    assert!(!aside.contains("snoozed-until"), "{aside}");
    assert!(html.contains("<span class=\"statut\">En pause · reprise <span class=\"snoozed-until\">"), "{html}");
    let form = html.split(&format!("hx-post=\"/c/WS-{paused}/reply\"")).nth(1).ok_or("formulaire")?;
    let form = form.split("</form>").next().ok_or("fin du formulaire")?;
    let recipient = form.split("<p class=\"reply-recipient\"").nth(1).ok_or("ligne du destinataire")?;
    let recipient = recipient.split("</p>").next().ok_or("fin")?;
    assert!(
        recipient.contains("<bdi dir=\"ltr\">bilal@example.net</bdi>") && html.contains("adresse non confirmée"),
        "{recipient}"
    );
    // La ligne précède le champ, qui la cite comme description : un lecteur d'écran la dit en entrant dans le champ.
    let line = form.find("class=\"reply-recipient\" id=\"reply-recipient\"").ok_or("id de la ligne")?;
    let field = form
        .find("<textarea id=\"reply-body\" aria-describedby=\"reply-recipient address-alert reply-insert-note\"")
        .ok_or("champ décrit")?;
    assert!(line < field, "{form}");
    assert_eq!(form.matches("bilal@example.net").count(), 1, "{form}");
    assert!(!form.contains("badge-warn"), "plus d'encadré jaune : {form}");
    let channel = html.split("<span class=\"message-channel\"").nth(1).ok_or("canal")?;
    let channel = channel.split("</span></span>").next().ok_or("fin du canal")?;
    assert!(channel.contains("<span class=\"visually-hidden\">email"), "{channel}");
    // Une adresse vérifiée : la ligne du destinataire sans mise en garde.
    let nadia = new_contact(&pool, "Nadia", "nadia@example.net", true).await?;
    let open = conv(&pool, &nadia, "Ouverte", "open", 60).await?;
    let (_, html) = get(&app, &format!("/c/WS-{open}"), &agent).await?;
    let form = html.split(&format!("hx-post=\"/c/WS-{open}/reply\"")).nth(1).ok_or("formulaire")?;
    let form = form.split("</form>").next().ok_or("fin du formulaire")?;
    assert!(
        form.contains("<bdi dir=\"ltr\">nadia@example.net</bdi>") && !html.contains("adresse non confirmée"),
        "{form}"
    );
    Ok(())
}

/// Retest du 16 déc. : l'écran d'une demande reste lisible à 1 280 px. Le bandeau des autres demandes en cours est replié
/// sur une ligne (nombre, et « Doublon possible » s'il y en a un) ; le sujet a sa propre ligne sous le nom, au lieu de
/// partager la sienne avec le numéro et le statut ; « adresse non vérifiée » ne se lit qu'au-dessus du champ de réponse
/// (le panneau la garde pour qui ne peut pas répondre) ; la fin du délai d'annulation est dite aux lecteurs d'écran sans
/// rester affichée, la pastille du message portant l'état.
#[tokio::test]
async fn ac_p1_t20_conversation_screen_stays_compact() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let (_, viewer) = signed_in(&pool, "v@example.org", "viewer").await?;
    let nadia = new_contact(&pool, "Nadia", "nadia@example.net", false).await?;
    let current = conv(&pool, &nadia, "Horaires faux depuis lundi", "pending", 10).await?;
    received(&pool, current, 0).await?;
    let twin = conv(&pool, &nadia, "Mauvais horaires", "open", 50).await?;
    received(&pool, twin, 2).await?;
    let (_, html) = get(&app, &format!("/c/WS-{current}?view=open"), &agent).await?;
    let (_, banner) = html.split_once("<details class=\"warnings history\">").ok_or("bandeau replié absent")?;
    let (banner, _) = banner.split_once("</details>").ok_or("fin du bandeau")?;
    let (summary, list) = banner.split_once("</summary>").ok_or("résumé")?;
    assert!(summary.contains("<span class=\"count\">1</span>") && summary.contains("Doublon possible"), "{summary}");
    assert!(list.contains(&format!("href=\"/c/WS-{twin}?view=open\"")), "{list}");
    // En-tête (P1-T22b) : l'objet en titre, puis le nom et l'alerte ; le numéro est au classement.
    let header = between(&html, "<header class=\"conv-header\">", "</header>")?;
    let (title, rest) = header.split_once("</h1>").ok_or("titre")?;
    assert!(title.ends_with("<h1><bdi>Horaires faux depuis lundi</bdi>"), "{title}");
    assert!(rest.contains(">Nadia</bdi>") && rest.contains("id=\"address-alert\""), "{rest}");
    // Une seule mise en garde sur l'adresse, à côté du nom (P1-T21c).
    assert_eq!(without_palette(&html).matches("adresse non confirmée").count(), 1, "{html}");
    let (_, aside) = html.split_once("<details class=\"fiche\"").ok_or("panneau")?;
    assert!(!aside.contains("non confirmée") && aside.contains("nadia@example.net"), "{aside}");
    assert!(aside.contains(&format!(">WS-{current}<")), "{aside}");
    assert!(html.contains("<p id=\"cancel-expired\" class=\"visually-hidden\" role=\"status\"></p>"), "{html}");
    // Sans champ de réponse, la mise en garde reste à côté du nom.
    let (_, html) = get(&app, &format!("/c/WS-{current}"), &viewer).await?;
    assert_eq!(without_palette(&html).matches("adresse non confirmée").count(), 1, "{html}");
    Ok(())
}

/// Retest du 16 déc. : après l'envoi, la pastille restait « en file d'envoi » jusqu'au rechargement de la page. Une
/// réponse récente encore en file relit sa seule pastille sur la page de la demande toutes les quelques secondes ; la
/// relecture s'arrête d'elle-même une fois la réponse partie, en échec, ou trop ancienne (borne : pas de boucle sans fin).
#[tokio::test]
async fn ac_p1_t20_delivery_badge_refreshes_while_queued() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let nadia = new_contact(&pool, "Nadia", "nadia@example.net", true).await?;
    let number = conv(&pool, &nadia, "Horaires", "pending", 600).await?;
    msg(&pool, number, "inbound", "Salam", 600, "none", false).await?;
    let window = i64::try_from(domain::limits::DELIVERY_REFRESH_WINDOW_SECS)?;
    msg(&pool, number, "public_reply", "récente", 20, "queued", false).await?;
    msg(&pool, number, "public_reply", "ancienne", window + 1, "queued", false).await?;
    msg(&pool, number, "public_reply", "partie", 15, "sent", false).await?;
    msg(&pool, number, "public_reply", "ratée", 10, "failed", false).await?;
    msg(&pool, number, "public_reply", "future", -(window + 1), "queued", false).await?;
    let (_, html) = get(&app, &format!("/c/WS-{number}?view=open"), &agent).await?;
    let badge = |body: &str| -> R<String> {
        let (before, _) = html.split_once(body).ok_or("message absent")?;
        let article = before.rsplit("<article").next().ok_or("article")?;
        let (_, meta) = article.split_once("<p class=\"message-meta\">").ok_or("ligne du message")?;
        Ok(meta.split("</p>").next().unwrap_or_default().to_owned())
    };
    let recent = badge("récente")?;
    let id = recent.split("id=\"delivery-").nth(1).and_then(|s| s.split('"').next()).ok_or("id de la pastille")?;
    for attribute in [
        format!("hx-get=\"/c/WS-{number}\""),
        format!("hx-select=\"#delivery-{id}\""),
        "hx-swap=\"outerHTML ignoreTitle:true\"".to_owned(),
        format!("hx-trigger=\"load delay:{}s\"", domain::limits::DELIVERY_REFRESH_INTERVAL_SECS),
    ] {
        assert!(recent.contains(&attribute), "{attribute} : {recent}");
    }
    assert!(recent.contains("en file d&#39;envoi") || recent.contains("en file d'envoi"), "{recent}");
    assert!(html.contains("<p id=\"delivery-news\" class=\"visually-hidden\" role=\"status\"></p>"), "{html}");
    for done in ["ancienne", "partie", "ratée", "future"] {
        let meta = badge(done)?;
        assert!(meta.contains("id=\"delivery-") && !meta.contains("hx-get"), "{done} : {meta}");
    }
    Ok(())
}

/// Le fragment de `html` qui commence à `start` et finit au premier `end` qui suit.
fn between<'a>(html: &'a str, start: &str, end: &str) -> R<&'a str> {
    let (_, rest) = html.split_once(start).ok_or_else(|| format!("{start} absent"))?;
    Ok(rest.split_once(end).ok_or_else(|| format!("{end} absent après {start}"))?.0)
}

/// P1-T22b (DIRECTION §2) : un seul flux. L'en-tête, puis la conversation, puis un seul champ à deux onglets, dans la même
/// colonne ; le panneau vient après. L'état se lit une fois, et un seul bouton est plein : « Envoyer ».
#[tokio::test]
async fn ac_p1_t22_request_reads_as_one_flow() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (me, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let nadia = new_contact(&pool, "Nadia", "nadia@example.net", false).await?;
    let number = conv(&pool, &nadia, "Horaires", "open", 60).await?;
    msg(&pool, number, "inbound", "Salam", 60, "none", false).await?;
    sqlx::query("UPDATE conversations SET priority = 'urgent', assignee_id = $2::uuid WHERE number = $1")
        .bind(number)
        .bind(me.to_string())
        .execute(&pool)
        .await?;
    let (_, html) = get(&app, &format!("/c/WS-{number}"), &agent).await?;
    let html = without_palette(&html);
    let at = |needle: &str| html.find(needle).ok_or_else(|| format!("{needle} absent : {html}"));
    let order = ["<h1>", "id=\"triage-status\"", "id=\"fil\"", "id=\"msg-", "role=\"tablist\"", "id=\"reply-body\""];
    let order: Vec<usize> = order.iter().map(|needle| at(needle)).collect::<Result<_, _>>()?;
    assert!(order.is_sorted(), "en-tête, conversation, champ : {order:?}");
    assert!(order.iter().all(|&place| at("id=\"fiche\"").is_ok_and(|panel| place < panel)), "le panneau vient après");
    let statut = between(&html, "<span class=\"statut\">", "</p>")?;
    assert!(statut.contains("Ouverte") && statut.contains("urgente") && statut.contains("à moi"), "{statut}");
    // Deux onglets nommés, chacun relié à son panneau ; « Répondre » d'office, la note cachée tant qu'on ne l'ouvre pas.
    for (tab, panel, chosen) in
        [("onglet-reponse", "panneau-reponse", "true"), ("onglet-note", "panneau-note", "false")]
    {
        let button = between(&html, &format!("id=\"{tab}\""), ">")?;
        assert!(button.contains(&format!("aria-controls=\"{panel}\" aria-selected=\"{chosen}\"")), "{button}");
        let opened = between(&html, &format!("<div id=\"{panel}\""), ">")?;
        assert!(opened.contains(&format!("role=\"tabpanel\" aria-labelledby=\"{tab}\"")), "{opened}");
        assert_eq!(opened.ends_with(" hidden"), tab == "onglet-note", "{opened}");
    }
    assert_eq!(html.matches("class=\"btn\"").count(), 1, "un seul bouton plein : {html}");
    assert_eq!(
        between(
            &html,
            "<button class=\"btn\" aria-keyshortcuts=\"Control+Enter Meta+Enter\" title=\"Envoyer (Ctrl Entrée)\">",
            "</button>"
        )?,
        "Envoyer"
    );
    // L'exception sur l'adresse : en mots, une fois, à côté du nom ; rien quand l'adresse est vérifiée.
    let header = between(&html, "<header class=\"conv-header\">", "</header>")?;
    assert!(header.contains("id=\"address-alert\">adresse non confirmée<"), "{header}");
    assert_eq!(html.matches("adresse non confirmée").count(), 1, "{html}");
    let karim = new_contact(&pool, "Karim", "karim@example.net", true).await?;
    let other = conv(&pool, &karim, "Écran", "open", 60).await?;
    let (_, html) = get(&app, &format!("/c/WS-{other}"), &agent).await?;
    assert!(!without_palette(&html).contains("adresse non confirmée"), "{html}");
    // P1-T22i : rien non plus quand son email dans la demande est authentifié ; un email sans preuve la ramène.
    let samir = new_contact(&pool, "Samir", "samir@example.net", false).await?;
    let proven = conv(&pool, &samir, "Son coupé", "open", 60).await?;
    for (auth, alert) in [(r#"{"dmarc":"pass","dmarc_from":"example.net"}"#, false), ("{}", true)] {
        msg(&pool, proven, "inbound", "Salam", 60, "none", false).await?;
        sqlx::query(
            "INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category)
             SELECT m.id, sha256(convert_to(m.id::text, 'UTF8')), sha256(convert_to(m.id || 'r', 'UTF8')), 'samir@example.net', $2::jsonb, 'human'
             FROM messages m JOIN conversations c ON c.id = m.conversation_id AND c.number = $1
             WHERE NOT EXISTS (SELECT 1 FROM email_meta e WHERE e.message_id_pk = m.id)",
        )
        .bind(proven)
        .bind(auth)
        .execute(&pool)
        .await?;
        let (_, html) = get(&app, &format!("/c/WS-{proven}"), &agent).await?;
        assert_eq!(html.contains("id=\"address-alert\""), alert, "{auth} {html}");
    }
    Ok(())
}

/// P1-T22b (F-INBOX-9) : « Résoudre » est le dernier geste de la ligne, en pause aussi ; l'aide des touches ne le cite que
/// s'il est offert. Les initiales : deux lettres en alphabet latin (jusqu'à U+024F), une seule au-delà.
#[tokio::test]
async fn ac_p1_t22_resolve_comes_last() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    for (at, (name, initials, status, last)) in [
        ("Ɏara Benali", "ɎB", "open", "status-resolve"),
        ("ɐlma Karim", "Ɐ", "snoozed", "status-resolve"),
        ("Nadia", "N", "resolved", "status-reopen"),
    ]
    .into_iter()
    .enumerate()
    {
        let contact = new_contact(&pool, name, &format!("c{at}@example.net"), true).await?;
        let number = conv(&pool, &contact, "Horaires", "open", 60).await?;
        msg(&pool, number, "inbound", "Salam", 60, "none", false).await?;
        let change = "UPDATE conversations SET status = $2::text::conv_status,
                      snoozed_until = CASE WHEN $2::text = 'snoozed' THEN now() + interval '1 day' END,
                      status_by_kind = CASE WHEN $2::text = 'resolved' THEN 'system' END WHERE number = $1";
        sqlx::query(change).bind(number).bind(status).execute(&pool).await?;
        let (_, html) = get(&app, &format!("/c/WS-{number}"), &agent).await?;
        let gestures = between(&html, "<div class=\"conv-actions\">", "</header>")?;
        let button = gestures.rsplit_once("<button id=\"").ok_or("aucun geste")?.1;
        assert!(button.starts_with(&format!("{last}\"")), "{status} : {button}");
        assert_eq!(gestures.contains("id=\"status-unsnooze\""), status == "snoozed", "{gestures}");
        assert_eq!(html.contains("Résoudre la conversation"), status != "resolved", "{status}");
        assert!(html.contains(&format!("<span class=\"avatar\" aria-hidden=\"true\">{initials}</span>")), "{name}");
    }
    Ok(())
}

/// P1-T22b : « Passer à » nomme chaque collègue qui peut recevoir la demande, jamais la personne qui l'a déjà. Une demande
/// libre se prend d'un clic (« Me l'assigner »), sans se nommer aussi dans le menu.
#[tokio::test]
async fn ac_p1_t22_pass_to_names_colleagues() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (me, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let other: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('b@example.org', 'Bilal', 'agent') RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let nadia = new_contact(&pool, "Nadia", "nadia@example.net", true).await?;
    let number = conv(&pool, &nadia, "Horaires", "open", 60).await?;
    let menu = |html: &str| -> R<String> {
        let (_, rest) = html.split_once("id=\"triage-assignee\"").ok_or("« Passer à » absent")?;
        Ok(rest.split_once("</details>").ok_or("fin du menu")?.0.to_owned())
    };
    let offers = |menu: &str, id: &str| menu.contains(&format!("name=\"value\" value=\"{id}\""));
    let (_, html) = get(&app, &format!("/c/WS-{number}"), &agent).await?;
    let free = menu(&html)?;
    assert!(!offers(&free, "none"), "déjà libre : {free}");
    assert!(offers(&free, &other) && free.contains("<bdi>Bilal</bdi>") && !offers(&free, &me.to_string()), "{free}");
    assert!(html.contains("id=\"assign-me\""), "{html}");
    let assign = "UPDATE conversations SET assignee_id = $2::uuid WHERE number = $1";
    sqlx::query(assign).bind(number).bind(&other).execute(&pool).await?;
    let (_, html) = get(&app, &format!("/c/WS-{number}"), &agent).await?;
    let taken = menu(&html)?;
    assert!(offers(&taken, &me.to_string()) && !offers(&taken, &other), "{taken}");
    assert!(!html.contains("id=\"assign-me\""), "{html}");
    // Personne d'autre dans l'équipe : le menu le dit au lieu de s'ouvrir vide.
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id <> $1::uuid")
        .bind(me.to_string())
        .execute(&pool)
        .await?;
    sqlx::query(assign).bind(number).bind(me.to_string()).execute(&pool).await?;
    let (_, html) = get(&app, &format!("/c/WS-{number}"), &agent).await?;
    let alone = menu(&html)?;
    assert!(alone.contains("Aucun autre collègue") && !offers(&alone, &other), "{alone}");
    assert!(offers(&alone, "none"), "toujours possible de la remettre à l'équipe : {alone}");
    Ok(())
}

/// P1-T23b (AC-INBOX-14) : les échanges précédents se lisent dans le même fil, un par un, du plus proche au plus ancien.
#[tokio::test]
async fn ac_p1_t23_previous_exchanges_one_by_one() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let nadia = new_contact(&pool, "Nadia", "nadia@example.net", false).await?;
    let omar = new_contact(&pool, "Omar", "omar@example.net", false).await?;
    let first = conv(&pool, &nadia, "Première <b>", "resolved", 10).await?;
    let second = conv(&pool, &nadia, "Deuxième", "resolved", 10).await?;
    let stranger = conv(&pool, &omar, "omar-secret", "open", 10).await?;
    let current = conv(&pool, &nadia, "Courante", "open", 10).await?;
    let later = conv(&pool, &nadia, "Suivante", "open", 10).await?;
    for (n, kind, text, delivery) in [
        (first, "inbound", "Bonjour une fois", None),
        (second, "inbound", "Bonjour deux fois", None),
        (second, "public_reply", "Réponse perdue", Some("failed")),
        (later, "inbound", "Plus tard", None),
        (stranger, "inbound", "Rien à voir", None),
    ] {
        sqlx::query(
            "INSERT INTO messages (conversation_id, kind, author_contact_id, author_agent_id, body_text, delivery)
             SELECT c.id, $2::message_kind, CASE WHEN $2 = 'inbound' THEN c.contact_id END,
                    CASE WHEN $2 <> 'inbound' THEN (SELECT id FROM agents LIMIT 1) END, $3,
                    coalesce($4, 'none')::message_delivery FROM conversations c WHERE c.number = $1",
        )
        .bind(n)
        .bind(kind)
        .bind(text)
        .bind(delivery)
        .execute(&pool)
        .await?;
    }
    // Un résultat d'envoi inconnu : le renvoi est offert sur la page de cette demande, jamais dans l'échange relu.
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload, message_id, send_error, dead_at)
         SELECT 'send_email', 'send_email:' || id, '{}', id, 'unknown_result', now() FROM messages WHERE delivery = 'failed'",
    )
    .execute(&pool)
    .await?;
    sqlx::query("UPDATE messages SET body_html_clean = '<p>x</p>' WHERE body_text = 'Bonjour deux fois'")
        .execute(&pool)
        .await?;
    let (_, own) = get(&app, &format!("/c/WS-{second}"), &agent).await?;
    assert!(own.contains("/resend\""), "{own}");
    let url = format!("/c/WS-{current}/previous");
    let (_, page) = get(&app, &format!("/c/WS-{current}"), &agent).await?;
    assert!(page.contains(&format!("hx-get=\"{url}\"")) && page.contains("Demande actuelle"), "{page}");
    assert!(!page.contains("Bonjour deux fois"), "chargé à la demande seulement");
    // La demande juste avant, en lecture seule, avec un bouton pour celle d'avant.
    let (code, part) = get(&app, &url, &agent).await?;
    assert_eq!(code, StatusCode::OK);
    assert!(part.contains("Bonjour deux fois") && part.contains("Réponse perdue"), "{part}");
    assert!(part.contains(&format!("<a href=\"/c/WS-{second}\"><bdi>Deuxième</bdi></a>")), "{part}");
    assert!(part.contains("Résolue") && !part.contains("<form") && !part.contains("resend"), "{part}");
    assert!(part.contains(&format!("<iframe src=\"/c/WS-{second}/m/")) && part.contains(" sandbox="), "{part}");
    for other in ["Bonjour une fois", "Plus tard", "Rien à voir", "omar-secret", "<html"] {
        assert!(!part.contains(other), "{other} : {part}");
    }
    let next = format!("{url}?before=WS-{second}");
    assert!(part.contains(&format!("hx-get=\"{next}\"")), "{part}");
    let (code, part) = get(&app, &next, &agent).await?;
    assert_eq!(code, StatusCode::OK);
    assert!(part.contains("Bonjour une fois") && part.contains("Première &#60;b&#62;"), "{part}");
    assert!(!part.contains("hx-get"), "le plus ancien : plus de bouton : {part}");
    // Rien avant la première : ni bouton sur sa page, ni échange.
    let (_, page) = get(&app, &format!("/c/WS-{first}"), &agent).await?;
    assert!(!page.contains("/previous"), "{page}");
    for (uri, cookie, expected) in [
        (format!("/c/WS-{first}/previous"), agent.as_str(), StatusCode::NOT_FOUND),
        (format!("{url}?before=zz"), &agent, StatusCode::NOT_FOUND),
        (format!("{url}?before=WS-999999"), &agent, StatusCode::NOT_FOUND),
        ("/c/zz/previous".to_owned(), &agent, StatusCode::NOT_FOUND),
        ("/c/WS-999999/previous".to_owned(), &agent, StatusCode::NOT_FOUND),
        (url, "__Host-sid=x", StatusCode::SEE_OTHER),
    ] {
        assert_eq!(get(&app, &uri, cookie).await?.0, expected, "{uri}");
    }
    Ok(())
}

/// P1-T23b (F-WIDGET-4b) : depuis une adresse non confirmée, aucun échange précédent ; vu d'une fiche confirmée, celui
/// d'une adresse non confirmée le dit.
#[tokio::test]
async fn ac_p1_t23_previous_exchange_hidden_from_unverified_address() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let nadia = new_contact(&pool, "Nadia", "nadia@example.net", false).await?;
    conv(&pool, &nadia, "secret-de-la-fiche", "resolved", 100).await?;
    let widget: String = sqlx::query_scalar(
        "INSERT INTO contacts (display_name, unverified_email) VALUES ('Inconnu', 'Nadia@example.net') RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let typed = conv(&pool, &widget, "tapée", "open", 10).await?;
    let (_, page) = get(&app, &format!("/c/WS-{typed}"), &agent).await?;
    assert!(!page.contains("/previous"), "{page}");
    let (code, body) = get(&app, &format!("/c/WS-{typed}/previous"), &agent).await?;
    assert_eq!(code, StatusCode::NOT_FOUND);
    assert!(!body.contains("secret-de-la-fiche"), "{body}");
    let current = conv(&pool, &nadia, "courante", "open", 10).await?;
    let (code, body) = get(&app, &format!("/c/WS-{current}/previous"), &agent).await?;
    assert_eq!(code, StatusCode::OK);
    assert!(body.contains("tapée") && body.contains("adresse non confirmée"), "{body}");
    Ok(())
}
