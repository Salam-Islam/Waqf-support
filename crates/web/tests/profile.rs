//! P1-T20d : menu du profil (langue de l'interface choisie par l'agent, déconnexion). P2-T12f1 : choix des emails d'avis. Données inventées, domaines example.*.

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

async fn send(app: &Router, req: Request<Body>) -> R<(StatusCode, axum::http::HeaderMap, String)> {
    let res = app.clone().oneshot(req).await?;
    let (status, headers) = (res.status(), res.headers().clone());
    Ok((status, headers, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

fn page(cookies: &str, accept: &str) -> R<Request<Body>> {
    Ok(Request::get("/inbox")
        .header(header::COOKIE, cookies)
        .header(header::ACCEPT_LANGUAGE, accept)
        .body(Body::empty())?)
}

fn choose(who: &Agent, value: &str, current: &str) -> R<Request<Body>> {
    Ok(Request::post("/preferences/language")
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
        .header("HX-CSRF", &who.token)
        .header("HX-Request", "true")
        .header("HX-Current-URL", current)
        .body(Body::from(format!("value={value}")))?)
}

/// Essai du 15 déc. : un navigateur en italien affichait l'interface en anglais, sans moyen d'en changer. L'agent choisit
/// la langue dans le menu de son profil ; le choix est gardé dans un cookie du navigateur et passe avant celle du
/// navigateur. Le retour se fait sur la même page de l'application, jamais vers une autre adresse.
#[tokio::test]
async fn ac_p1_t20_agent_chooses_interface_language() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let italian = "it-IT,it;q=0.9,en-US;q=0.8,en;q=0.7";
    let (_, _, html) = send(&app, page(&agent.cookies, italian)?).await?;
    assert!(html.contains("<html lang=\"en\""), "anglais par défaut pour un navigateur italien");
    // Le menu du profil offre les trois langues et la déconnexion.
    let menu = html.split("<details class=\"profile-menu\"").nth(1).ok_or("menu du profil")?;
    let menu = menu.split("</details>").next().ok_or("fin du menu")?;
    for value in ["fr", "ar", "en"] {
        assert!(menu.contains(&format!("name=\"value\" value=\"{value}\"")), "{value} : {menu}");
    }
    assert!(menu.contains("hx-post=\"/preferences/language\"") && menu.contains("hx-post=\"/logout\""), "{menu}");
    let (code, headers, _) = send(&app, choose(&agent, "fr", &format!("{ORIGIN}/c/WS-1000?view=open"))?).await?;
    assert_eq!(code, StatusCode::OK);
    let cookie = headers.get(header::SET_COOKIE).ok_or("cookie de langue")?.to_str()?;
    assert_eq!(cookie, "__Host-waqf-lang=fr; Path=/; Max-Age=31536000; Secure; HttpOnly; SameSite=Lax");
    assert_eq!(headers.get("hx-redirect").ok_or("retour")?, "/c/WS-1000?view=open");
    let with_choice = format!("{}; __Host-waqf-lang=fr", agent.cookies);
    let (_, _, html) = send(&app, page(&with_choice, italian)?).await?;
    assert!(html.contains("<html lang=\"fr\""), "le choix passe avant le navigateur");
    // Valeur hors liste : refusée, aucun cookie ; cookie illisible : langue du navigateur.
    let (code, headers, _) = send(&app, choose(&agent, "it", &format!("{ORIGIN}/inbox"))?).await?;
    assert_eq!((code, headers.get(header::SET_COOKIE).is_none()), (StatusCode::BAD_REQUEST, true));
    // Un autre nom de champ, ou un champ de trop : refusés aussi.
    for body in ["lang=fr", "value=fr&value=en", "value=fr&x=1"] {
        let mut req = choose(&agent, "fr", &format!("{ORIGIN}/inbox"))?;
        *req.body_mut() = Body::from(body);
        assert_eq!(send(&app, req).await?.0, StatusCode::BAD_REQUEST, "{body}");
    }
    let (_, _, html) = send(&app, page(&format!("{}; __Host-waqf-lang=xx", agent.cookies), italian)?).await?;
    assert!(html.contains("<html lang=\"en\""));
    // Le choix passe aussi avant une langue livrée du navigateur ; un nom de cookie voisin est ignoré.
    let (_, _, html) = send(&app, page(&with_choice, "ar")?).await?;
    assert!(html.contains("<html lang=\"fr\""));
    let (_, _, html) = send(&app, page(&format!("{}; __Host-waqf-langx=fr", agent.cookies), "ar")?).await?;
    assert!(html.contains("<html lang=\"ar\""));
    // Retour : seulement le chemin d'une page de l'application, sinon la boîte de réception (jamais `//…`).
    for (current, expected) in [
        (format!("{ORIGIN}//evil.example/inbox"), "/inbox"),
        ("https://evil.example/c/WS-1".to_owned(), "/c/WS-1"),
        (format!("{ORIGIN}/admin/tags"), "/admin/tags"),
        (format!("{ORIGIN}/search?q=horaire"), "/search?q=horaire"),
        (format!("{ORIGIN}/responses/new"), "/responses/new"),
        (format!("{ORIGIN}/login?next=/inbox"), "/inbox"),
        ("x".to_owned(), "/inbox"),
    ] {
        let (_, headers, _) = send(&app, choose(&agent, "ar", &current)?).await?;
        assert_eq!(headers.get("hx-redirect").ok_or("retour")?, expected, "{current}");
    }
    let mut without = choose(&agent, "ar", "")?;
    without.headers_mut().remove("HX-Current-URL");
    let (_, headers, _) = send(&app, without).await?;
    assert_eq!(headers.get("hx-redirect").ok_or("retour")?, "/inbox");
    Ok(())
}

/// La déconnexion du menu passe par htmx : la page entière part vers l'accueil, la session est révoquée.
#[tokio::test]
async fn ac_p1_t20_logout_from_the_profile_menu() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let req = Request::post("/logout")
        .header(header::COOKIE, &agent.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header("HX-CSRF", &agent.token)
        .header("HX-Request", "true")
        .body(Body::empty())?;
    let (code, headers, _) = send(&app, req).await?;
    assert_eq!((code, headers.get("hx-redirect").map(|v| v.as_bytes())), (StatusCode::OK, Some(&b"/"[..])));
    assert!(headers.get(header::SET_COOKIE).ok_or("cookie effacé")?.to_str()?.contains("__Host-sid="));
    let res =
        app.clone().oneshot(Request::get("/inbox").header(header::COOKIE, &agent.cookies).body(Body::empty())?).await?;
    assert_eq!(res.status(), StatusCode::SEE_OTHER, "session révoquée");
    Ok(())
}

/// Le choix de langue ne demande pas de session (garde CSRF seulement) : il ne touche que le navigateur qui le fait, et
/// sert aussi avant la connexion. Décision écrite dans DECISIONS (P1-T20d).
#[tokio::test]
async fn ac_p1_t20_language_choice_without_session() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let res = app.clone().oneshot(Request::get("/login").body(Body::empty())?).await?;
    let csrf = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let csrf = csrf.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let token = after.split('"').next().ok_or("jeton mal formé")?.to_owned();
    let visitor = Agent { cookies: csrf, token };
    let (code, headers, _) = send(&app, choose(&visitor, "en", &format!("{ORIGIN}/inbox"))?).await?;
    assert_eq!(code, StatusCode::OK);
    assert!(headers.get(header::SET_COOKIE).ok_or("cookie")?.to_str()?.starts_with("__Host-waqf-lang=en;"));
    let mut forged = choose(&visitor, "en", &format!("{ORIGIN}/inbox"))?;
    forged.headers_mut().remove("HX-CSRF");
    assert_eq!(send(&app, forged).await?.0, StatusCode::FORBIDDEN, "garde CSRF");
    Ok(())
}

fn save(who: &Agent, body: &str) -> R<Request<Body>> {
    Ok(Request::post("/preferences/notices")
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
        .header("HX-CSRF", &who.token)
        .header("HX-Request", "true")
        .body(Body::from(body.to_owned()))?)
}

async fn account(app: &Router, who: &Agent) -> R<String> {
    let req = Request::get("/passkeys")
        .header(header::COOKIE, &who.cookies)
        .header(header::ACCEPT_LANGUAGE, "fr")
        .body(Body::empty())?;
    let (status, _, html) = send(app, req).await?;
    assert_eq!(status, StatusCode::OK);
    Ok(html
        .split("aria-labelledby=\"account-notices\"")
        .nth(1)
        .ok_or("section")?
        .split("</section>")
        .next()
        .ok_or("fin")?
        .to_owned())
}

/// Les cases cochées de la section, dans l'ordre de la page.
fn checked(section: &str) -> Vec<&str> {
    section
        .split("name=\"notice\" value=\"")
        .skip(1)
        .filter_map(|rest| rest.split_once('"'))
        .filter_map(|(value, rest)| rest.split('>').next()?.contains("checked").then_some(value))
        .collect()
}

async fn muted(pool: &PgPool, email: &str) -> R<Vec<String>> {
    Ok(sqlx::query_scalar("SELECT muted_notices FROM agents WHERE email = $1").bind(email).fetch_one(pool).await?)
}

const EVERY: [&str; 4] =
    ["conversation_mentioned", "conversation_assigned", "conversation_reply_failed", "conversation_sla_warning"];

#[tokio::test]
async fn ac_p2_t12_agent_chooses_notice_emails() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    signed_in(&app, &pool, "b@example.org", "agent").await?;
    let section = account(&app, &agent).await?;
    assert_eq!(checked(&section), EVERY, "tout est coché par défaut");
    assert!(section.contains("hx-post=\"/preferences/notices\""));
    assert!(section.contains("ne se règlent pas"), "les alertes de sécurité sont dites non réglables : {section}");
    let body = "notice=conversation_mentioned&notice=conversation_reply_failed";
    let (status, _, said) = send(&app, save(&agent, body)?).await?;
    assert_eq!((status, said.contains("enregistré") || said.contains("saved")), (StatusCode::OK, true), "{said}");
    assert_eq!(muted(&pool, "a@example.org").await?, ["conversation_assigned", "conversation_sla_warning"]);
    assert!(muted(&pool, "b@example.org").await?.is_empty(), "les choix d'un autre ne bougent pas");
    let section = account(&app, &agent).await?;
    assert_eq!(checked(&section), ["conversation_mentioned", "conversation_reply_failed"]);
    // Plus aucune case : un formulaire vide.
    assert_eq!(send(&app, save(&agent, "")?).await?.0, StatusCode::OK);
    assert_eq!(muted(&pool, "a@example.org").await?, EVERY);
    // Tout recoché.
    let body = EVERY.map(|name| format!("notice={name}")).join("&");
    assert_eq!(send(&app, save(&agent, &body)?).await?.0, StatusCode::OK);
    assert!(muted(&pool, "a@example.org").await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_bad_choice_refused_and_csrf_required() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let too_many = ["notice=conversation_assigned"; 5].join("&");
    for body in ["notice=agent_login", "notice=x", "agent_id=1", "notice=conversation_assigned&agent_id=1", &too_many] {
        assert_eq!(send(&app, save(&agent, body)?).await?.0, StatusCode::BAD_REQUEST, "{body}");
    }
    let mut forged = save(&agent, "")?;
    forged.headers_mut().remove("HX-CSRF");
    assert_eq!(send(&app, forged).await?.0, StatusCode::FORBIDDEN);
    let mut unsigned = save(&agent, "")?;
    unsigned.headers_mut().remove(header::COOKIE);
    assert_ne!(send(&app, unsigned).await?.0, StatusCode::OK);
    assert!(muted(&pool, "a@example.org").await?.is_empty(), "rien n'a été écrit");
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_viewer_has_nothing_to_choose() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let section = account(&app, &viewer).await?;
    assert!(!section.contains("<input") && !section.contains("<form"), "{section}");
    assert!(section.contains("lecture seule"), "{section}");
    assert_eq!(send(&app, save(&viewer, "")?).await?.0, StatusCode::FORBIDDEN);
    assert!(muted(&pool, "v@example.org").await?.is_empty());
    Ok(())
}

fn set_availability(who: &Agent, body: &str) -> R<Request<Body>> {
    Ok(Request::post("/preferences/availability")
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
        .header("HX-CSRF", &who.token)
        .header("HX-Request", "true")
        .header("HX-Current-URL", format!("{ORIGIN}/c/WS-1000"))
        .body(Body::from(body.to_owned()))?)
}

async fn available(pool: &PgPool, email: &str) -> R<bool> {
    Ok(sqlx::query_scalar("SELECT available FROM agents WHERE email = $1").bind(email).fetch_one(pool).await?)
}

/// Les changements de présence au journal, du plus ancien au plus récent : (l'auteur est la cible, valeur).
async fn availability_journal(pool: &PgPool) -> R<Vec<(bool, String)>> {
    Ok(sqlx::query_as(
        "SELECT target = 'agent:' || actor_id::text, details->>'to' FROM audit.audit_log
         WHERE action = 'agent.availability' ORDER BY seq",
    )
    .fetch_all(pool)
    .await?)
}

/// P1-T13a : chacun se met en absence et en revient depuis le menu de son profil ; la bande le rappelle, le journal le
/// garde, et la présence d'un collègue ne bouge pas.
#[tokio::test]
async fn ac_p1_t13a_agent_goes_away_and_comes_back() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    signed_in(&app, &pool, "b@example.org", "agent").await?;
    let (_, _, html) = send(&app, page(&agent.cookies, "fr")?).await?;
    assert!(html.contains("name=\"value\" value=\"away\"") && !html.contains("class=\"rail-absent\""), "présent");
    let (code, headers, _) = send(&app, set_availability(&agent, "value=away")?).await?;
    assert_eq!((code, headers.get("hx-redirect").ok_or("retour")?.to_str()?), (StatusCode::OK, "/c/WS-1000"));
    assert_eq!((available(&pool, "a@example.org").await?, available(&pool, "b@example.org").await?), (false, true));
    // Sur les demandes comme sur les autres pages.
    let (_, _, html) = send(&app, page(&agent.cookies, "fr")?).await?;
    assert!(html.contains("name=\"value\" value=\"here\"") && html.contains("class=\"rail-absent\""), "en absence");
    let account = Request::get("/passkeys").header(header::COOKIE, &agent.cookies).body(Body::empty())?;
    assert!(send(&app, account).await?.2.contains("class=\"rail-absent\""));
    // Le même geste deux fois (double clic, second onglet) n'écrit qu'une ligne au journal.
    assert_eq!(send(&app, set_availability(&agent, "value=away")?).await?.0, StatusCode::OK);
    assert_eq!(send(&app, set_availability(&agent, "value=here")?).await?.0, StatusCode::OK);
    assert!(available(&pool, "a@example.org").await?);
    assert_eq!(availability_journal(&pool).await?, [(true, "away".to_owned()), (true, "here".to_owned())]);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t13a_bad_value_and_viewer_refused() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    for body in ["", "value=x", "value=away&value=here", "value=away&agent_id=1", "x=away"] {
        assert_eq!(send(&app, set_availability(&agent, body)?).await?.0, StatusCode::BAD_REQUEST, "{body}");
    }
    assert_eq!(send(&app, set_availability(&viewer, "value=away")?).await?.0, StatusCode::FORBIDDEN);
    let (_, _, html) = send(&app, page(&viewer.cookies, "fr")?).await?;
    assert!(!html.contains("/preferences/availability"), "rien à proposer à un lecteur");
    assert!(available(&pool, "a@example.org").await? && available(&pool, "v@example.org").await?);
    assert!(availability_journal(&pool).await?.is_empty());
    Ok(())
}

