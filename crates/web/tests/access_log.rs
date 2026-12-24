//! P2-T19 : une seule ligne de journal par requête, faite de champs fixes. Aucun champ ne recopie un texte choisi par
//! le client (URL réelle, méthode inventée, en-tête) : la ligne ne peut donc porter ni adresse, ni jeton, ni contenu.

use std::collections::BTreeMap;
use std::error::Error;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use tower::ServiceExt;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};
use web::client_ip::ClientIpSource;
use web::{CsrfKey, HelpCenter, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;
type Line = BTreeMap<String, String>;

const ORIGIN: &str = "https://support.example.org";

/// Abonné minimal : garde, pour chaque événement, son niveau, le nom et la valeur de chacun de ses champs ; et pour
/// chaque span, son nom et ses champs (le journal de production recopie le span courant dans chaque ligne).
#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<Line>>>, Arc<Mutex<Vec<Line>>>);

struct Fields<'a>(&'a mut Line);

impl Visit for Fields<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.insert(field.name().to_owned(), format!("{value:?}"));
    }
}

impl Subscriber for Capture {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, span: &Attributes<'_>) -> Id {
        let mut line = Line::from([("span".to_owned(), span.metadata().name().to_owned())]);
        span.record(&mut Fields(&mut line));
        if let Ok(mut spans) = self.1.lock() {
            spans.push(line);
        }
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        let mut line = Line::from([("level".to_owned(), event.metadata().level().to_string())]);
        event.record(&mut Fields(&mut line));
        // Comme le journal de production : chaque requête SQL finie est signalée à la ligne de la requête web.
        if event.metadata().target() == "sqlx::query" {
            let seconds = line.get("elapsed_secs").and_then(|secs| secs.parse::<f64>().ok());
            store::tally::note_query(
                seconds.and_then(|secs| Duration::try_from_secs_f64(secs).ok()).unwrap_or_default(),
            );
        }
        if let Ok(mut lines) = self.0.lock() {
            lines.push(line);
        }
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

fn app() -> R<Router> {
    app_with(HelpCenter::Off)
}

fn app_with(help: HelpCenter) -> R<Router> {
    let options = sqlx::postgres::PgPoolOptions::new().acquire_timeout(std::time::Duration::from_millis(50));
    app_on(options.connect_lazy("postgres://inutilisee@127.0.0.1:1/aucune")?, help)
}

fn app_on(pool: sqlx::PgPool, help: HelpCenter) -> R<Router> {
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
    Ok(web::router_with_help(settings, pool, Arc::new(web::SystemClock), help)?)
}

/// Joue une requête et rend son statut avec les lignes « requete » qu'elle a écrites.
async fn lines_of(capture: &Capture, method: &str, uri: &str) -> R<(StatusCode, Vec<Line>)> {
    for kept in [&capture.0, &capture.1] {
        if let Ok(mut lines) = kept.lock() {
            lines.clear();
        }
    }
    let request = Request::builder().method(Method::from_bytes(method.as_bytes())?).uri(uri).body(Body::empty())?;
    let status = app()?.oneshot(request).await?.status();
    let lines = capture.0.lock().map_err(|_| "verrou")?.clone();
    Ok((status, lines.into_iter().filter(|l| l.get("message").is_some_and(|m| m == "requete")).collect()))
}

fn fixed(line: &Line) -> Vec<(&str, &str)> {
    line.iter().filter(|(k, _)| k.as_str() != "duration_ms").map(|(k, v)| (k.as_str(), v.as_str())).collect()
}

#[tokio::test]
async fn ac_p2_t19_one_line_per_request_with_fixed_fields_only() -> R<()> {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());

