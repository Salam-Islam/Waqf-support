//! Interface web. Squelette sécurisé (P0-T7) : santé du service, en-têtes de sécurité de SECURITY §5 sur toutes les réponses,
//! journal de chaque requête sans contenu ni donnée personnelle, CSRF, langue de l'interface (Fluent), htmx servi localement.

mod add_passkey;
mod admin_emails;
mod admin_tags;
mod assets;
pub mod client_ip;
mod clock;
mod conversation_page;
mod csrf;
mod enrolment;
mod frame;
mod i18n;
mod inbox;
pub mod invitation;
pub mod login;
mod login_recovery;
mod message_action;
mod os_rng;
mod passkeys;
pub mod pending;
pub mod rate_limit;
mod reauth;
pub mod recovery_code;
mod renew_codes;
mod reply;
pub mod session;
mod settings;
mod triage;

use std::sync::Arc;

use askama::Template;
use axum::Router;
use axum::extract::{DefaultBodyLimit, MatchedPath, Request, State};
use axum::http::header::{ACCEPT_LANGUAGE, CACHE_CONTROL, SET_COOKIE};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::middleware::{from_fn_with_state, map_response};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use domain::limits;
use domain::ports::Clock;
use sqlx::PgPool;
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::trace::{DefaultOnResponse, TraceLayer};
use tracing::Level;
use webauthn_rs::prelude::{Url, Webauthn, WebauthnBuilder};

pub use clock::SystemClock;
pub use i18n::I18nError;
pub use settings::{CsrfKey, IpHashKey, PublicOrigin, Settings, SettingsError};

/// En-têtes posés sur **toutes** les réponses, valeurs exactes de SECURITY §5.
const SECURITY_HEADERS: [(&str, &str); 7] = [
    (
        "content-security-policy",
        "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-src 'self'; \
         object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'; upgrade-insecure-requests; \
         require-trusted-types-for 'script'; trusted-types htmx",
    ),
    ("strict-transport-security", "max-age=63072000; includeSubDomains; preload"),
    ("x-content-type-options", "nosniff"),
    ("referrer-policy", "strict-origin-when-cross-origin"),
    (
        "permissions-policy",
        "accelerometer=(), camera=(), geolocation=(), gyroscope=(), magnetometer=(), microphone=(), payment=(), usb=()",
    ),
    ("cross-origin-opener-policy", "same-origin"),
    ("cross-origin-resource-policy", "same-site"),
];

#[derive(Clone)]
struct AppState {
    settings: Arc<Settings>,
    i18n: Arc<i18n::I18n>,
    pool: PgPool,
    clock: Arc<dyn Clock + Send + Sync>,
    webauthn: Arc<Webauthn>,
    pending: Arc<pending::Pending<store::invitations::TokenHash, enrolment::Enrolment>>,
    login: Arc<login::LoginContext>,
    adding: Arc<pending::Pending<domain::AgentId, webauthn_rs::prelude::PasskeyRegistration>>,
    /// Ré-authentifications en cours, rangées sous l'empreinte de la session qui les a demandées.
    reauth: Arc<pending::Pending<[u8; 32], reauth::ReauthState>>,
    /// Lectures de demandes sensibles déjà inscrites au journal dans la fenêtre (M7).
    sensitive_views: Arc<rate_limit::RateLimiter<[u8; 32]>>,
}

/// Inscrit au journal la lecture de la demande sensible `conversation` par `agent`, au plus une fois par fenêtre
/// (`limits::SENSITIVE_VIEW_AUDIT_WINDOW`). Une inscription qui échoue est oubliée : la suivante la retente, et
/// l'erreur empêche l'affichage, comme avant.
async fn audit_sensitive_view_once(
    state: &AppState,
    conn: &mut sqlx::PgConnection,
    agent: domain::AgentId,
    conversation: &str,
) -> Result<(), store::conversation::RepoError> {
    let key = sensitive_audit_key("view", agent, conversation);
    if state.sensitive_views.already_counted(&key, state.clock.now()) {
        return Ok(());
    }
    store::inbox::audit_sensitive_view(conn, agent, conversation).await?;
    // Marquée seulement après une écriture réussie : deux lectures simultanées écrivent chacune une ligne, aucune
    // ne s'affiche sans ligne écrite dans la fenêtre.
    state.sensitive_views.hit(key, state.clock.now());
    Ok(())
}

/// Clé de `sensitive_views` : empreinte de (nature, agent, demande), sans donnée personnelle.
fn sensitive_audit_key(kind: &str, agent: domain::AgentId, conversation: &str) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let agent = agent.as_uuid();
    let parts = [kind.as_bytes(), b"\0", agent.as_bytes().as_slice(), b"\0", conversation.as_bytes()];
    Sha256::digest(parts.concat()).into()
}

