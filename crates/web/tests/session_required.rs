//! P2-T21 : une seule garde de session (`web::session::Signed`). Toute route refuse une requête sans session, sauf une
//! liste publique écrite ici, et chaque route privée ne s'ouvre qu'à partir du rôle écrit ici ; le refus ramène à la page demandée, ou change la page entière pour un geste htmx.

use std::collections::{BTreeMap, BTreeSet};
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
const BACKGROUND: [&str; 6] = [
    "GET /events",
    "GET /arrivals",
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
        self.send_body(method, uri, extra, "").await
    }

    async fn send_body(
        &self,
        method: &str,
        uri: &str,
        extra: &[(&str, &str)],
        body: &str,
    ) -> R<(StatusCode, HeaderMap, String)> {
        let mut req = Request::builder()
            .method(method.parse::<Method>()?)
            .uri(uri)
            .header(header::COOKIE, &self.cookies)
            .header("HX-CSRF", &self.csrf)
            .header(header::ORIGIN, ORIGIN);
        for (name, value) in extra {
            req = req.header(*name, *value);
        }
        let (parts, body) = self.app.clone().oneshot(req.body(Body::from(body.to_owned()))?).await?.into_parts();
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

/// Le rôle le plus bas qui ouvre chaque route privée, sous le tableau des droits le plus strict (`testkit::db::fresh`). Une route
/// neuve se range ici, ou dans `UNSEEN` : une à une, comme `PUBLIC`.
const VIEWER: [&str; 21] = [
    "GET /bot",
    "GET /bot/figures",
    "GET /c/{number}",
    "GET /c/{number}/history",
    "GET /c/{number}/m/{message}/html",
    "GET /events",
    "GET /inbox",
    "GET /passkeys",
    "GET /passkeys/new",
    "GET /recovery-codes",
    "GET /reports",
    "GET /reports/csv",
    "GET /search",
    "POST /c/{number}/presence",
    "POST /parole",
    "POST /passkeys/new/options",
    "POST /passkeys/new/passkey",
    "POST /passkeys/remove",
    "POST /reauth/options",
    "POST /recovery-codes",
    "POST /sessions/others",
];

/// Ouvertes à partir de l'agent.
const AGENT: [&str; 64] = [
    "GET /arrivals",
    "GET /bot/figures/csv",
    "GET /bot/flows",
    "GET /bot/history",
    "GET /bot/history/{number}",
    "GET /bot/lists",
    "GET /bot/lists/entries/{id}",
    "GET /bot/lists/export",
    "GET /bot/review",
    "GET /bot/site",
    "GET /bot/todo",
    "GET /bot/uncovered",
    "GET /c/{number}/contact",
    "GET /c/{number}/files",
    "GET /c/{number}/responses",
    "GET /c/{number}/responses/{id}",
    "GET /responses",
    "GET /responses/new",
    "GET /responses/{id}",
    "GET /responses/{id}/images/{image}",
    "GET /tags/propose",
    "POST /bot/lists/entries/{id}/{gesture}",
    "POST /bot/lists/export",
    "POST /bot/stop",
    "POST /c/{number}/address/retry",
    "POST /c/{number}/ai-draft",
    "POST /c/{number}/assign",
    "POST /c/{number}/cancel",
    "POST /c/{number}/contact",
    "POST /c/{number}/draft",
    "POST /c/{number}/files/new",
    "POST /c/{number}/files/{id}/remove",
    "POST /c/{number}/language",
    "POST /c/{number}/m/{message}/translate",
    "POST /c/{number}/note",
    "POST /c/{number}/preview",
    "POST /c/{number}/priority",
    "POST /c/{number}/product",
    "POST /c/{number}/reply",
    "POST /c/{number}/resend",
    "POST /c/{number}/responses/{id}/images/{image}",
    "POST /c/{number}/responses/{id}/inserted",
    "POST /c/{number}/status",
    "POST /c/{number}/summary",
    "POST /c/{number}/tag",
    "POST /c/{number}/tag/dismiss",
    "POST /c/{number}/theme",
    "POST /c/{number}/translate",
    "POST /c/{number}/untag",
    "POST /parole/ecrire",
    "POST /parole/ia",
    "POST /parole/voix",
    "POST /preferences/availability",
    "POST /preferences/notices",
    "POST /preferences/schedule",
    "POST /responses",
    "POST /responses/{id}/images/new",
    "POST /responses/{id}/manage",
    "POST /responses/{id}/origin",
    "POST /responses/{id}/passage",
    "POST /responses/{id}/revise",
    "POST /search/bulk",
    "POST /tags/propose",
    "POST /tags/propose/{id}/withdraw",
];

/// Ouvertes à partir de l'administrateur.
const ADMIN: [&str; 120] = [
    "GET /admin",
    "GET /admin/ai",
    "GET /admin/ai/sandbox",
    "GET /admin/ai/topics",
    "GET /admin/audit",
    "GET /admin/catalogue",
    "GET /admin/emails",
    "GET /admin/gaps",
    "GET /admin/links",
    "GET /admin/mailboxes",
    "GET /admin/organisation",
    "GET /admin/profiles",
    "GET /admin/public",
    "GET /admin/routing",
    "GET /admin/routing/rules/new",
    "GET /admin/routing/rules/{id}",
    "GET /admin/sending",
    "GET /admin/sessions",
    "GET /admin/settings",
    "GET /admin/settings-file",
    "GET /admin/settings-file/download",
    "GET /admin/tags",
    "GET /admin/tags/{id}",
    "GET /admin/team",
    "GET /admin/team/invite",
    "GET /admin/team/{id}",
    "GET /admin/updates",
    "GET /bot/export",
    "GET /bot/history/{number}/redact",
    "GET /bot/import",
    "GET /bot/resume",
    "GET /c/{number}/erase",
    "GET /c/{number}/export",
    "GET /kb",
    "GET /kb/bulletins",
    "GET /kb/bulletins/{id}",
    "GET /kb/collections",
    "GET /kb/images/{id}",
    "GET /kb/new",
    "GET /kb/{id}",
    "GET /kb/{id}/history",
    "POST /admin/ai/sandbox",
    "POST /admin/ai/topics",
    "POST /admin/catalogue",
    "POST /admin/catalogue/{id}",
    "POST /admin/catalogue/{id}/restore",
    "POST /admin/catalogue/{id}/retire",
    "POST /admin/organisation",
    "POST /admin/organisation/accent",
    "POST /admin/organisation/languages",
    "POST /admin/organisation/logo",
    "POST /admin/organisation/logo/new",
    "POST /admin/organisation/team-hours",
    "POST /admin/organisation/time-zone",
    "POST /admin/organisation/tool-name",
    "POST /admin/public/bot",
    "POST /admin/public/form",
    "POST /admin/public/help",
    "POST /admin/routing/rules",
    "POST /admin/routing/rules/{id}",
    "POST /admin/routing/rules/{id}/{gesture}",
    "POST /admin/routing/teams",
    "POST /admin/routing/teams/{id}",
    "POST /admin/routing/teams/{id}/retire",
    "POST /admin/sending",
    "POST /admin/settings",
    "POST /admin/settings/bot-review",
    "POST /admin/settings/bot/cancel",
    "POST /admin/settings/follow-ups",
    "POST /admin/settings/images",
    "POST /admin/settings/pauses",
    "POST /admin/settings/reminders",
    "POST /admin/settings/routing",
    "POST /admin/settings/signature",
    "POST /admin/tags",
    "POST /admin/tags/proposals/{id}/accept",
    "POST /admin/tags/proposals/{id}/refuse",
    "POST /admin/tags/{id}",
    "POST /admin/tags/{id}/archive",
    "POST /admin/tags/{id}/merge",
    "POST /admin/tags/{id}/restore",
    "POST /admin/team/invite",
    "POST /admin/team/invite/revoke",
    "POST /admin/team/{id}/access",
    "POST /admin/team/{id}/extras",
    "POST /admin/team/{id}/role",
    "POST /admin/team/{id}/sessions",
    "POST /bot",
    "POST /bot/approve",
    "POST /bot/confirm",
    "POST /bot/export",
    "POST /bot/fix",
    "POST /bot/flows/{gesture}",
    "POST /bot/import",
    "POST /bot/lists",
    "POST /bot/lists/{id}/{gesture}",
    "POST /bot/presence",
    "POST /bot/publish",
    "POST /bot/redact",
    "POST /bot/reports/{id}",
    "POST /bot/resume",
    "POST /bot/rollback",
    "POST /bot/todo/review",
    "POST /c/{number}/erase",
    "POST /c/{number}/export",
    "POST /kb/bulletins",
    "POST /kb/bulletins/{id}",
    "POST /kb/bulletins/{id}/reply",
    "POST /kb/bulletins/{id}/{step}",
    "POST /kb/collections",
    "POST /kb/collections/{id}/move/{way}",
    "POST /kb/collections/{id}/titles",
    "POST /kb/images",
    "POST /kb/new",
    "POST /kb/preview",
    "POST /kb/{id}",
    "POST /kb/{id}/info",
    "POST /kb/{id}/place",
    "POST /kb/{id}/step/{step}",
    "POST /responses/settings",
];

/// Ouvertes au propriétaire seul.
const OWNER: [&str; 28] = [
    "GET /admin/ai/confirm",
    "GET /admin/audit/export",
    "GET /admin/export",
    "GET /admin/links/confirm",
    "GET /admin/mailboxes/confirm",
    "GET /admin/mailboxes/edit",
    "GET /admin/profiles/confirm",
    "GET /admin/role-rights",
    "GET /admin/role-rights/confirm",
    "GET /admin/sessions/confirm",
    "GET /admin/settings/bot",
    "GET /admin/settings/lasting",
    "GET /admin/start",
    "GET /admin/updates/confirm",
    "POST /admin/ai/confirm",
    "POST /admin/audit/export",
    "POST /admin/export",
    "POST /admin/export/remove",
    "POST /admin/links/confirm",
    "POST /admin/profiles/confirm",
    "POST /admin/role-rights/confirm",
    "POST /admin/sessions/confirm",
    "POST /admin/settings-file/confirm",
    "POST /admin/settings-file/review",
    "POST /admin/settings/bot",
    "POST /admin/settings/lasting",
    "POST /admin/start",
    "POST /admin/updates/confirm",
];

/// Refusées ici à tous, faute de service allumé, d'objet ou de corps que ce test ne fabrique pas : il ne prouve rien de leur
/// droit, que leurs propres tests vérifient. À raccourcir, jamais à allonger pour faire passer une route.
const UNSEEN: [&str; 28] = [
    "GET /admin/ai/service/confirm",
    "GET /admin/organisation/logo/{id}",
    "GET /bot/choices",
    "GET /bot/discarded/{id}",
    "GET /bot/fix/{element}",
    "GET /bot/history/{number}/back",
    "GET /bot/history/{number}/export",
    "GET /bot/preview",
    "GET /bot/report",
    "GET /c/{number}/a/{id}",
    "GET /c/{number}/a/{id}/original",
    "GET /c/{number}/a/{id}/thumb",
    "GET /c/{number}/merge",
    "GET /c/{number}/preview",
    "GET /c/{number}/previous",
    "GET /kb/bulletins/{id}/reply",
    "GET /kb/{id}/history/{number}",
    "GET /kb/{id}/translate",
    "POST /admin/ai/service/confirm",
    "POST /admin/ai/service/test",
    "POST /admin/mailboxes/confirm",
    "POST /admin/mailboxes/test",
    "POST /bot/changes/{part}",
    "POST /bot/discarded/{id}",
    "POST /bot/report",
    "POST /c/{number}/merge",
    "POST /kb/{id}/translate",
    "POST /reauth",
];

/// Un objet de chaque sorte, sous le même identifiant [`THING`] : une adresse répond alors autrement que « inconnu » à qui a le droit.
/// L'image n'est pas un vrai PNG : qui a le droit de la lire reçoit une erreur interne, sans attendre la fin d'un corps.
const THINGS: &str = "
INSERT INTO tags (id, slug, label, color) VALUES ('0190a8f0-0000-7000-8000-000000000900', 'son', '{\"fr\":\"Son\",\"ar\":\"صوت\",\"en\":\"Sound\"}', '#2e7d32');
INSERT INTO catalogue_items (id, kind, slug, label_fr, label_ar, label_en, position) VALUES ('0190a8f0-0000-7000-8000-000000000900', 'product', 'ecran', 'Écran', 'شاشة', 'Screen', 1);
INSERT INTO teams (id, name) VALUES ('0190a8f0-0000-7000-8000-000000000900', 'Accueil');
INSERT INTO routing_rules (id, name, position) VALUES ('0190a8f0-0000-7000-8000-000000000900', 'Règle', 1);
INSERT INTO kb_collections (id, slug, titles) VALUES ('0190a8f0-0000-7000-8000-000000000900', 'debut', '{\"fr\": \"Début\"}');
INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at, source_lang)
  VALUES ('0190a8f0-0000-7000-8000-000000000900', 'Accès', 'public', '0190a8f0-0000-7000-8000-0000000000a1', now(), now(), 'fr');