fn save_quiet(who: &Agent, body: &str) -> R<Request<Body>> {
    let mut req = save(who, body)?;
    *req.uri_mut() = "/preferences/schedule".parse()?;
    req.headers_mut().insert(header::ACCEPT_LANGUAGE, "fr".parse()?);
    Ok(req)
}

/// Heures calmes en base : début, fin, fuseau.
async fn quiet(pool: &PgPool, email: &str) -> R<Option<(String, String, String)>> {
    Ok(sqlx::query_as(
        "SELECT quiet_from::text, quiet_until::text, quiet_zone FROM agents WHERE email = $1 AND quiet_zone IS NOT NULL",
    )
    .bind(email)
    .fetch_optional(pool)
    .await?)
}

/// P2-T12f2 : chacun choisit ses heures calmes, éteintes par défaut, et les retire d'une case.
#[tokio::test]
async fn ac_p2_t12_agent_chooses_quiet_hours() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    signed_in(&app, &pool, "b@example.org", "agent").await?;
    let section = account(&app, &agent).await?;
    assert!(
        section.contains("name=\"quiet\" value=\"on\" aria-describedby=\"quiet-help\">"),
        "éteintes par défaut : {section}"
    );
    assert!(section.contains("name=\"from\" value=\"22:00\"") && section.contains("name=\"until\" value=\"07:00\""));
    assert!(!section.contains(" selected"), "aucun fuseau choisi à sa place");
    assert!(section.contains("<option value=\"America/New_York\">America/New York</option>"));
    let body = "quiet=on&from=21%3A30&until=06%3A15&zone=Africa%2FCasablanca";
    let (status, _, said) = send(&app, save_quiet(&agent, body)?).await?;
    assert_eq!((status, said.as_str()), (StatusCode::OK, "Horaires enregistrés."));
    let stored = ("21:30:00".to_owned(), "06:15:00".to_owned(), "Africa/Casablanca".to_owned());
    assert_eq!(quiet(&pool, "a@example.org").await?, Some(stored));
    assert_eq!(quiet(&pool, "b@example.org").await?, None, "celles d'un collègue ne bougent pas");
    let section = account(&app, &agent).await?;
    assert!(section.contains("name=\"quiet\" value=\"on\" aria-describedby=\"quiet-help\" checked>"));
    assert!(section.contains("name=\"from\" value=\"21:30\"") && section.contains("name=\"until\" value=\"06:15\""));
    assert!(section.contains("<option value=\"Africa/Casablanca\" selected>"));
    assert_eq!(section.matches(" selected").count(), 1);
    // Case décochée : le reste ne compte pas.
    let (status, _, said) = send(&app, save_quiet(&agent, "from=&until=x&zone=")?).await?;
    assert_eq!((status, said == "Horaires enregistrés."), (StatusCode::OK, true), "{said}");
    assert_eq!(quiet(&pool, "a@example.org").await?, None);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_bad_quiet_hours_refused_with_a_reason() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    for (body, reason) in [
        ("quiet=on&from=&until=07%3A00&zone=UTC", "une heure de début"),
        ("quiet=on&from=22%3A00&zone=UTC", "une heure de début"),
        ("quiet=on&from=07%3A00&until=07%3A00&zone=UTC", "16 heures au plus"),
        ("quiet=on&from=06%3A00&until=22%3A01&zone=UTC", "16 heures au plus"),
        ("quiet=on&from=22%3A00&until=07%3A00&zone=", "fuseau horaire"),
        ("quiet=on&from=22%3A00&until=07%3A00&zone=Europe%2FAtlantis", "fuseau horaire"),
        ("digest=on&digest_at=&zone=UTC", "l'heure du résumé"),
        ("digest=on&zone=UTC", "l'heure du résumé"),
        ("digest=on&digest_at=08%3A00&zone=", "fuseau horaire"),
        ("digest=on&digest_at=08%3A00&zone=Europe%2FAtlantis", "fuseau horaire"),
    ] {
        let (status, _, said) = send(&app, save_quiet(&agent, body)?).await?;
        assert_eq!((status, said.contains(reason)), (StatusCode::UNPROCESSABLE_ENTITY, true), "{body} : {said}");
    }
    for body in
        ["quiet=1", "digest=1", "agent_id=1", "from=22%3A00&from=22%3A00", "quiet=on&quiet=on", "digest=on&digest=on"]
    {
        assert_eq!(send(&app, save_quiet(&agent, body)?).await?.0, StatusCode::BAD_REQUEST, "{body}");
    }
    let mut forged = save_quiet(&agent, "")?;
    forged.headers_mut().remove("HX-CSRF");
    assert_eq!(send(&app, forged).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(quiet(&pool, "a@example.org").await?, None, "rien n'a été écrit");
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let night = "quiet=on&from=22%3A00&until=07%3A00&zone=UTC";
    assert_eq!(send(&app, save_quiet(&viewer, night)?).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(quiet(&pool, "v@example.org").await?, None);
    Ok(())
}

/// Résumé en base : heure, fuseau.
async fn digest(pool: &PgPool, email: &str) -> R<Option<(String, String)>> {
    let sql = "SELECT digest_at::text, digest_zone FROM agents WHERE email = $1 AND digest_zone IS NOT NULL";
    Ok(sqlx::query_as(sql).bind(email).fetch_optional(pool).await?)
}

/// P2-T12d : chacun choisit son résumé quotidien, éteint par défaut, avec ou sans heures calmes, dans un seul fuseau.
#[tokio::test]
async fn ac_p2_t12_agent_chooses_a_daily_digest() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    signed_in(&app, &pool, "b@example.org", "agent").await?;
    let section = account(&app, &agent).await?;
    assert!(
        section.contains("name=\"digest\" value=\"on\" aria-describedby=\"digest-help\">"),
        "éteint par défaut : {section}"
    );
    assert!(section.contains("name=\"digest_at\" value=\"08:00\""));
    let body = "from=22%3A00&until=07%3A00&digest=on&digest_at=17%3A45&zone=Asia%2FKolkata";
    let (status, _, said) = send(&app, save_quiet(&agent, body)?).await?;
    assert_eq!((status, said.as_str()), (StatusCode::OK, "Horaires enregistrés."));
    assert_eq!(digest(&pool, "a@example.org").await?, Some(("17:45:00".to_owned(), "Asia/Kolkata".to_owned())));
    assert_eq!(quiet(&pool, "a@example.org").await?, None, "case décochée : pas d'heures calmes");
    assert_eq!(digest(&pool, "b@example.org").await?, None, "celui d'un collègue ne bouge pas");
    let section = account(&app, &agent).await?;
    assert!(
        section.contains("name=\"digest\" value=\"on\" aria-describedby=\"digest-help\" checked>")
            && section.contains("name=\"quiet\" value=\"on\" aria-describedby=\"quiet-help\">")
    );
    assert!(section.contains("name=\"digest_at\" value=\"17:45\""));
    assert!(section.contains("<option value=\"Asia/Kolkata\" selected>"));
    assert_eq!(send(&app, save_quiet(&agent, "from=&until=&digest_at=&zone=")?).await?.0, StatusCode::OK);
    assert_eq!(digest(&pool, "a@example.org").await?, None);
    Ok(())
}