#[derive(Debug, thiserror::Error)]
pub enum RouterError {
    #[error(transparent)]
    I18n(#[from] I18nError),
    #[error("configuration WebAuthn refusée pour cette origine publique")]
    Webauthn,
    #[error("csrf_key_previous doit différer de csrf_key")]
    CsrfKeyReused,
}

/// Partie WebAuthn (ADR 0008) : l'identifiant de la partie de confiance est le nom d'hôte de l'origine publique.
fn webauthn(origin: &PublicOrigin) -> Result<(Webauthn, String), RouterError> {
    let url = Url::parse(origin.as_str()).map_err(|_| RouterError::Webauthn)?;
    let rp_id = url.host_str().ok_or(RouterError::Webauthn)?.to_owned();
    let builder = WebauthnBuilder::new(&rp_id, &url).map_err(|_| RouterError::Webauthn)?;
    let webauthn = builder.rp_name("Waqf Support").build().map_err(|_| RouterError::Webauthn)?;
    Ok((webauthn, rp_id))
}

/// Construit l'application web complète. Échoue si une traduction est illisible ou si l'origine ne convient pas à WebAuthn.
pub fn router(settings: Settings, pool: PgPool, clock: Arc<dyn Clock + Send + Sync>) -> Result<Router, RouterError> {
    if settings.csrf_key_previous.as_ref().is_some_and(|previous| previous.as_bytes() == settings.csrf_key.as_bytes()) {
        return Err(RouterError::CsrfKeyReused);
    }
    let (webauthn, rp_id) = webauthn(&settings.public_origin)?;
    let login = Arc::new(login::LoginContext::new(&settings.ip_hash_key, rp_id).ok_or(RouterError::Webauthn)?);
    let state = AppState {
        settings: Arc::new(settings),
        i18n: Arc::new(i18n::I18n::load()?),
        pool,
        clock,
        webauthn: Arc::new(webauthn),
        pending: Arc::new(pending::Pending::new(limits::ENROLMENT_VALIDITY, limits::ENROLMENT_PENDING_MAX)),
        login,
        adding: Arc::new(pending::Pending::new(limits::ENROLMENT_VALIDITY, limits::ENROLMENT_PENDING_MAX)),
        reauth: Arc::new(pending::Pending::new(limits::LOGIN_CHALLENGE_VALIDITY, limits::LOGIN_PENDING_MAX)),
        sensitive_views: Arc::new(rate_limit::RateLimiter::sensitive_view()),
    };
    // Le span ne contient que la méthode et le gabarit de route (jamais l'URL réelle, qui peut porter un jeton ou une adresse).
    let trace = TraceLayer::new_for_http()
        .make_span_with(|req: &Request| {
            let route = req.extensions().get::<MatchedPath>().map_or("(aucune)", MatchedPath::as_str);
            tracing::info_span!("http", method = %req.method(), route)
        })
        .on_response(DefaultOnResponse::new().level(Level::INFO));
    Ok(Router::new()
        .route("/", get(index))
        .route("/ping", post(ping))
        .route("/invitation/{token}", get(enrolment::page))
        .route("/invitation/{token}/options", post(enrolment::options))
        .route("/invitation/{token}/passkey", post(enrolment::passkey))
        .route("/login", get(login::page))
        .route("/login/options", post(login::options))
        .route("/login/finish", post(login::finish))
        .route("/login/recovery", post(login_recovery::recover))
        .route("/logout", post(session::logout))
        .route("/sessions/others", post(session::logout_others))
        .route("/passkeys/new", get(add_passkey::page))
        .route("/passkeys/new/options", post(add_passkey::options))
        .route("/passkeys/new/passkey", post(add_passkey::passkey))
        .route("/reauth/options", post(reauth::options))
        .route("/reauth", post(reauth::finish))
        .route("/inbox", get(inbox::page))
        .route("/c/{number}", get(conversation_page::page))
        .route("/c/{number}/reply", post(reply::post).layer(DefaultBodyLimit::max(limits::REPLY_FORM_MAX_BYTES)))
        .route(
            "/c/{number}/resend",
            post(message_action::resend).layer(DefaultBodyLimit::max(limits::RESEND_FORM_MAX_BYTES)),
        )
        .route(
            "/c/{number}/cancel",
            post(message_action::cancel).layer(DefaultBodyLimit::max(limits::RESEND_FORM_MAX_BYTES)),
        )
        .route("/c/{number}/assign", post(triage::assign).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)))
        .route(
            "/c/{number}/status",
            post(triage::set_status).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)),
        )
        .route(
            "/c/{number}/priority",
            post(triage::set_priority).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)),
        )
        .route("/c/{number}/tag", post(triage::tag).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)))
        .route("/c/{number}/untag", post(triage::untag).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)))
        .route("/c/{number}/m/{message}/html", get(frame::html))
        .route("/admin/emails", get(admin_emails::page))
        .route(
            "/admin/tags",
            get(admin_tags::page).post(admin_tags::create).layer(DefaultBodyLimit::max(limits::TAG_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/tags/{id}/archive",
            post(admin_tags::archive).layer(DefaultBodyLimit::max(limits::TAG_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/tags/{id}/restore",
            post(admin_tags::restore).layer(DefaultBodyLimit::max(limits::TAG_FORM_MAX_BYTES)),
        )
        .route("/passkeys", get(passkeys::page))
        .route("/passkeys/remove", post(passkeys::remove))
        .route("/recovery-codes", get(renew_codes::page).post(renew_codes::renew))
        .route("/static/{file}", get(assets::serve))
        .route("/healthz", get(|| async { "ok" }))
        // Prêt à servir : la base répond avec le bon rôle. IMAP et le disque s'ajouteront avec ces composants (P1-T1).
        .route("/readyz", get(readyz))
        .fallback(|| async { StatusCode::NOT_FOUND })
        // `Router::layer` ne protège que ce qui est déclaré au-dessus : toute route (et tout `merge` ou `nest`) doit être
        // ajoutée avant cette ligne. Vérifié par `ac_p0_t7_csrf_covers_every_route`.
        .layer(from_fn_with_state(state.clone(), csrf::guard))
        .layer(RequestBodyLimitLayer::new(limits::HTTP_BODY_MAX_BYTES))
        .layer(trace)
        .layer(map_response(security_headers))
        .with_state(state))
}

/// 503 si la base ne répond pas dans `DB_ACQUIRE_TIMEOUT` ou si le rôle connecté est superutilisateur ou propriétaire.
/// Seul le motif est journalisé, jamais l'erreur brute (elle peut porter une adresse ou un nom d'hôte).
async fn readyz(State(state): State<AppState>) -> Response {
    let checked = match state.pool.acquire().await {
        Ok(mut conn) => store::setup::check_app_role(&mut conn).await.map_err(|e| e.to_string()),
        Err(_) => Err("base injoignable".to_owned()),
    };
    match checked {
        Ok(()) => "ready".into_response(),
        Err(reason) => {
            tracing::warn!(%reason, "pas prêt");
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }
}

async fn security_headers(mut res: Response) -> Response {
    // L'iframe d'un email (P1-T6c) garde sa CSP et sa politique de Referer, plus strictes ; le reste s'applique.
    let own = res.extensions().get::<frame::OwnPolicy>().is_some();
    for (name, value) in SECURITY_HEADERS {
        if !(own && matches!(name, "content-security-policy" | "referrer-policy")) {
            res.headers_mut().insert(HeaderName::from_static(name), HeaderValue::from_static(value));
        }
    }
    res
}

#[derive(Template)]
#[template(path = "index.html")]
struct IndexPage<'a> {
    tr: i18n::Tr<'a>,
    csrf_token: String,
    /// Agent connecté (session complète) : bouton « déconnecter mes autres sessions ».
    signed_in: bool,
}

#[derive(Template)]
#[template(path = "ping.html")]
struct PingFragment<'a> {
    tr: i18n::Tr<'a>,
}

pub(crate) fn render(page: &impl Template) -> Response {
    match page.render() {
        Ok(html) => Html(html).into_response(),
        Err(error) => {
            tracing::error!(%error, "rendu de gabarit impossible");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// Réponse jamais gardée dans un cache partagé.
pub(crate) fn no_store(mut res: Response) -> Response {
    res.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

/// Page qui porte un jeton CSRF (et parfois un cookie neuf) : rendue avec la langue du visiteur, en `no-store`.
pub(crate) fn with_csrf(
    state: &AppState,
    headers: &HeaderMap,
    page: impl FnOnce(i18n::Tr<'_>, String) -> Response,
) -> Response {
    let tr = state.i18n.negotiate(headers.get(ACCEPT_LANGUAGE));
    let Some(csrf) = csrf::issue(&state.settings.csrf_key, headers, &mut os_rng::OsSecretRng) else {
        tracing::error!("aléa secret indisponible : jeton CSRF non créé");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let mut res = no_store(page(tr, csrf.token));
    if let Some(cookie) = csrf.set_cookie.and_then(|c| HeaderValue::from_str(&c).ok()) {
        res.headers_mut().insert(SET_COOKIE, cookie);
    }
    res
}

async fn index(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let signed_in = match session::signed_in(&state, &headers).await {
        Ok(found) => found.is_some(),
        Err(error) => {
            tracing::error!(%error, "accueil : session illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    with_csrf(&state, &headers, |tr, csrf_token| render(&IndexPage { tr, csrf_token, signed_in }))
}

/// Échange htmx minimal du squelette (vérifié par le test E2E sous CSP), à remplacer par le premier vrai formulaire.
async fn ping(State(state): State<AppState>, headers: HeaderMap) -> Response {
    render(&PingFragment { tr: state.i18n.negotiate(headers.get(ACCEPT_LANGUAGE)) })
}
