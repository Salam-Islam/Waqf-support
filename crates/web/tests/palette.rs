//! P1-T8d : palette de commandes (Ctrl K). Elle ne crée aucune action : chaque option désigne un élément déjà présent dans la page.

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

/// La palette de la page : du `<dialog id="palette">` à sa fermeture.
fn palette(html: &str) -> Option<&str> {
    html.split("<dialog id=\"palette\"").nth(1)?.split("</dialog>").next()
}

/// Les options de la palette : (libellé, attributs de l'option, touche directe).
fn options(palette: &str) -> Vec<(String, String, Option<String>)> {
    palette
        .split("<div role=\"option\"")
        .skip(1)
        .filter_map(|part| {
            let (attrs, rest) = part.split_once('>')?;
            let rest = rest.split("</div>").next()?;
            let label =
                rest.split("<span class=\"palette-label\">").nth(1)?.split("</span>").next()?.replace("&#39;", "'");
            let key = rest
                .split("<kbd class=\"touche\" dir=\"ltr\">")
                .nth(1)
                .and_then(|k| k.split("</kbd>").next())
                .map(str::to_owned);
            Some((label, attrs.to_owned(), key))
        })
        .collect()
}

/// Valeur de l'attribut `name` dans `attrs`.
fn attr<'a>(attrs: &'a str, name: &str) -> Option<&'a str> {
    attrs.split(&format!(" {name}=\"")).nth(1)?.split('"').next()
}

/// L'agent sur une conversation ouverte : les actions permises, puis les vues, chacune avec une cible présente dans la page.
#[tokio::test]
async fn ac_p1_t8d_palette_lists_views_and_actions() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let c = new_contact(&pool, "Nadia", "nadia@example.net", true).await?;
    let n = conv(&pool, &c, "Horaires", "open", 60).await?;
    let (status, html) = get(&app, &format!("/c/WS-{n}?view=open"), &agent).await?;
    assert_eq!(status, StatusCode::OK);
    let p = palette(&html).ok_or("pas de palette")?;
    for needed in [
        "role=\"combobox\"",
        "aria-expanded=\"true\"",
        "aria-controls=\"palette-list\"",
        "aria-activedescendant=",
        "aria-autocomplete=\"list\"",
        "role=\"listbox\"",
        "role=\"status\"",
    ] {
        assert!(p.contains(needed), "{needed} : {p}");
    }
    assert!(html.contains("id=\"palette-open\"") && html.contains("Rechercher une action"), "bouton d'ouverture");
    let all = options(p);
    let labels: Vec<_> = all.iter().map(|(label, ..)| label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "Répondre",
            "Écrire une note interne",
            "Assigner",
            "Me l'assigner",
            "Mettre en pause (durée habituelle)",
            "Résoudre",
            "Priorité",
            "Langue",
            "Classer en spam",
            "Gérer cette personne",
            "Raccourcis clavier",
            "Dire un ordre",
            "À moi",
            "Libres",
            "Mentions",
            "Toutes",
            "En retard",
            "Bientôt en retard",
            "À moi, en attente",
            "À moi, en pause",
            "En attente du contact",
            "En pause",
            "Résolues",
            "Spam",
            "Chercher des demandes",
            "Réponses types",
            "Bot",
            "Chiffres",
        ],
        "{p}"
    );
    assert!(p.contains("Aller à") && p.contains(">Actions<"), "deux groupes titrés : {p}");
    // Chaque option porte une action connue, un id, et une cible qui existe dans la page (hors de la palette).
    let outside = html.replace(p, "");
    let mut ids = std::collections::HashSet::new();
    for (label, attrs, _) in &all {
        assert!(ids.insert(attr(attrs, "id").ok_or("option sans id")?.to_owned()), "id en double : {label}");
        // Une vue s'ouvre par son adresse (P1-T22c) : son lien peut être rangé derrière un onglet ou un menu.
        if attr(attrs, "data-run") == Some("go") {
            assert!(
                attr(attrs, "data-href").is_some_and(|href| href.starts_with("/inbox?view=")
                    || ["/search", "/responses", "/bot", "/reports"].contains(&href)),
                "{label} : {attrs}"
            );
            continue;
        }
        assert!(matches!(attr(attrs, "data-run"), Some("click" | "focus")), "{label} : {attrs}");
        let target = attr(attrs, "data-target").ok_or("option sans cible")?;
        let id = target.strip_prefix('#').ok_or("cible hors id")?;
        assert!(outside.contains(&format!(" id=\"{id}\"")), "{label} : la cible {target} n'est pas dans la page");
    }
    let key = |wanted: &str| all.iter().find(|(label, ..)| label == wanted).and_then(|(.., key)| key.as_deref());
    assert_eq!(
        [
            key("Répondre"),
            key("Assigner"),
            key("Mettre en pause (durée habituelle)"),
            key("Résoudre"),
            key("Priorité"),
            key("Raccourcis clavier")
        ],
        [Some("r"), Some("a"), Some("z"), Some("e"), Some("p"), Some("?")]
    );
    assert_eq!((key("Me l'assigner"), key("Classer en spam"), key("Spam")), (None, None, None));
    for fake in ["Macros", "Étiquette"] {
        assert!(!p.contains(fake), "{fake} n'existe pas encore : {p}");
    }
    // Une conversation résolue : « Rouvrir » à la place de « Résoudre » et de « Mettre en pause » ; assignée : plus de « Me l'assigner ».
    let done = conv(&pool, &c, "Fini", "resolved", 60).await?;
    sqlx::query("UPDATE conversations SET assignee_id = (SELECT id FROM agents LIMIT 1) WHERE number = $1")
        .bind(done)
        .execute(&pool)
        .await?;
    let (_, html) = get(&app, &format!("/c/WS-{done}"), &agent).await?;
    let labels: Vec<_> =
        options(palette(&html).ok_or("pas de palette")?).into_iter().map(|(label, ..)| label).collect();
    assert!(labels.contains(&"Rouvrir".to_owned()), "{labels:?}");
    for gone in ["Résoudre", "Mettre en pause (durée habituelle)", "Me l'assigner", "Classer en spam"] {
        assert!(!labels.contains(&gone.to_owned()), "{gone} : {labels:?}");
    }
    Ok(())
}

