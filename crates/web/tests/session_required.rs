//! P2-T21 : une seule garde de session (`web::session::Signed`). Toute route refuse une requête sans session, sauf une
//! liste publique écrite ici ; le refus ramène à la page demandée, ou change la page entière pour un geste htmx.

use std::collections::BTreeSet;
use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use domain::{AgentId, Timestamp};
use sqlx::PgPool;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;

/// Routes servies sans session, et rien d'autre. En ajouter une se décide (SECURITY §3), une par une.
const PUBLIC: [&str; 40] = [
    "GET /",
    // Démonstration du site d'essai (P5-T4d) : 404 sans le bot d'exemple, comme ici.
    "GET /demo",
    "GET /healthz",
    "GET /invitation/{token}",
    "GET /login",
    // L'outil installé sur un téléphone (P2-T12c) : ne dépendent que de la langue.
    "GET /manifest.webmanifest",
    "GET /offline",
    "GET /sw.js",
    // Centre d'aide public (P4-T2a) : 404 tant que `help_center = "off"`, comme ici.
    "GET /media/{id}",
    // Logo de l'organisation (P2-T35b) : le seul en service ; 404 sans logo, comme ici.
    "GET /logo/{version}",
    // Politique de confidentialité (P2-T34) : 404 tant que l'association n'est pas remplie.
    "GET /privacy/{lang}",
    "GET /readyz",
    // Toujours servi ; il interdit tout tant que le centre d'aide n'est pas `public` (P4-T2b).
    "GET /robots.txt",
    "GET /sitemap.xml",
    "GET /static/{file}",
    "GET /tasksz",
    // Formulaire de contact public (P3-T1d) : 404 sans réglage, comme ici ; ni cookie ni session n'y sont lus.
    // Parcours du bot (P5-T4) : 404 avec le formulaire éteint, comme ici.
    "GET /w/v1/bot",
    "GET /w/v1/challenge",
    "GET /w/v1/form",
    "GET /w/v1/home",
    "GET /w/v1/button.js",
    "GET /w/v1/track/{token}",
    // Chiffres anonymes du bot (P5-T8a).
    "POST /w/v1/bot/events",
    "POST /w/v1/conversations",
    "POST /w/v1/entries",
    "POST /w/v1/track/{token}",
    "GET /{lang}",
    "GET /{lang}/{collection}",
    "GET /{lang}/{collection}/{slug}",
    // Remerciement après un avis (P4-T2c).
    "GET /{lang}/{collection}/{slug}/avis",
    "GET /{lang}/search",
    "POST /invitation/{token}/options",
    "POST /invitation/{token}/passkey",
    "POST /login/finish",
    "POST /login/options",
    // Avis sur un article (P4-T2c) : ni cookie ni session.
    "POST /{lang}/{collection}/{slug}/avis",
    "POST /login/recovery",
    "POST /logout",
    "POST /ping",
    "POST /preferences/language",
];

/// Routes ouvertes à une session « recovery » (code de récupération) : l'ajout d'une passkey, rien d'autre.
const RECOVERY: [&str; 3] = ["GET /passkeys/new", "POST /passkeys/new/options", "POST /passkeys/new/passkey"];

/// Routes que seule la page appelle d'elle-même : leur refus ne change pas la page.
const BACKGROUND: [&str; 5] = [
    "GET /events",
    "GET /admin/organisation/logo/{id}",
    "GET /kb/images/{id}",
    "POST /bot/presence",
    "POST /c/{number}/presence",
];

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

/// Les routes du routeur, lues dans `src/lib.rs` comme pour le CSRF : « MÉTHODE /chemin », gabarit compris.
fn routes() -> R<BTreeSet<String>> {
    let source = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs"))?;
    let built = source.split_once("Ok(Router::new()").ok_or("routeur")?.1.split("\n}").next().ok_or("fin")?;
    for mounted in [".merge(", ".nest(", ".nest_service(", ".route_service(", ".fallback_service("] {
        assert!(!built.contains(mounted), "{mounted} : routes que ce test ne lit pas");
    }
    let mut found = BTreeSet::new();
    for route in built.split(".route(").skip(1) {
        let path = route.trim_start().strip_prefix('"').and_then(|r| r.split('"').next()).ok_or("chemin")?;
        let methods: Vec<&str> = [("get(", "GET"), ("post(", "POST"), (".options(", "OPTIONS")]
            .into_iter()
            .filter(|(c, _)| route.contains(c))
            .map(|m| m.1)
            .collect();
        assert!(!methods.is_empty(), "méthode non lue : {path}");
        for other in ["put(", "delete(", "patch(", "any(", "on(", "head(", "trace(", "connect("] {
            // Avec sa parenthèse : un gestionnaire nommé `login::options` n'est pas une méthode.
            assert!(!route.contains(other), "{other} sur {path} : à lire aussi par ce test");
        }
        found.extend(methods.into_iter().map(|method| format!("{method} {path}")));
    }
    assert!(found.len() >= 60, "routes introuvables : {found:?}");
    Ok(found)
}