    let (status, lines) = lines_of(&capture, "GET", "/healthz").await?;
    let [line] = lines.as_slice() else { return Err(format!("une ligne attendue, {} reçues", lines.len()).into()) };
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        fixed(line),
        [
            ("db_ms", "0"),
            ("level", "INFO"),
            ("message", "requete"),
            ("method", "\"GET\""),
            ("outcome", "\"ok\""),
            ("queries", "0"),
            ("role", "\"aucun\""),
            ("route", "\"/healthz\""),
            ("status", "200")
        ]
    );
    let duration: u64 = line.get("duration_ms").ok_or("durée absente")?.parse()?;
    assert!(duration < 60_000, "durée en millisecondes");

    // Le gabarit de route, jamais l'URL réelle ; une redirection, un refus et une panne ont chacun leur issue.
    let (status, lines) = lines_of(&capture, "GET", "/c/WS-12?jeton=secret-abc").await?;
    let [line] = lines.as_slice() else { return Err("une ligne attendue".into()) };
    assert_eq!(line.get("route").map(String::as_str), Some("\"/c/{number}\""));
    assert_eq!(line.get("status"), Some(&status.as_u16().to_string()));
    let (status, lines) = lines_of(&capture, "GET", "/").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(lines.len(), 1);
    // Le lien de suivi d'une demande est un secret (P3-T3).
    for method in ["GET", "POST"] {
        let (_, lines) = lines_of(&capture, method, "/w/v1/track/01010101010101010101010101010101?sent").await?;
        let [line] = lines.as_slice() else { return Err("une ligne attendue".into()) };
        assert_eq!(line.get("route").map(String::as_str), Some("\"/w/v1/track/{token}\""));
        assert!(!format!("{line:?}").contains("0101"), "{line:?}");
    }
    let (status, lines) = lines_of(&capture, "POST", "/logout").await?;
    let [line] = lines.as_slice() else { return Err("une ligne attendue".into()) };
    assert_eq!(status, StatusCode::FORBIDDEN, "sans jeton CSRF");
    assert_eq!(
        (line.get("outcome").map(String::as_str), line.get("status").map(String::as_str)),
        (Some("\"client_error\""), Some("403"))
    );
    let (status, lines) = lines_of(&capture, "GET", "/readyz").await?;
    let [line] = lines.as_slice() else { return Err("une ligne attendue".into()) };
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "base injoignable");
    assert_eq!(line.get("outcome").map(String::as_str), Some("\"server_error\""));
    assert_eq!(line.get("level").map(String::as_str), Some("ERROR"), "une panne se voit même à log_level = error");

    // Rien de ce que le client choisit n'entre dans la ligne : chemin inconnu, paramètres, méthode inventée.
    let (status, lines) = lines_of(&capture, "FOUILLE-secret.abc", "/zzz/a@example.org/b/c?token=secret-abc").await?;
    let [line] = lines.as_slice() else { return Err("une ligne attendue".into()) };
    assert_eq!(status, StatusCode::FORBIDDEN, "méthode qui écrit, sans jeton CSRF");
    assert_eq!(
        fixed(line),
        [
            ("db_ms", "0"),
            ("level", "INFO"),
            ("message", "requete"),
            ("method", "\"AUTRE\""),
            ("outcome", "\"client_error\""),
            ("queries", "0"),
            ("role", "\"aucun\""),
            ("route", "\"(aucune)\""),
            ("status", "403")
        ]
    );
    // Le span du traitement, recopié dans chaque ligne écrite par un écran : mêmes mots fixes, rien du client.
    let spans = capture.1.lock().map_err(|_| "verrou")?.clone();
    let http: Vec<&Line> = spans.iter().filter(|s| s.get("span").is_some_and(|n| n == "http")).collect();
    let [span] = http.as_slice() else { return Err(format!("un span http attendu, {} reçus", http.len()).into()) };
    assert_eq!(
        span.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect::<Vec<_>>(),
        [("method", "\"AUTRE\""), ("route", "\"(aucune)\""), ("span", "http")]
    );
    for method in ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"] {
        let (_, lines) = lines_of(&capture, method, "/zzz").await?;
        let [line] = lines.as_slice() else { return Err("une ligne attendue".into()) };
        assert_eq!(line.get("method"), Some(&format!("{method:?}")));
    }
    Ok(())
}