/// Un `viewer` : aucune action de tri ni de réponse ; seule l'aide des raccourcis reste.
#[tokio::test]
async fn ac_p1_t8d_palette_hides_forbidden_actions() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, viewer) = signed_in(&pool, "v@example.org", "viewer").await?;
    let c = new_contact(&pool, "Nadia", "nadia@example.net", true).await?;
    let n = conv(&pool, &c, "Horaires", "open", 60).await?;
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &viewer).await?;
    let p = palette(&html).ok_or("pas de palette")?;
    let labels: Vec<_> = options(p).into_iter().map(|(label, ..)| label).collect();
    assert_eq!(
        labels,
        [
            "Raccourcis clavier",
            "Dire un ordre",
            "À moi",
            "Libres",
            "Toutes",
            "En retard",
            "Bientôt en retard",
            "À moi, en attente",
            "À moi, en pause",
            "En attente du contact",
            "En pause",
            "Résolues",
            "Spam",
            "Chercher des demandes",
            "Bot",
            "Chiffres"
        ],
        "{p}"
    );
    assert!(!p.contains("palette-view-sensitive") && !p.contains("#view-sensitive"), "{p}");
    for forbidden in ["#reply-body", "#triage-", "#status-", "#assign-me"] {
        assert!(!p.contains(forbidden), "{forbidden} : {p}");
    }
    Ok(())
}