INSERT INTO response_revisions (response_id, lang, revision, body, author_id, created_at)
  VALUES ('0190a8f0-0000-7000-8000-000000000900', 'fr', 1, 'Bonjour', '0190a8f0-0000-7000-8000-0000000000a1', now());
INSERT INTO article_images (id, state, png, width, height, author_id, created_at, settled_at)
  VALUES ('0190a8f0-0000-7000-8000-000000000900', 'ready', 'x', 1, 1, '0190a8f0-0000-7000-8000-0000000000a1', now(), now());
INSERT INTO response_images (response_id, image_id, filename)
  VALUES ('0190a8f0-0000-7000-8000-000000000900', '0190a8f0-0000-7000-8000-000000000900', 'écran.png');
INSERT INTO tag_proposals (id, proposed_by, label_fr, label_ar, label_en, created_at)
  VALUES ('0190a8f0-0000-7000-8000-000000000900', '0190a8f0-0000-7000-8000-0000000000a1', 'Neuf', 'جديد', 'New', now());
INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, author_id, updated_at)
  VALUES ('0190a8f0-0000-7000-8000-000000000900', '0190a8f0-0000-7000-8000-000000000900', '0190a8f0-0000-7000-8000-000000000900', 'fr', 'aide', 'Aide', 'Texte', '0190a8f0-0000-7000-8000-0000000000a1', now());
