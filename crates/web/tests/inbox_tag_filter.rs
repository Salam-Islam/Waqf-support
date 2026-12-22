//! P1-T11b2 (partie B) : filtre de la liste par étiquette (F-INBOX-2) et commande « Étiquette » de la palette. Données inventées, domaines example.*.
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

/// Session d'un agent : cookies de session et de CSRF.
struct Agent {
    cookies: String,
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
    Ok(Agent { cookies: format!("{csrf}; {session}") })
}

/// Une conversation d'un contact nouveau (adresse propre à `name`) ; renvoie son numéro.
async fn conv(pool: &PgPool, name: &str) -> R<i64> {
    Ok(sqlx::query_scalar(
        "WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
                    VALUES ('support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support')
                    ON CONFLICT (address) DO UPDATE SET address = EXCLUDED.address RETURNING id),
              c AS (INSERT INTO contacts (display_name) VALUES ($1) RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT $1 || '@example.net', id FROM c)
         INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
         SELECT c.id, b.id, 'email', 'Sujet ' || $1, 'open', now() FROM c, b RETURNING number",
    )
    .bind(name)
    .fetch_one(pool)
    .await?)
}

async fn tag(pool: &PgPool, slug: &str, fr: &str, archived: bool) -> R<String> {
    Ok(sqlx::query_scalar(
        "INSERT INTO tags (slug, label, color, archived_at)
         VALUES ($1, jsonb_build_object('fr', $2::text, 'ar', 'وسم ' || $2::text, 'en', $2::text), '#2e7d32',
                 CASE WHEN $3 THEN now() END) RETURNING id::text",
    )
    .bind(slug)
    .bind(fr)
    .bind(archived)
    .fetch_one(pool)
    .await?)
}

async fn put(pool: &PgPool, n: i64, tag: &str) -> R<()> {
    sqlx::query(
        "INSERT INTO conversation_tags (conversation_id, tag_id) SELECT id, $2::uuid FROM conversations WHERE number = $1",
    )
    .bind(n)
    .bind(tag)
    .execute(pool)
    .await?;
    Ok(())
}