struct Browser {
    app: Router,
    cookies: String,
    csrf: String,
}

impl Browser {
    /// Un navigateur avec son jeton CSRF, et le cookie de session donné s'il y en a un.
    async fn open(app: &Router, session: Option<&str>) -> R<Self> {
        let session = session.map(|token| format!("; __Host-sid={token}")).unwrap_or_default();
        let res = app.clone().oneshot(Request::get("/login").body(Body::empty())?).await?;
        let nonce = res.headers().get(header::SET_COOKIE).ok_or("cookie")?.to_str()?;
        let cookies = format!("{}{session}", nonce.split(';').next().ok_or("cookie")?);
        let page = Request::get("/login").header(header::COOKIE, &cookies).body(Body::empty())?;
        let body = to_bytes(app.clone().oneshot(page).await?.into_body(), 1 << 20).await?;
        let html = String::from_utf8(body.to_vec())?;
        let csrf = html.split(r#"name="csrf-token" content=""#).nth(1).and_then(|t| t.split('"').next());
        Ok(Self { app: app.clone(), csrf: csrf.ok_or("jeton")?.to_owned(), cookies })
    }

    async fn send(&self, method: &str, uri: &str, extra: &[(&str, &str)]) -> R<(StatusCode, HeaderMap, String)> {
        let mut req = Request::builder()
            .method(method.parse::<Method>()?)
            .uri(uri)
            .header(header::COOKIE, &self.cookies)
            .header("HX-CSRF", &self.csrf)
            .header(header::ORIGIN, ORIGIN);
        for (name, value) in extra {
            req = req.header(*name, *value);
        }
        let (parts, body) = self.app.clone().oneshot(req.body(Body::empty())?).await?.into_parts();
        let body = if parts.status.is_success() { Vec::new() } else { to_bytes(body, 1 << 20).await?.to_vec() };
        Ok((parts.status, parts.headers, String::from_utf8(body)?))
    }

    /// La requête est-elle refusée faute de session ? Vérifie la forme du refus, ordinaire puis htmx.
    async fn refused(&self, route: &str) -> R<bool> {
        let (method, path) = route.split_once(' ').ok_or("route")?;
        // Valeurs bien formées : la réponse vient de la garde de session, pas d'un chemin illisible.
        let uri = path
            .split('/')
            .map(|part| match part {
                "{number}" => "WS-1",
                part if part.starts_with('{') => "00000000-0000-0000-0000-000000000000",
                part => part,
            })
            .collect::<Vec<_>>()
            .join("/");
        let text = |headers: &HeaderMap, name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
        let (status, headers, body) = self.send(method, &uri, &[]).await?;
        let to_login = text(&headers, "location").is_some_and(|to| to.starts_with("/login?next="));
        let plain = status == StatusCode::UNAUTHORIZED && body.is_empty();
        let refused = match method {
            "GET" if !BACKGROUND.contains(&route) => status == StatusCode::SEE_OTHER && to_login,
            _ => plain,
        };
        let htmx = [("HX-Request", "true"), ("HX-Current-URL", "https://support.example.org/inbox?view=mine")];
        let (status, headers, body) = self.send(method, &uri, &htmx).await?;
        let expected = (!BACKGROUND.contains(&route)).then(|| "/login?next=%2Finbox%3Fview%3Dmine".to_owned());
        let whole_page =
            status == StatusCode::UNAUTHORIZED && body.is_empty() && text(&headers, "hx-redirect") == expected;
        assert_eq!(refused, whole_page, "{route} : une seule règle pour les deux formes ({status})");
        Ok(refused)
    }
}

/// Session ouverte par un code de récupération, telle que la base la garde.
async fn recovery_session(pool: &PgPool) -> R<String> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'Aïcha', 'owner') RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    store::sessions::create(&mut tx, &hash, AgentId::parse(&id)?, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    sqlx::query("UPDATE sessions SET kind = 'recovery', expires_at = created_at + interval '15 minutes'")
        .execute(pool)
        .await?;
    Ok(token.as_str().to_owned())
}