INSERT INTO bulletins (id, severity, created_by, created_at) VALUES ('0190a8f0-0000-7000-8000-000000000900', 1, '0190a8f0-0000-7000-8000-0000000000a1', now());
INSERT INTO bulletin_texts (bulletin_id, locale, title, message) VALUES ('0190a8f0-0000-7000-8000-000000000900', 'fr', 'Panne', 'En cours');
";
const THING: &str = "0190a8f0-0000-7000-8000-000000000900";

/// Les corps essayés, dans l'ordre : un formulaire, puis du JSON aux champs en texte et en nombres. Celui que la route ne sait
/// pas lire est refusé avant son contrôle du droit : il ne compte pas.
const JSON_TEXT: &str = r#"{"version":"0","op":"x","what":"x","live":"x","content":"x","note":"","revision":"0","languages":"fr","target":"1","mark":"1","reason":"x","changed":"","seen":"x","links":"","routing":"x","profile":"x","updates_mode":"x","updates_hour":"0","agent":"","admin":"","hours":"","bot_lockout_on":"x","bot_lockout_hours":"1","bot_second_person":"x","email":"x","role":"x","disabled":true,"give":[],"remove":[],"contact":"x","apart":[],"merged":[],"credential_id":"","purpose":"add_passkey"}"#;
const JSON_NUMBERS: &str = r#"{"version":0,"ai_on":0,"ai_calls_a_day":1,"ai_fresh_days":1,"after":0,"signed_in_idle_hours":1,"signed_in_max_days":1,"auto_close_hours":0,"raw_days":0,"sent_file_days":0,"received_file_days":0,"bot_list_email_months":0,"bot_list_settled_months":0,"bot_report_days":0,"article_feedback_days":0,"mailbox_archive_months":0,"anonymise_months":0}"#;
const BODIES: [(&str, &str); 3] = [
    ("application/x-www-form-urlencoded", "revision=1"),
    ("application/json", JSON_TEXT),
    ("application/json", JSON_NUMBERS),
];