/// Sur la liste de l'inbox, la palette propose de naviguer entre les vues et de régler les filtres de la liste
/// (P1-T14) ; aucune action sur une demande, et chaque commande désigne un élément présent.
#[tokio::test]
async fn ac_p1_t8d_palette_on_inbox_has_navigation_and_filters() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let (_, html) = get(&app, "/inbox?view=open", &agent).await?;
    let p = palette(&html).ok_or("pas de palette")?;
    let all = options(p);
    let target = |attrs: &str| attr(attrs, "data-target").map(str::to_owned).unwrap_or_default();
    // P1-T21e1 : « Chercher des demandes » mène à la page « Demandes », touche `/`.
    let search: Vec<_> = all.iter().filter(|(_, attrs, _)| attr(attrs, "data-href") == Some("/search")).collect();
    assert!(
        matches!(search.as_slice(), [(_, attrs, Some(key))] if attr(attrs, "data-run") == Some("go") && key == "/"),
        "{p}"
    );
    let (views, filters): (Vec<_>, Vec<_>) = all
        .iter()
        .filter(|(_, attrs, _)| attr(attrs, "data-href") != Some("/search"))
        .partition(|(_, attrs, _)| attr(attrs, "data-run") == Some("go"));
    assert_eq!((views.len(), filters.len()), (15, 6), "{p}");
    assert!(views.iter().all(|(_, _, key)| key.is_none()), "{p}");
    for (_, attrs, key) in filters {
        let target = target(attrs);
        assert!(attr(attrs, "data-run") == Some("focus") && key.is_none() && target.ends_with("-filter"), "{p}");
        let id = target.trim_start_matches('#');
        assert!(html.contains(&format!(r#"<select id="{id}""#)), "{id} absent de la page");
    }
    assert!(p.contains("Aller à") && p.contains(">Actions<"), "{p}");
    Ok(())
}

/// P1-T21d (CIBLE §7 et §11) : la palette refondue montre chaque touche comme une touche, gauche à droite même en arabe
/// (sinon `[` s'affiche `]`), et dit en pied comment s'en servir au clavier.
#[tokio::test]
async fn ac_p1_t21_palette_keys_read_left_to_right() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = signed_in(&pool, "a@example.org", "agent").await?;
    let c = new_contact(&pool, "Nadia", "nadia@example.net", true).await?;
    let n = conv(&pool, &c, "Horaires", "open", 60).await?;
    let (_, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    let palette = palette(&html).ok_or("palette absente")?;
    assert!(palette.matches("<kbd").count() >= 5, "{palette}");
    assert_eq!(
        palette.matches("<kbd").count(),
        palette.matches("<kbd class=\"touche\" dir=\"ltr\">").count(),
        "{palette}"
    );
    let foot = palette.split("<p class=\"palette-bas\"").nth(1).ok_or("pied absent")?;
    for word in ["choisir", "Entrée", "Échap"] {
        assert!(foot.contains(word), "{word} : {foot}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p1_t26_rare_gestures_are_folded_and_in_the_palette() -> R<()> {
    // Fusionner, exporter et effacer sont repliés sous un nom clair ; la palette y mène, pour qui en a le droit seulement.
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let contact = new_contact(&pool, "Omar", "omar@example.org", true).await?;
    let number = conv(&pool, &contact, "Écran éteint", "open", 60).await?;
    let (_, admin) = signed_in(&pool, "admin@example.org", "admin").await?;
    let (_, viewer) = signed_in(&pool, "viewer@example.org", "viewer").await?;
    let (status, html) = get(&app, &format!("/c/WS-{number}"), &admin).await?;
    assert_eq!(status, StatusCode::OK);
    let fold = html.split("id=\"gerer\"").nth(1).and_then(|s| s.split("</details>").next()).ok_or("repli")?;
    for link in ["merge", "export", "erase"] {
        let href = format!("href=\"/c/WS-{number}/{link}\"");
        assert!(fold.contains(&href), "{link} dans le repli");
        assert_eq!(html.matches(&href).count(), 1, "{link} à un seul endroit");
    }
    assert!(html.contains("id=\"gerer-personne\""));
    assert!(palette(&html).ok_or("palette")?.contains("#gerer-personne"));
    let (_, html) = get(&app, &format!("/c/WS-{number}"), &viewer).await?;
    assert!(!html.contains("gerer-personne"));
    Ok(())
}

#[tokio::test]
async fn ac_p1_t26_ctrl_enter_is_listed_where_a_text_can_leave() -> R<()> {
    // Aide des touches : Ctrl Entrée tant qu'un texte peut partir, même une note seule (demande close) ; jamais pour un lecteur.
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let contact = new_contact(&pool, "Omar", "omar@example.org", true).await?;
    let number = conv(&pool, &contact, "Écran éteint", "closed", 60).await?;
    let (_, agent) = signed_in(&pool, "agent@example.org", "agent").await?;
    let (_, viewer) = signed_in(&pool, "viewer@example.org", "viewer").await?;
    let key = "Envoyer la réponse, ou ajouter la note";
    let (status, html) = get(&app, &format!("/c/WS-{number}"), &agent).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("id=\"note-body\"") && html.contains(key), "{html}");
    assert!(!html.contains("id=\"palette-action-reply\""), "{html}");
    let (_, html) = get(&app, &format!("/c/WS-{number}"), &viewer).await?;
    assert!(!html.contains(key), "{html}");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t26_rare_pages_are_under_more_and_in_the_palette() -> R<()> {
    // Les pages rares sont sous « Plus » et dans la palette ; ouverte, une page garde sa marque. Peu de pages : pas de menu.
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, admin) = signed_in(&pool, "admin@example.org", "admin").await?;
    let (_, viewer) = signed_in(&pool, "viewer@example.org", "viewer").await?;
    let (status, html) = get(&app, "/kb", &admin).await?;
    assert_eq!(status, StatusCode::OK);
    let more = html.split("class=\"rail-autres\"").nth(1).and_then(|s| s.split("</details>").next()).ok_or("Plus")?;
    assert!(more.contains("href=\"/kb\" aria-current=\"true\""), "{more}");
    assert!(!more.contains("href=\"/responses\""), "les réponses types restent en vue");
    let list = palette(&html).ok_or("palette")?;
    for href in more.split("href=\"/").skip(1).filter_map(|s| s.split('"').next()).filter(|h| !h.starts_with("static/"))
    {
        assert!(list.contains(&format!("data-href=\"/{href}\"")), "/{href} dans la palette");
    }
    let (_, html) = get(&app, "/inbox?view=mine", &viewer).await?;
    let pages = html.split("class=\"rail-pages\"").nth(1).and_then(|s| s.split("</nav>").next()).unwrap_or_default();
    assert!(!pages.contains("<details class=\"rail-autres\"") || pages.matches("rail-lien").count() > 4);
    // Un agent a trois pages (réponses types, bot, chiffres) : trois tiennent en vue, sans menu.
    let (_, agent) = signed_in(&pool, "agent@example.org", "agent").await?;
    let (_, html) = get(&app, "/inbox?view=mine", &agent).await?;
    let pages = html.split("class=\"rail-pages\"").nth(1).and_then(|s| s.split("</nav>").next()).ok_or("pages")?;
    assert_eq!(pages.matches("rail-lien").count(), 3, "{pages}");
    assert!(!pages.contains("rail-autres"), "{pages}");
    Ok(())
}