async fn get(app: &Router, uri: &str, who: &Agent, lang: &str) -> R<(StatusCode, String)> {
    let req = Request::get(uri).header(header::COOKIE, &who.cookies).header(header::ACCEPT_LANGUAGE, lang);
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Numéros affichés dans la liste (`WS-n`), dans l'ordre de la page.
fn listed(html: &str) -> Vec<String> {
    html.split(r#"class="conv-name"#)
        .skip(1)
        .filter_map(|p| p.split("href=\"/c/").nth(1)?.split(['?', '"']).next().map(str::to_owned))
        .collect()
}

fn ws(n: i64) -> String {
    format!("WS-{n}")
}

#[tokio::test]
async fn ac_p1_t11_filter_lists_only_tagged() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let (a, b, c) = (conv(&pool, "un").await?, conv(&pool, "deux").await?, conv(&pool, "trois").await?);
    let (billing, hajj) =
        (tag(&pool, "billing", "Facturation", false).await?, tag(&pool, "hajj", "Hajj", false).await?);
    put(&pool, a, &billing).await?;
    put(&pool, b, &billing).await?;
    put(&pool, b, &hajj).await?;
    let all = listed(&get(&app, "/inbox?view=open", &agent, "fr").await?.1);
    assert_eq!(all.len(), 3, "{all:?}");
    for (uri, expected) in [
        ("/inbox?view=open&tag=billing", vec![ws(a), ws(b)]),
        ("/inbox?view=open&tag=hajj", vec![ws(b)]),
        ("/inbox?view=open&tag=", vec![ws(a), ws(b), ws(c)]),
    ] {
        let (status, html) = get(&app, uri, &agent, "fr").await?;
        let mut got = listed(&html);
        got.sort();
        assert_eq!((status, got), (StatusCode::OK, expected), "{uri}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_filter_unknown_or_malformed_slug_is_404() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    conv(&pool, "un").await?;
    for bad in ["inconnu", "..", "A%20B", "x'--", "%3Cb%3E"] {
        let (status, _) = get(&app, &format!("/inbox?view=open&tag={bad}"), &agent, "fr").await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{bad}");
    }
    Ok(())
}

/// Une étiquette archivée reste filtrable : les demandes qui la portent encore doivent pouvoir être retrouvées.
#[tokio::test]
async fn ac_p1_t11_filter_archived_tag_still_filters() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let a = conv(&pool, "un").await?;
    conv(&pool, "deux").await?;
    let old = tag(&pool, "old", "Ancienne", true).await?;
    put(&pool, a, &old).await?;
    let (status, html) = get(&app, "/inbox?view=open&tag=old", &agent, "fr").await?;
    assert_eq!((status, listed(&html)), (StatusCode::OK, vec![ws(a)]));
    assert!(html.contains(r#"<option value="old" selected>Ancienne"#), "{html}");
    let (_, plain) = get(&app, "/inbox?view=open", &agent, "fr").await?;
    assert!(!plain.contains(r#"value="old""#), "une étiquette archivée n'est pas proposée sans être choisie");
    Ok(())
}

/// Toute l'équipe voit les mêmes demandes : l'étiquette « sensible » est une étiquette ordinaire (décision du
/// propriétaire du 9 déc. 2026), un `viewer` et un admin reçoivent la même liste filtrée.
#[tokio::test]
async fn ac_p1_t11_filter_same_for_every_role() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let admin = signed_in(&app, &pool, "ad@example.org", "admin").await?;
    let (one, two) = (conv(&pool, "un").await?, conv(&pool, "deux").await?);
    let t = tag(&pool, "sensible", "Sensible", false).await?;
    put(&pool, one, &t).await?;
    put(&pool, two, &t).await?;
    let (_, v) = get(&app, "/inbox?view=open&tag=sensible", &viewer, "fr").await?;
    let (_, a) = get(&app, "/inbox?view=open&tag=sensible", &admin, "fr").await?;
    assert_eq!(listed(&v).len(), 2, "{v}");
    assert_eq!(listed(&v), listed(&a));
    Ok(())
}

/// La page suivante garde le filtre.
#[tokio::test]
async fn ac_p1_t11_filter_survives_pagination() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let t = tag(&pool, "billing", "Facturation", false).await?;
    let first = conv(&pool, "x0").await?;
    for i in 1..52 {
        conv(&pool, &format!("x{i}")).await?;
    }
    sqlx::query("INSERT INTO conversation_tags (conversation_id, tag_id) SELECT id, $1::uuid FROM conversations WHERE number <= $2 + 50")
        .bind(&t)
        .bind(first)
        .execute(&pool)
        .await?;
    let (_, page1) = get(&app, "/inbox?view=open&tag=billing", &agent, "fr").await?;
    assert_eq!(listed(&page1).len(), 50);
    let next =
        page1.split(r#"<a class="button" href=""#).nth(1).and_then(|s| s.split('"').next()).ok_or("pas de suite")?;
    assert!(next.contains("tag=billing") && next.contains("view=open"), "{next}");
    let (_, page2) = get(&app, &next.replace("&amp;", "&").replace("&#38;", "&"), &agent, "fr").await?;
    assert_eq!(listed(&page2).len(), 1, "51 demandes étiquetées : 50 puis 1");
    Ok(())
}

/// La barre de filtre : libellés dans la langue de l'agent, choix actuel, lien pour retirer le filtre.
#[tokio::test]
async fn ac_p1_t11_filter_bar_localised() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    conv(&pool, "un").await?;
    tag(&pool, "billing", "Facturation", false).await?;
    let (_, none) = get(&app, "/inbox?view=open", &agent, "fr").await?;
    assert!(none.contains(r#"<form class="list-filter" method="get" action="/inbox""#), "{none}");
    assert!(none.contains(r#"<input type="hidden" name="view" value="open">"#), "{none}");
    assert!(
        none.contains(r#"<option value="billing">Facturation</option>"#) && !none.contains("Retirer les filtres"),
        "{none}"
    );
    let (_, fr) = get(&app, "/inbox?view=open&tag=billing", &agent, "fr").await?;
    assert!(
        fr.contains(r#"<option value="billing" selected>Facturation</option>"#) && fr.contains("Retirer les filtres"),
        "{fr}"
    );
    let (_, ar) = get(&app, "/inbox?view=open&tag=billing", &agent, "ar").await?;
    assert!(ar.contains("وسم Facturation</option>"), "{ar}");
    let (_, en) = get(&app, "/inbox?view=open&tag=billing", &agent, "en").await?;
    assert!(en.contains(r#"<option value="billing" selected>Facturation</option>"#), "{en}");
    Ok(())
}

/// Pas d'étiquette au catalogue : pas de champ de filtre par étiquette (les autres filtres restent, P1-T14).
#[tokio::test]
async fn ac_p1_t11_filter_bar_hidden_without_tags() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let (_, html) = get(&app, "/inbox?view=open", &agent, "fr").await?;
    assert!(!html.contains("tag-filter"), "{html}");
    Ok(())
}

fn palette_has_tag(html: &str) -> bool {
    html.split("<dialog id=\"palette\"").nth(1).and_then(|p| p.split("</dialog>").next()).is_some_and(|p| {
        p.contains(r##"data-target="#triage-tag""##) && p.contains("<kbd class=\"touche\" dir=\"ltr\">t</kbd>")
    })
}

/// La commande « Étiquette » (touche T) n'existe que si le sélecteur d'ajout est dans la page.
#[tokio::test]
async fn ac_p1_t11_palette_tag_command() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let n = conv(&pool, "un").await?;
    let uri = format!("/c/WS-{n}");
    let (_, empty) = get(&app, &uri, &agent, "fr").await?;
    assert!(!palette_has_tag(&empty), "pas d'étiquette à ajouter : pas de commande");
    let t = tag(&pool, "billing", "Facturation", false).await?;
    let (_, html) = get(&app, &uri, &agent, "fr").await?;
    assert!(palette_has_tag(&html), "{html}");
    assert!(
        html.contains("<kbd class=\"touche\" dir=\"ltr\">t</kbd>") && html.contains(r#"id="triage-tag""#),
        "{html}"
    );
    let (_, v) = get(&app, &uri, &viewer, "fr").await?;
    assert!(!palette_has_tag(&v), "un viewer ne pose pas d'étiquette");
    put(&pool, n, &t).await?;
    let (_, done) = get(&app, &uri, &agent, "fr").await?;
    assert!(!palette_has_tag(&done), "toutes les étiquettes sont posées : plus rien à ajouter");
    Ok(())
}