/// L'adresse d'un objet qui existe, pour cette route.
fn address(path: &str, number: i64, attachment: &str, colleague: &str) -> String {
    let id = match path {
        _ if path.starts_with("/c/{number}/a/") => attachment,
        _ if path.starts_with("/bot/lists/entries/") => "0190a8f0-0000-7000-8000-000000000411",
        _ if path.starts_with("/bot/lists/") => "0190a8f0-0000-7000-8000-000000000401",
        _ if path.starts_with("/admin/team/") => colleague,
        _ => THING,
    };
    let part = |part: &str| match part {
        "{number}" if path.starts_with("/c/") => format!("WS-{number}"),
        "{number}" => "7".to_owned(),
        "{message}" => "0190a8f0-0000-7000-8000-0000000002e1".to_owned(),
        "{element}" => format!("response-{THING}"),
        "{gesture}" if path.contains("/entries/") => "note".to_owned(),
        "{gesture}" if path.contains("/lists/") => "archive".to_owned(),
        "{gesture}" | "{way}" => "up".to_owned(),
        "{step}" if path.contains("/bulletins/") => "publish".to_owned(),
        "{step}" => "submit".to_owned(),
        "{part}" => "1".to_owned(),
        part if part.starts_with('{') => id.to_owned(),
        part => part.to_owned(),
    };
    path.split('/').map(part).collect::<Vec<_>>().join("/")
}

