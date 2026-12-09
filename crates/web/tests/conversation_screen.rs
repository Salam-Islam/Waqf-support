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
async fn conv(pool: &PgPool, contact: &str, subject: &str, status: &str, sensitive: bool, age_secs: i64) -> R<i64> {
    let number: i64 = sqlx::query_scalar(
        "INSERT INTO conversations (contact_id, channel, subject, status, status_since, status_by_kind, sensitive, updated_at)
         SELECT $1::uuid, 'email', $2, $3::conv_status, now(), CASE WHEN $3 IN ('resolved', 'spam') THEN 'system' END, $4,
                to_timestamp($5::float8)
         RETURNING number",
    )
    .bind(contact)
    .bind(subject)
    .bind(status)
    .bind(sensitive)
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
         SELECT c.id, $2::message_kind, CASE WHEN $2 = 'inbound' THEN c.contact_id END,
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

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8d_conversation_keeps_list(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "admin").await?;
    let (_, viewer) = signed_in(&pool, "v@example.org", "viewer").await?;
    let c = new_contact(&pool, "Nadia", "nadia@example.net", true).await?;
    let waiting = conv(&pool, &c, "sujet-attente", "pending", false, 600).await?;
    let open = conv(&pool, &c, "sujet-ouvert", "open", false, 700).await?;
    let secret = conv(&pool, &c, "sujet-secret", "open", true, 800).await?;
    // La vue demandée reste affichée à côté de la conversation ; la ligne ouverte porte aria-current et son lien garde la vue.
    let (status, html) = get(&app, &format!("/c/WS-{waiting}?view=pending"), &agent).await?;
    assert_eq!(status, StatusCode::OK);
    let lines = rows(&html);
    assert_eq!(lines.len(), 1, "la vue « en attente » n'a qu'une demande : {html}");
    assert!(html.contains("<li class=\"conversation\" aria-current=\"true\">"), "{html}");
    assert!(
        html.contains("<a id=\"view-pending\" href=\"/inbox?view=pending\" aria-current=\"page\">"),
        "vue courante : {html}"
    );
    assert_eq!(html.matches("aria-current=\"true\"").count(), 1);
    // Vue absente ou invalide : « Toutes ouvertes » ; la ligne de la conversation ouverte y est marquée.
    for uri in [format!("/c/WS-{open}"), format!("/c/WS-{open}?view=zzz"), format!("/c/WS-{open}?view=")] {
        let (status, html) = get(&app, &uri, &agent).await?;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(
            html.contains("<a id=\"view-open\" href=\"/inbox?view=open\" aria-current=\"page\">"),
            "{uri} : {html}"
        );
        let marked: Vec<_> = html
            .split("<li class=\"conversation\"")
            .skip(1)
            .filter(|f| f.starts_with(" aria-current=\"true\""))
            .collect();
        assert_eq!(marked.len(), 1, "{uri}");
        assert!(marked.iter().all(|l| l.contains("sujet-ouvert")), "{uri} : la bonne ligne est marquée");
    }
    // Un viewer ne voit aucune conversation sensible dans cette liste, même en la demandant (vue Sensibles → ouvertes).
    for view in ["open", "sensitive", "unassigned"] {
        let (status, html) = get(&app, &format!("/c/WS-{open}?view={view}"), &viewer).await?;
        assert_eq!(status, StatusCode::OK, "{view}");
        assert!(!html.contains("sujet-secret") && !html.contains("view=sensitive"), "{view} : {html}");
        assert!(html.contains("sujet-ouvert"));
    }
    assert_eq!(get(&app, &format!("/c/WS-{secret}?view=open"), &viewer).await?.0, StatusCode::NOT_FOUND);
    // Un agent la voit, et la liste ne la lit pas : seule l'ouverture de la page sensible est auditée.
    let (_, html) = get(&app, &format!("/c/WS-{open}?view=open"), &agent).await?;
    assert!(html.contains("sujet-secret"));
    let audited: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit.audit_log WHERE action = 'conversation.sensitive_viewed'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(audited, 0);
    get(&app, &format!("/c/WS-{secret}?view=open"), &agent).await?;
    let audited: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit.audit_log WHERE action = 'conversation.sensitive_viewed'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(audited, 1);
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8d_bubbles_inbound_outbound(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let c = new_contact(&pool, "Imam Youssef", "imam@example.org", true).await?;
    let n = conv(&pool, &c, "Horaires", "open", false, 100).await?;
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
    let articles: Vec<&str> = html.split("<article ").skip(1).collect();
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
    assert!(articles[1].contains("<span class=\"badge-delivery\">envoyée</span>"), "{}", articles[1]);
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
/// une étoile décorative de chaque côté.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8e_day_separators(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let c = new_contact(&pool, "Imam Youssef", "imam@example.org", true).await?;
    let n = conv(&pool, &c, "Horaires", "open", false, 100).await?;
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
    let star = r#"<svg class="icon khatim" aria-hidden="true"><use href="/static/waqf-icons.svg#khatim"/></svg>"#;
    assert!(days.iter().all(|d| d.matches(star).count() == 2), "{days:?}");
    let (first, today, second) = (at("premier-message")?, at("Aujourd")?, at("réponse-envoyée")?);
    assert!(at("<p class=\"day\">")? < first && first < today && today < second && second < at("dernier-message")?);
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8d_details_panel(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (me, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let (_, viewer) = signed_in(&pool, "v@example.org", "viewer").await?;
    let verified = new_contact(&pool, "Nadia", "nadia@example.net", true).await?;
    let unverified = new_contact(&pool, "Bilal", "bilal@example.net", false).await?;
    let free = conv(&pool, &verified, "libre", "open", false, 60).await?;
    let taken = conv(&pool, &unverified, "pris", "open", false, 60).await?;
    sqlx::query("UPDATE conversations SET assignee_id = $2::uuid WHERE number = $1")
        .bind(taken)
        .bind(me.to_string())
        .execute(&pool)
        .await?;
    let done = conv(&pool, &verified, "close", "resolved", false, 60).await?;
    let (_, html) = get(&app, &format!("/c/WS-{free}?view=open"), &agent).await?;
    let (_, aside) = html.split_once("<aside ").ok_or("panneau de détails absent")?;
    for term in ["Assignée à", "Priorité", "Statut"] {
        assert!(
            aside.contains(&format!(">{term}<")) || aside.contains(&format!(">{term}</label>")),
            "{term} : {aside}"
        );
    }
    assert!(aside.contains("<dl"), "liste de définitions : {aside}");
    // Assignation et priorité : mêmes routes, envoyées seulement à l'envoi du formulaire (bouton « Enregistrer » à la
    // suite de la liste) : aucun envoi au changement de valeur (WCAG 3.2.2).
    for route in ["assign", "priority"] {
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
    assert!(aside.contains("role=\"status\""), "zone d'annonce du résultat");
    // « Me l'assigner » : sans assigné, avec sa propre identité ; absent si quelqu'un est assigné.
    assert!(aside.contains("Me l&#39;assigner") || aside.contains("Me l'assigner"), "{aside}");
    let own = aside.split("Me l").next().ok_or("bouton")?;
    assert!(
        own.rsplit("<form").next().is_some_and(|f| f.contains(&format!("value=\"{me}\"")) && f.contains("/assign")),
        "{own}"
    );
    let (_, html) = get(&app, &format!("/c/WS-{taken}?view=open"), &agent).await?;
    assert!(!html.contains("Me l&#39;assigner") && !html.contains("Me l'assigner"), "déjà assignée");
    assert!(html.contains("Adresse non vérifiée") && !html.contains("Adresse vérifiée"), "{html}");
    let (_, html) = get(&app, &format!("/c/WS-{free}?view=open"), &agent).await?;
    assert!(html.contains("Adresse vérifiée") && !html.contains("Adresse non vérifiée"));
    assert!(html.contains("<bdi dir=\"ltr\">nadia@example.net</bdi>"));
    // Actions : « Reporter » (bouton-icône nommé, raccourci z) et « Résoudre » (pastille sombre, raccourci e) en
    // en-tête ; le reste dans « Autres actions ».
    let snooze = r#"<button id="status-snooze" class="icon-button" data-shortcut="z" aria-label="Reporter" title="Reporter (Z)">"#;
    assert!(html.contains(snooze) && html.contains("data-shortcut=\"e\">Résoudre</button>"), "{html}");
    let page = without_palette(&html);
    let (head, side) = page.split_once("<aside ").ok_or("aside")?;
    assert!(head.contains("Reporter") && head.contains("Résoudre") && !head.contains("Classer en spam"), "en-tête");
    assert!(side.contains("Autres actions") && side.contains("Classer en spam"), "{side}");
    assert!(head.matches("/status\"").count() == 2, "au plus deux actions de statut en en-tête");
    let (_, html) = get(&app, &format!("/c/WS-{done}?view=open"), &agent).await?;
    assert!(html.contains(">Rouvrir</button>") && !html.contains("Autres actions"), "{html}");
    // Un viewer : rien à modifier.
    let (_, html) = get(&app, &format!("/c/WS-{free}?view=open"), &viewer).await?;
    for forbidden in ["hx-post", "Me l&#39;assigner", "Autres actions", "<select"] {
        assert!(!html.contains(forbidden), "{forbidden} : {html}");
    }
    assert!(html.contains("Assignée à") && html.contains("Adresse vérifiée"), "le viewer lit les détails");
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8d_recent_requests_respect_sensitivity(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "admin").await?;
    let (_, viewer) = signed_in(&pool, "v@example.org", "viewer").await?;
    let nadia = new_contact(&pool, "Nadia", "nadia@example.net", true).await?;
    let other = new_contact(&pool, "Omar", "omar@example.net", true).await?;
    let current = conv(&pool, &nadia, "courante", "open", false, 10).await?;
    let mut older = Vec::new();
    for i in 0..7 {
        older.push(conv(&pool, &nadia, &format!("ancienne-{i}"), "resolved", false, 1_000 + i * 1_000).await?);
    }
    conv(&pool, &other, "autre-contact", "open", false, 20).await?;
    let secret = conv(&pool, &nadia, "sujet-confidentiel", "open", true, 500).await?;
    let (_, html) = get(&app, &format!("/c/WS-{current}?view=open"), &agent).await?;
    let (_, aside) = html.split_once("<aside ").ok_or("panneau")?;
    assert!(aside.contains("Demandes récentes"), "{aside}");
    let listed = aside.matches("href=\"/c/WS-").count();
    assert_eq!(listed, 5, "au plus 5 : {aside}");
    assert!(!aside.contains(&format!("href=\"/c/WS-{current}\"")), "pas la conversation courante");
    assert!(!aside.contains("autre-contact"), "pas un autre contact");
    assert_eq!(aside.matches("?view=open\"").count(), listed, "chaque lien garde la vue de la liste : {aside}");
    // Les plus récentes d'abord : la sensible (500 s), puis ancienne-0 (1 000 s), 1, 2, 3.
    assert!(aside.contains(&format!("WS-{secret}?view=open\"")) && aside.contains("Sensible"), "{aside}");
    assert!(!aside.contains("sujet-confidentiel"), "jamais le sujet d'une sensible : {aside}");
    let positions: Vec<_> =
        ["ancienne-0", "ancienne-1", "ancienne-2", "ancienne-3"].iter().filter_map(|s| aside.find(s)).collect();
    assert_eq!(positions.len(), 4, "{aside}");
    assert!(positions.windows(2).all(|w| w[0] < w[1]) && !aside.contains("ancienne-4"), "{aside}");
    assert!(aside.contains("Résolue"), "statut de chaque demande : {aside}");
    // Un viewer : aucune sensible dans la liste ; les cinq suivantes sont des demandes ordinaires.
    let (_, html) = get(&app, &format!("/c/WS-{current}?view=open"), &viewer).await?;
    let (_, aside) = html.split_once("<aside ").ok_or("panneau")?;
    assert!(
        !aside.contains(&format!("WS-{secret}"))
            && !aside.contains("sujet-confidentiel")
            && !html.contains("sujet-confidentiel")
    );
    assert_eq!(aside.matches("href=\"/c/WS-").count(), 5);
    assert!(aside.contains("ancienne-4"), "{aside}");
    // Sans autre demande : la section est absente.
    let alone = new_contact(&pool, "Seule", "seule@example.net", true).await?;
    let n = conv(&pool, &alone, "unique", "open", false, 10).await?;
    let (_, html) = get(&app, &format!("/c/WS-{n}?view=open"), &agent).await?;
    assert!(!html.contains("Demandes récentes"));
    let _ = older;
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8d_no_fake_controls(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let c = new_contact(&pool, "Nadia", "nadia@example.net", true).await?;
    let n = conv(&pool, &c, "Horaires", "open", false, 60).await?;
    msg(&pool, n, "inbound", "Salam", 60, "none", false).await?;
    let (_, html) = get(&app, &format!("/c/WS-{n}?view=open"), &agent).await?;
    for fake in ["Note interne", "Ctrl+K", "Ajouter", "Macros"] {
        assert!(!html.contains(fake), "{fake} n'existe pas encore : {html}");
    }
    // Zone de réponse : étiquette masquée mais présente, indication « Répondre à <adresse> », bouton « Envoyer ».
    assert!(html.contains("<label class=\"visually-hidden\" for=\"reply-body\">"), "{html}");
    assert!(html.contains("placeholder=\"Répondre à nadia@example.net…\""), "{html}");
    assert!(html.contains(">Envoyer</button>"), "{html}");
    Ok(())
}

/// Un `viewer` qui demande `?view=sensitive` sur la page d'une conversation retombe sur « Toutes ouvertes » : la vue
/// Sensibles n'est ni proposée ni affichée, et aucune conversation sensible n'est listée.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t8d_viewer_sensitive_view_falls_back_to_open(pool: PgPool) -> R<()> {
    let app = app(&pool)?;
    let (_, viewer) = signed_in(&pool, "v@example.org", "viewer").await?;
    let contact = new_contact(&pool, "Nadia", "nadia@example.net", true).await?;
    let open = conv(&pool, &contact, "sujet-ouvert", "open", false, 10).await?;
    conv(&pool, &contact, "sujet-secret", "open", true, 20).await?;
    let (status, html) = get(&app, &format!("/c/WS-{open}?view=sensitive"), &viewer).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("id=\"view-open\" href=\"/inbox?view=open\" aria-current=\"page\""), "{html}");
    assert!(
        !html.contains("view=sensitive")
            && !html.contains("sujet-secret")
            && html.matches("aria-current=\"page\"").count() == 1,
        "{html}"
    );
    assert_eq!(html.matches("aria-current=\"page\"").count(), 1, "une seule vue courante : {html}");
    Ok(())
}
