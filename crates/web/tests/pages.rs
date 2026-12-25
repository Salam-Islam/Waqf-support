//! P1-T22e : les pages hors des demandes dans la navigation commune. Données inventées, domaines example.*.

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

/// Session d'un agent de rôle `role` : cookies de session et de CSRF.
struct Agent {
    cookies: String,
}

/// Compte `name` de rôle `role`, avec une session ouverte à `NOW`.
async fn signed_in(app: &Router, pool: &PgPool, email: &str, name: &str, role: &str) -> R<Agent> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, $2, $3::agent_role) RETURNING id::text",
    )
    .bind(email)
    .bind(name)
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

async fn get(app: &Router, uri: &str, who: Option<&Agent>) -> R<(StatusCode, String)> {
    let mut req = Request::get(uri);
    if let Some(who) = who {
        req = req.header(header::COOKIE, &who.cookies);
    }
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Texte entre `from` et `to`, la première fois.
fn between<'a>(html: &'a str, from: &str, to: &str) -> Option<&'a str> {
    html.split_once(from)?.1.split_once(to).map(|(inside, _)| inside)
}

/// AC-NAV-1 : chaque page hors des demandes a la navigation commune, avec l'entrée de la page marquée, la palette et
/// l'aide ; un titre, une phrase ; ni lien vers la boîte de réception, ni liste relue en direct.
#[tokio::test]
async fn ac_p1_t22_other_pages_share_the_navigation() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "a@example.org", "Amina Admin", "admin").await?;
    signed_in(&app, &pool, "b@example.org", "Bilal Agent", "agent").await?;
    let bilal: String =
        sqlx::query_scalar("SELECT id::text FROM agents WHERE email = 'b@example.org'").fetch_one(&pool).await?;
    let member = format!("/admin/team/{bilal}");
    for (uri, here) in [
        ("/admin/team", "/admin/team"),
        (member.as_str(), "/admin/team"),
        ("/admin/team/invite", "/admin/team"),
        ("/admin/tags", "/admin/tags"),
        ("/admin/emails", "/admin/emails"),
        ("/admin/gaps", "/admin/gaps"),
        ("/passkeys", "/passkeys"),
        ("/passkeys/new", "/passkeys"),
        ("/recovery-codes", "/passkeys"),
        ("/search", ""),
    ] {
        let (status, html) = get(&app, uri, Some(&admin)).await?;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(html.contains(r#"id="view-mine""#) && html.contains(r#"id="palette""#), "{uri} : {html}");
        assert!(html.contains(r#"<dialog id="shortcuts-help""#), "{uri}");
        // Pas de liste : rien n'est relu en arrière-plan sur ces pages.
        assert!(!html.contains(r#"id="volet""#) && !html.contains(r#"id="liste""#), "{uri}");
        let marked: Vec<&str> = html
            .split("<a ")
            .skip(1)
            .filter_map(|a| a.split('>').next())
            .filter(|a| a.contains("aria-current=") && !a.contains("/search?"))
            .collect();
        assert_eq!(marked.len(), usize::from(!here.is_empty()), "{uri} : {marked:?}");
        assert!(marked.iter().all(|a| a.contains(&format!(r#"href="{here}""#))), "{uri} : {marked:?}");
        assert_eq!(html.matches("<h1").count(), 1, "{uri}");
        let main = between(&html, r#"<main id="main""#, "</main>").ok_or("pas de page")?;
        assert!(!main.contains(r#"href="/inbox""#), "{uri} : {main}");
    }
    let (_, html) = get(&app, "/admin/tags", Some(&admin)).await?;
    let settings = between(&html, r#"<details class="reglages""#, "</summary>").ok_or("pas de réglages")?;
    assert!(settings.contains(r#"aria-current="true""#), "« Réglages » dit qu'on y est : {settings}");
    let (_, html) = get(&app, "/admin/team", Some(&admin)).await?;
    let settings = between(&html, r#"<details class="reglages""#, "</summary>").ok_or("pas de réglages")?;
    assert!(!settings.contains("aria-current"), "« Équipe » n'est pas dans les réglages : {settings}");
    // Sur les demandes, une vue à onglets marque sa place (« true ») ; une vue sans onglets est la page même (« page »).
    for (view, current) in [("mine", "true"), ("mentions", "page")] {
        let (_, html) = get(&app, &format!("/inbox?view={view}"), Some(&admin)).await?;
        let link = between(&html, &format!(r#"id="view-{view}""#), ">").ok_or("pas d'entrée")?;
        assert!(link.contains(&format!(r#"aria-current="{current}""#)), "{view} : {link}");
    }
    // L'aide de la recherche garde « cocher » pour qui peut agir sur plusieurs demandes.
    let (_, html) = get(&app, "/search", Some(&admin)).await?;
    assert!(["j", "x"].iter().all(|key| html.contains(&format!(r#"<kbd dir="ltr">{key}</kbd>"#))), "{html}");
    Ok(())
}

/// AC-NAV-2 : « Équipe » s'appelle partout pareil, l'invitation est un bouton, une date se lit dans la langue de l'agent
/// et garde sa forme exacte pour les machines.
#[tokio::test]
async fn ac_p1_t22_team_page_in_plain_words() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "a@example.org", "Amina Admin", "admin").await?;
    let (_, html) = get(&app, "/admin/team", Some(&admin)).await?;
    assert!(html.contains("<h1>Équipe</h1>") && !html.contains("Qui peut quoi"), "{html}");
    assert!(html.contains(r#"<a class="button" href="/admin/team/invite">Inviter une personne</a>"#), "{html}");
    assert!(html.contains(r#"<time datetime="2026-11-30">30 novembre 2026</time>"#), "{html}");
    for (lang, date) in [("ar", "30 نوفمبر 2026"), ("en", "30 November 2026")] {
        let req =
            Request::get("/admin/team").header(header::COOKIE, format!("{}; __Host-waqf-lang={lang}", admin.cookies));
        let res = app.clone().oneshot(req.body(Body::empty())?).await?;
        let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
        assert!(html.contains(date), "{lang} : {html}");
    }
    Ok(())
}

/// AC-NAV-3 : `/` mène un agent connecté à ses demandes, et un visiteur à l'accueil, qui offre de se connecter. Ses gestes de compte (passkeys, codes,
/// autres sessions) sont sur une seule page, atteinte depuis le menu du profil par tout rôle.
#[tokio::test]
async fn ac_p1_t22_home_goes_to_requests_and_account_page_gathers() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let viewer = signed_in(&app, &pool, "v@example.org", "Valia Vue", "viewer").await?;
    let res =
        app.clone().oneshot(Request::get("/").header(header::COOKIE, &viewer.cookies).body(Body::empty())?).await?;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers().get(header::LOCATION).map(|v| v.as_bytes()), Some(&b"/inbox"[..]));
    assert_eq!(res.headers().get(header::CACHE_CONTROL).map(|v| v.as_bytes()), Some(&b"no-store"[..]));
    let (status, html) = get(&app, "/", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"<a class="button" href="/login">"#) && !html.contains("/sessions/others"), "{html}");

    let (_, inbox) = get(&app, "/inbox", Some(&viewer)).await?;
    let profile = between(&inbox, r#"<div class="profile-choices">"#, "</details>").ok_or("pas de profil")?;
    assert!(profile.contains(r#"<a href="/passkeys">Mon compte et sécurité</a>"#), "{profile}");
    let (_, html) = get(&app, "/passkeys", Some(&viewer)).await?;
    for expected in [
        "<h1>Mon compte et sécurité</h1>",
        r#"href="/passkeys/new""#,
        r#"href="/recovery-codes""#,
        r#"hx-post="/sessions/others""#,
    ] {
        assert!(html.contains(expected), "{expected} : {html}");
    }
    // La navigation d'un observateur n'offre que ce qui lui est ouvert, ici comme sur les demandes ; pas de case à cocher.
    let (_, search) = get(&app, "/search", Some(&viewer)).await?;
    for page in [&html, &search] {
        assert!(page.contains(r#"id="view-mine""#), "{page}");
        for closed in [r#"href="/admin/"#, r#"href="/responses""#, r#"id="view-mentions""#, "<kbd dir=\"ltr\">x</kbd>"]
        {
            assert!(!page.contains(closed), "{closed} : {page}");
        }
    }
    assert!(search.contains(r#"<kbd dir="ltr">j</kbd>"#), "{search}");
    // Sans seconde passkey, rien à retirer : la page ne demande pas de confirmation pour rien.
    assert!(!html.contains(r#"id="reauth""#) && html.contains("Ajoutez une deuxième passkey"), "{html}");
    Ok(())
}