/// Sans session, ou avec une session « recovery », chaque route découverte refuse ; les exceptions sont exactement les
/// listes ci-dessus (une route retirée, ou devenue protégée, doit en sortir).
#[tokio::test]
async fn ac_p2_t21_public_routes_declared() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let recovery = recovery_session(&pool).await?;
    let routes = routes()?;
    let public: BTreeSet<String> = PUBLIC.map(str::to_owned).into();
    let and_recovery: BTreeSet<String> = public.iter().cloned().chain(RECOVERY.map(str::to_owned)).collect();
    for (session, open) in [(None, &public), (Some("inconnu"), &public), (Some(recovery.as_str()), &and_recovery)] {
        let browser = Browser::open(&app, session).await?;
        let mut served = BTreeSet::new();
        // La déconnexion en dernier : elle ferme la session essayée.
        let (last, others): (Vec<_>, Vec<_>) = routes.iter().partition(|route| *route == "POST /logout");
        for route in others.into_iter().chain(last) {
            if !browser.refused(route).await? {
                served.insert(route.clone());
            }
        }
        assert_eq!(&served, open, "routes servies avec la session {:?}", session.map(|_| "donnée"));
    }
    Ok(())
}

/// Page ouverte sans session : la connexion y ramène, avec ses paramètres, par un chemin de l'application seulement.
#[tokio::test]
async fn ac_p2_t21_login_brings_back_to_the_page() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let browser = Browser::open(&app(&pool)?, None).await?;
    let location = async |uri: &str, extra: &[(&str, &str)]| -> R<(u16, String)> {
        let (status, headers, _) = browser.send("GET", uri, extra).await?;
        let to = headers.get("location").or(headers.get("hx-redirect")).map(|v| v.to_str()).transpose()?;
        assert_eq!(headers.get(header::CACHE_CONTROL).map(|v| v.as_bytes()), Some(&b"no-store"[..]), "{uri}");
        Ok((status.as_u16(), to.unwrap_or_default().to_owned()))
    };
    let back = "/login?next=%2Fc%2FWS-7%3Fview%3Dopen%26tag%3Da".to_owned();
    assert_eq!(location("/c/WS-7?view=open&tag=a", &[]).await?, (303, back.clone()));
    assert_eq!(location("/c/WS-7?view=open&tag=a", &[("Sec-Fetch-Dest", "document")]).await?, (303, back.clone()));
    // Outil installé (P2-T12c) : le service worker refait la demande de la page, et sa copie perd sa destination, pas son mode.
    let relayed = [("Sec-Fetch-Dest", "empty"), ("Sec-Fetch-Mode", "navigate")];
    assert_eq!(location("/c/WS-7?view=open&tag=a", &relayed).await?, (303, back.clone()));
    let long = format!("/search?q={}", "a".repeat(domain::limits::LOGIN_NEXT_MAX_BYTES));
    assert_eq!(location(&long, &[]).await?, (303, "/login".to_owned()), "adresse trop longue : l'accueil");

    // Un script, un cadre ou une image ne suit pas la connexion.
    for dest in ["empty", "iframe", "image", "eventsource"] {
        assert_eq!(location("/c/WS-7", &[("Sec-Fetch-Dest", dest)]).await?, (401, String::new()), "{dest}");
    }
    for (dest, mode) in [("iframe", "navigate"), ("empty", "cors")] {
        let headers = [("Sec-Fetch-Dest", dest), ("Sec-Fetch-Mode", mode)];
        assert_eq!(location("/c/WS-7", &headers).await?, (401, String::new()), "{dest} {mode}");
    }

    // Geste htmx : on revient à la page où était l'agent, jamais ailleurs.
    let gesture =
        async |current: &str| location("/c/WS-7/files", &[("HX-Request", "true"), ("HX-Current-URL", current)]).await;
    assert_eq!(gesture("https://support.example.org/c/WS-7?view=open&tag=a").await?, (401, back));
    for foreign in ["https://support.example.org//evil.example/x", "javascript:alert(1)", "nimporte", ""] {
        assert_eq!(gesture(foreign).await?, (401, "/login".to_owned()), "{foreign}");
    }
    let background = [("HX-Request", "true"), ("X-Waqf-Background", "1")];
    assert_eq!(location("/inbox", &background).await?, (401, String::new()), "relecture de fond : la page reste");
    Ok(())
}