/// Une redirection a son issue propre (ni succès ni erreur).
#[tokio::test]
async fn ac_p2_t19_redirect_has_its_own_outcome() -> R<()> {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());
    let (status, lines) = lines_of(&capture, "GET", "/inbox").await?;
    let [line] = lines.as_slice() else { return Err("une ligne attendue".into()) };
    assert!(status.is_redirection(), "sans session : renvoi vers la connexion ({status})");
    assert_eq!(line.get("outcome").map(String::as_str), Some("\"redirect\""));
    Ok(())
}

/// Une requête abandonnée avant sa réponse (client parti) écrit quand même sa ligne, avec une issue à part.
#[tokio::test]
async fn ac_p2_t19_abandoned_request_still_writes_its_line() -> R<()> {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());
    // `/readyz` attend la base : au premier tour, la connexion n'est pas encore refusée. La requête est lâchée là.
    let request = Request::get("/readyz").body(Body::empty())?;
    {
        let mut call = std::pin::pin!(app()?.oneshot(request));
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(call.as_mut().poll(&mut context).is_pending(), "la requête devait être en cours");
    }
    let lines = capture.0.lock().map_err(|_| "verrou")?.clone();
    let lines: Vec<&Line> = lines.iter().filter(|l| l.get("message").is_some_and(|m| m == "requete")).collect();
    let [line] = lines.as_slice() else { return Err(format!("une ligne attendue, {} reçues", lines.len()).into()) };
    assert_eq!(
        fixed(line),
        [
            ("db_ms", "0"),
            ("level", "INFO"),
            ("message", "requete"),
            ("method", "\"GET\""),
            ("outcome", "\"abandoned\""),
            ("queries", "0"),
            ("role", "\"aucun\""),
            ("route", "\"/readyz\""),
            ("status", "0")
        ]
    );
    Ok(())
}

/// L'interface sur une base jetable, avec un agent `viewer` connecté : la base (à garder), l'interface, le cookie de
/// session et l'identifiant de l'agent.
async fn signed_in() -> R<(testkit::db::TestDb, Router, String, String)> {
    let (pool, db) = testkit::db::fresh().await?;
    let now = domain::timestamp::Timestamp::from_unix_micros(1_796_000_000_000_000)?;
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
    let app = web::router(settings, pool.clone(), Arc::new(testkit::FakeClock::new(now)))?;
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('v@example.org', 'Aïcha', 'viewer') RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let (token, hash) = web::session::new_session_token()?;
    let mut tx = pool.begin().await?;
    store::sessions::create(&mut tx, &hash, domain::AgentId::parse(&id)?, now).await?;
    tx.commit().await?;
    Ok((db, app, format!("__Host-sid={}", token.as_str()), id))
}

/// T19c : la ligne nomme le rôle de l'agent connecté et le travail fait en base pour cette requête (nombre de
/// requêtes SQL, temps passé). Sans session, le rôle est `aucun`. Ni l'agent ni le texte des requêtes n'y entrent.
#[tokio::test]
async fn ac_p2_t19_request_line_names_the_role_and_the_database_work() -> R<()> {
    let (_db, app, cookie, id) = signed_in().await?;
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());
    let request = Request::get("/inbox").header("cookie", cookie).body(Body::empty())?;
    assert_eq!(app.clone().oneshot(request).await?.status(), StatusCode::OK);
    assert_eq!(app.oneshot(Request::get("/inbox").body(Body::empty())?).await?.status(), StatusCode::SEE_OTHER);
    let lines = capture.0.lock().map_err(|_| "verrou")?.clone();
    let lines: Vec<&Line> = lines.iter().filter(|l| l.get("message").is_some_and(|m| m == "requete")).collect();
    let [signed, anonymous] = lines.as_slice() else { return Err("deux lignes attendues".into()) };
    assert_eq!(signed.get("role").map(String::as_str), Some("\"viewer\""));
    let queries: u32 = signed.get("queries").ok_or("nombre de requêtes absent")?.parse()?;
    assert!((2..200).contains(&queries), "session lue puis liste : {queries} requêtes");
    let db_ms: u64 = signed.get("db_ms").ok_or("temps en base absent")?.parse()?;
    let total: u64 = signed.get("duration_ms").ok_or("durée absente")?.parse()?;
    assert!(db_ms <= total, "le temps en base fait partie de la durée");
    assert_eq!(anonymous.get("role").map(String::as_str), Some("\"aucun\""));
    assert_eq!(anonymous.get("queries").map(String::as_str), Some("0"), "pas de cookie : la base n'est pas lue");
    let text = format!("{signed:?}");
    assert!(!text.contains(&id) && !text.contains("SELECT") && !text.contains("example.org"), "{text}");
    Ok(())
}