/// Chaque route privée, essayée par chaque rôle du plus bas au plus haut : 403 ou 404 tant que le droit manque, autre chose dès
/// qu'il est là. Un contrôle oublié, ou une route neuve non rangée, fait échouer ce test.
#[tokio::test]
async fn ac_p2_t21_each_role_opens_only_its_routes() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    sqlx::raw_sql(THINGS).execute(&pool).await?;
    let app = app(&pool)?;
    let number: i64 = sqlx::query_scalar("SELECT number FROM conversations WHERE id = $1::uuid")
        .bind(testkit::erasure::NADIA_CONV)
        .fetch_one(&pool)
        .await?;
    let attachment: String = sqlx::query_scalar("SELECT id::text FROM attachments WHERE filename = 'nadia-photo.png'")
        .fetch_one(&pool)
        .await?;
    let mut browsers = Vec::new();
    for role in ["viewer", "agent", "admin", "owner"] {
        browsers.push((role, Browser::open(&app, Some(&session_of(&pool, role).await?)).await?));
    }
    let colleague: String =
        sqlx::query_scalar("SELECT id::text FROM agents WHERE role = 'viewer'").fetch_one(&pool).await?;
    let mut found: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for route in routes()?.into_iter().filter(|route| !PUBLIC.contains(&route.as_str())) {
        let (method, path) = route.split_once(' ').ok_or("route")?;
        let uri = address(path, number, &attachment, &colleague);
        let bodies = if method == "GET" { &[("text/plain", "")][..] } else { &BODIES[..] };
        let mut lowest = "unseen";
        'roles: for (role, browser) in &browsers {
            for (kind, body) in bodies {
                let (status, _, said) = browser.send_body(method, &uri, &[("Content-Type", kind)], body).await?;
                // Refus d'axum, avant le code de la route : corps d'un autre type, ou champs absents.
                let unread = said.starts_with("Failed to") || said.starts_with("Expected request with");
                if !unread && !matches!(status, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND) {
                    lowest = role;
                    break 'roles;
                }
            }
        }
        found.entry(lowest).or_default().insert(route);
    }
    let set = |routes: &[&str]| routes.iter().map(|route| (*route).to_owned()).collect::<BTreeSet<_>>();
    for (role, routes) in
        [("viewer", &VIEWER[..]), ("agent", &AGENT), ("admin", &ADMIN), ("owner", &OWNER), ("unseen", &UNSEEN)]
    {
        assert_eq!(found.remove(role).unwrap_or_default(), set(routes), "routes ouvertes à partir de : {role}");
    }
    Ok(())
}

/// Session complète d'un compte neuf de ce rôle.
async fn session_of(pool: &PgPool, role: &str) -> R<String> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1 || '-role@example.org', $1, $1::agent_role) RETURNING id::text",
    )
    .bind(role)
    .fetch_one(pool)
    .await?;
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    store::sessions::create(&mut tx, &hash, AgentId::parse(&id)?, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok(token.as_str().to_owned())
}