/// Une longue connexion (le flux `/events`) écrit sa seule ligne à son ouverture : rien tant qu'elle dure, rien à sa
/// fermeture par le client. Sa durée est celle de l'ouverture, pas celle du flux.
#[tokio::test]
async fn ac_p2_t19_long_stream_writes_one_line_when_it_opens() -> R<()> {
    let (_db, app, cookie, _) = signed_in().await?;
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());
    let written = || -> R<Vec<Line>> {
        let lines = capture.0.lock().map_err(|_| "verrou")?.clone();
        Ok(lines.into_iter().filter(|l| l.get("message").is_some_and(|m| m == "requete")).collect())
    };
    let request = Request::get("/events").header("cookie", cookie).body(Body::empty())?;
    let response = app.oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let opened = written()?;
    let [line] = opened.as_slice() else { return Err(format!("une ligne attendue : {opened:?}").into()) };
    assert_eq!(line.get("route").map(String::as_str), Some("\"/events\""));
    assert_eq!(line.get("outcome").map(String::as_str), Some("\"ok\""));
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(response);
    assert_eq!(written()?, opened, "ni pendant le flux, ni à sa fermeture");
    Ok(())
}

/// P4-T2a : une attaque qui remplit la table de limitation n'écrit qu'un avertissement par fenêtre.
#[test]
fn ac_p4_t2_full_table_warned_once_per_window() -> R<()> {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());
    let warnings = || capture.0.lock().map(|lines| lines.len()).map_err(|_| "verrou");
    let limiter = web::rate_limit::RateLimiter::login();
    let start = domain::Timestamp::from_unix_micros(1_798_000_000_000_000)?;
    let full = u16::try_from(domain::limits::RATE_LIMIT_ENTRIES_MAX)?;
    let flood = |at: domain::Timestamp| {
        for n in 0..full + 20 {
            let mut key = [0_u8; 32];
            key[..2].copy_from_slice(&n.to_be_bytes());
            limiter.hit(domain::audit::IpHash::from_bytes(key), at);
        }
    };
    flood(start);
    assert_eq!(warnings()?, 1);
    let window = i64::try_from(domain::limits::LOGIN_ATTEMPT_WINDOW.as_micros())?;
    flood(domain::Timestamp::from_unix_micros(start.as_unix_micros() + window)?);
    assert_eq!(warnings()?, 2, "fenêtre suivante");
    Ok(())
}

/// P4-T2b : ce que le public cherche n'est écrit dans aucune ligne ni aucun span : recherche réussie, trop longue, ou base
/// injoignable. Ses requêtes SQL, faites dans une tâche à part, comptent quand même dans la ligne.
#[tokio::test]
async fn ac_p4_t2b_searched_words_never_logged() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::raw_sql(
        "INSERT INTO agents (id, email, display_name, role) VALUES ('0190a8f0-0000-7000-8000-00000000000b', 'z@example.org', 'Z', 'agent');
         INSERT INTO kb_collections (slug, titles) VALUES ('ecran', '{\"fr\":\"E\"}');
         INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, author_id, updated_at)
           SELECT '0190a8f0-0000-7000-8000-0000000000f1', id, '0190a8f0-0000-7000-8000-0000000000f1', 'fr', 'veille', 'Un motcache',
                  'x', '0190a8f0-0000-7000-8000-00000000000b', now() FROM kb_collections;
         INSERT INTO article_versions (article_id, number, title, body_md, author_id, created_at)
           SELECT id, 1, title, body_md, author_id, now() FROM articles;
         UPDATE articles SET status = 'published', live_version = 1;",
    )
    .execute(&pool)
    .await?;
    let (up, down) = (app_on(pool, HelpCenter::Public)?, app_with(HelpCenter::Public)?);
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());
    let long = "motcache".repeat(50);
    for (app, typed, status, shown) in [
        (&up, "motcache", StatusCode::OK, "/fr/ecran/veille"),
        (&up, long.as_str(), StatusCode::OK, "100 caractères au plus"),
        (&down, "motcache", StatusCode::SERVICE_UNAVAILABLE, ""),
    ] {
        if let (Ok(mut lines), Ok(mut spans)) = (capture.0.lock(), capture.1.lock()) {
            lines.clear();
            spans.clear();
        }
        let request = Request::get(format!("/fr/search?q={typed}")).header("x-waqf-client-ip", "192.0.2.1");
        let reply = app.clone().oneshot(request.body(Body::empty())?).await?;
        assert_eq!(reply.status(), status);
        let body = axum::body::to_bytes(reply.into_body(), 1 << 20).await?;
        assert!(std::str::from_utf8(&body)?.contains(shown), "{shown}");
        let (lines, spans) = (capture.0.lock().map_err(|_| "verrou")?, capture.1.lock().map_err(|_| "verrou")?);
        let line = lines.iter().find(|line| line.get("route").is_some_and(|route| route == "\"/{lang}/search\""));
        let queries: u32 = line.and_then(|line| line.get("queries")).ok_or("ligne")?.parse()?;
        assert_eq!(queries > 0, status == StatusCode::OK, "{queries}");
        assert!(!format!("{lines:?}{spans:?}").contains("motcache"), "{lines:?}{spans:?}");
    }
    Ok(())
}

/// P4-T2c : le commentaire d'un avis n'est écrit dans aucune ligne ni aucun span : rangé, refusé (400, 403) ou base
/// injoignable.
#[tokio::test]
async fn ac_p4_t2c_comment_never_logged() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::raw_sql(
        "INSERT INTO agents (id, email, display_name, role) VALUES ('0190a8f0-0000-7000-8000-00000000000b', 'z@example.org', 'Z', 'agent');
         INSERT INTO kb_collections (slug, titles) VALUES ('ecran', '{\"fr\":\"E\"}');
         INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, author_id, updated_at)
           SELECT '0190a8f0-0000-7000-8000-0000000000f1', id, '0190a8f0-0000-7000-8000-0000000000f1', 'fr', 'veille', 'T',
                  'x', '0190a8f0-0000-7000-8000-00000000000b', now() FROM kb_collections;
         INSERT INTO article_versions (article_id, number, title, body_md, author_id, created_at)
           SELECT id, 1, title, body_md, author_id, now() FROM articles;
         UPDATE articles SET status = 'published', live_version = 1;",
    )
    .execute(&pool)
    .await?;
    let (up, down) = (app_on(pool, HelpCenter::Public)?, app_with(HelpCenter::Public)?);
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());
    for (app, origin, answer, status) in [
        (&up, ORIGIN, "oui", StatusCode::SEE_OTHER),
        (&up, ORIGIN, "motcache", StatusCode::BAD_REQUEST),
        (&up, "https://evil.example.org", "oui", StatusCode::FORBIDDEN),
        (&down, ORIGIN, "oui", StatusCode::SERVICE_UNAVAILABLE),
    ] {
        if let (Ok(mut lines), Ok(mut spans)) = (capture.0.lock(), capture.1.lock()) {
            lines.clear();
            spans.clear();
        }
        let request =
            Request::post("/fr/ecran/veille/avis").header("x-waqf-client-ip", "192.0.2.1").header("origin", origin);
        let body = Body::from(format!("utile={answer}&commentaire=motcache"));
        assert_eq!(app.clone().oneshot(request.body(body)?).await?.status(), status);
        let (lines, spans) = (capture.0.lock().map_err(|_| "verrou")?, capture.1.lock().map_err(|_| "verrou")?);
        assert!(!lines.is_empty());
        assert!(!format!("{lines:?}{spans:?}").contains("motcache"), "{lines:?}{spans:?}");
    }
    Ok(())
}
