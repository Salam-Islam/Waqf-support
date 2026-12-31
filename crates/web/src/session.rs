//! Jeton et cookie de session (P0-T8b1, SECURITY §3) : 256 bits d'aléa secret du système, en base seulement son
//! empreinte SHA-256 ; cookie `__Host-sid`, `Secure`, `HttpOnly`, `SameSite=Strict`. Déconnexion : `POST /logout` ;
//! « déconnecter mes autres sessions » : `POST /sessions/others` (P0-T8b4a).

use std::fmt;

use axum::extract::{FromRequestParts, State};
use axum::http::header::{COOKIE, LOCATION, SET_COOKIE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use data_encoding::BASE64URL_NOPAD;
use domain::authz::Principal;
use domain::limits;
use domain::ports::{SecretRng, SecretRngError};
use store::sessions::{self, Activity, SessionError, SessionHash};
use url::Url;
use url::form_urlencoded::byte_serialize;

use crate::login::safe_next;
use crate::os_rng::OsSecretRng;
use crate::{AppState, no_store};

const COOKIE_NAME: &str = "__Host-sid";
const TOKEN_BYTES: usize = 32;
/// Cookie vidé et expiré : le navigateur l'oublie.
const CLEARED_COOKIE: &str = "__Host-sid=; Path=/; Max-Age=0; Secure; HttpOnly; SameSite=Strict";

/// Jeton de session en base64url sans remplissage (43 caractères). Jamais journalisé.
pub struct SessionToken(String);

impl SessionToken {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SessionToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionToken(<masqué>)")
    }
}

/// Tire un jeton neuf : le jeton pour le cookie, son empreinte pour la base. Un jeton neuf à chaque connexion (rotation).
pub fn new_session_token() -> Result<(SessionToken, SessionHash), SecretRngError> {
    let mut raw = [0; TOKEN_BYTES];
    OsSecretRng.fill_secret(&mut raw)?;
    Ok((SessionToken(BASE64URL_NOPAD.encode(&raw)), SessionHash::of_token(&raw)))
}

/// En-tête `Set-Cookie` de la session : valable `limits::SESSION_MAX_LIFETIME`, le plus long qu'une session puisse durer.
/// La base refuse la session plus tôt si un propriétaire l'a réglé (P2-T40c).
#[must_use]
pub fn session_cookie(token: &SessionToken) -> String {
    let max_age = limits::SESSION_MAX_LIFETIME.as_secs();
    format!("{COOKIE_NAME}={}; Path=/; Max-Age={max_age}; Secure; HttpOnly; SameSite=Strict", token.0)
}

/// Empreinte du jeton du cookie de session, s'il a la forme exacte d'un jeton.
pub(crate) fn session_hash(headers: &HeaderMap) -> Option<SessionHash> {
    let pairs = headers.get_all(COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';'));
    let value = pairs.filter_map(|pair| pair.trim().strip_prefix(COOKIE_NAME)?.strip_prefix('=')).next()?;
    let raw: [u8; TOKEN_BYTES] = BASE64URL_NOPAD.decode(value.as_bytes()).ok()?.try_into().ok()?;
    Some(SessionHash::of_token(&raw))
}

/// Révoque la session du cookie si elle est utilisable, « recovery » comprise ; l'acteur de l'audit est son agent.
async fn end(state: &AppState, hash: &SessionHash) -> Result<(), SessionError> {
    let mut tx = state.pool.begin().await?;
    sessions::revoke(&mut tx, hash, state.clock.now()).await?;
    tx.commit().await?;
    Ok(())
}

/// Déconnexion (garde CSRF comme toute écriture) : même réponse qu'il y ait eu une session ou non.
pub(crate) async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(hash) = session_hash(&headers)
        && let Err(error) = end(&state, &hash).await
    {
        tracing::error!(%error, "déconnexion : erreur interne");
        // La session vit encore côté serveur ; ce navigateur, lui, l'oublie.
        return (StatusCode::INTERNAL_SERVER_ERROR, [(SET_COOKIE, CLEARED_COOKIE)]).into_response();
    }
    // Depuis le menu du profil (htmx, P1-T20d) : la page entière part vers l'accueil.
    if headers.contains_key("hx-request") {
        return (StatusCode::OK, [("HX-Redirect", "/"), (SET_COOKIE.as_str(), CLEARED_COOKIE)]).into_response();
    }
    (StatusCode::SEE_OTHER, [(LOCATION, "/"), (SET_COOKIE, CLEARED_COOKIE)]).into_response()
}

/// En-tête d'une relecture que la page fait seule (temps réel, P1-T8c) : elle ne repousse pas la fin de session pour
/// inactivité. Lu par `Reread` seulement ; il ne peut que retirer l'activité, jamais en ajouter.
const BACKGROUND_HEADER: &str = "x-waqf-background";

/// Agent connecté (session complète d'un compte actif), avec l'empreinte du jeton de sa session. **Seule garde de
/// session** : une route qui n'est pas publique prend cet extracteur, ou un extracteur bâti sur lui, en premier.
/// Vérifié sur chaque route par `ac_p2_t21_public_routes_declared`.
pub(crate) struct Signed {
    pub(crate) session: SessionHash,
    pub(crate) principal: Principal,
}

/// Comme `Signed`, pour une page que le temps réel relit aussi, avec `X-Waqf-Background`.
/// `Activity` dit qui la demande : l'agent, ou la page seule.
pub(crate) struct Reread(pub(crate) Signed, pub(crate) Activity);

/// Comme `Signed`, pour un cadre, qui ne porte aucun en-tête : avec `alone=1` dans son adresse, la page seule l'a rechargé.
pub(crate) struct Framed(pub(crate) Signed);

/// Comme `Signed`, pour une route que seule la page appelle d'elle-même (présence, flux du temps réel).
pub(crate) struct Background(pub(crate) Signed);

impl FromRequestParts<AppState> for Signed {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        required(parts, state, Activity::Agent).await.map_err(|refused| *refused)
    }
}

impl FromRequestParts<AppState> for Reread {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let alone = parts.headers.contains_key(BACKGROUND_HEADER);
        let activity = if alone { Activity::Background } else { Activity::Agent };
        required(parts, state, activity).await.map(|signed| Self(signed, activity)).map_err(|refused| *refused)
    }
}

impl FromRequestParts<AppState> for Framed {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let query = parts.uri.query().unwrap_or_default().as_bytes();
        let alone = url::form_urlencoded::parse(query).any(|(name, value)| name == "alone" && value == "1");
        let activity = if alone { Activity::Background } else { Activity::Agent };
        required(parts, state, activity).await.map(Self).map_err(|refused| *refused)
    }
}

impl FromRequestParts<AppState> for Background {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        required(parts, state, Activity::Background).await.map(Self).map_err(|refused| *refused)
    }
}

async fn required(parts: &Parts, state: &AppState, activity: Activity) -> Result<Signed, Box<Response>> {
    match signed_in(state, &parts.headers, activity).await {
        Ok(Some(signed)) => Ok(signed),
        Ok(None) => Err(Box::new(unauthenticated(parts, activity))),
        Err(error) => {
            tracing::error!(%error, "session illisible");
            Err(Box::new(no_store(StatusCode::INTERNAL_SERVER_ERROR.into_response())))
        }
    }
}

/// Réponse unique à une requête sans session valable. Page ouverte par le navigateur : renvoi à la connexion, qui y
/// ramène. Geste htmx : 401 et `HX-Redirect`, qui change la page entière (jamais la page de connexion dans un morceau).
/// Requête d'un script, d'un cadre ou envoyée par la page seule : 401, rien d'autre, l'agent n'a rien demandé.
pub(crate) fn unauthenticated(parts: &Parts, activity: Activity) -> Response {
    let headers = &parts.headers;
    // `Sec-Fetch-Dest` absent (navigateur ancien) : une lecture reste une page. Refaite par le service worker de l'outil
    // installé (P2-T12c), elle a perdu sa destination mais garde son mode, qu'un script ne peut pas choisir.
    let relayed = headers.get("sec-fetch-mode").is_some_and(|mode| mode == "navigate");
    let page = matches!(parts.method, Method::GET | Method::HEAD)
        && headers.get("sec-fetch-dest").is_none_or(|dest| dest == "document" || (dest == "empty" && relayed));
    no_store(if activity == Activity::Background {
        StatusCode::UNAUTHORIZED.into_response()
    } else if headers.contains_key("hx-request") {
        let current = headers.get("hx-current-url").and_then(|v| v.to_str().ok()).and_then(|v| Url::parse(v).ok());
        let next = current.map_or_else(|| "/".to_owned(), |url| path_and_query(url.path(), url.query()));
        (StatusCode::UNAUTHORIZED, [("HX-Redirect", login_url(&next))]).into_response()
    } else if page {
        let next = path_and_query(parts.uri.path(), parts.uri.query());
        (StatusCode::SEE_OTHER, [(LOCATION, login_url(&next))]).into_response()
    } else {
        // Dit au script de la page qu'il s'agit de la session, pas d'une ré-authentification refusée (401 aussi).
        (StatusCode::UNAUTHORIZED, [("X-Waqf-Refused", "session")]).into_response()
    })
}

fn path_and_query(path: &str, query: Option<&str>) -> String {
    query.map_or_else(|| path.to_owned(), |query| format!("{path}?{query}"))
}

/// Page de connexion qui ramène à `next`, un chemin de l'application vérifié par `safe_next` (jamais une autre origine).
fn login_url(next: &str) -> String {
    match safe_next(next) {
        "/" => "/login".to_owned(),
        next => format!("/login?next={}", byte_serialize(next.as_bytes()).collect::<String>()),
    }
}

/// Agent de la session du cookie, s'il y en a une : pour les extracteurs ci-dessus et l'accueil, public.
pub(crate) async fn signed_in(
    state: &AppState,
    headers: &HeaderMap,
    activity: Activity,
) -> Result<Option<Signed>, SessionError> {
    let Some(session) = session_hash(headers) else { return Ok(None) };
    let mut conn = state.pool.acquire().await?;
    signed_in_with(state, &mut conn, session, activity).await
}

/// La même, sur une connexion déjà prise.
pub(crate) async fn signed_in_with(
    state: &AppState,
    conn: &mut sqlx::PgConnection,
    session: SessionHash,
    activity: Activity,
) -> Result<Option<Signed>, SessionError> {
    let principal = authn::authenticate_for(conn, &session, state.clock.now(), activity).await?;
    Ok(principal.map(|principal| {
        store::tally::note_role(principal.role());
        Signed { session, principal }
    }))
}

/// Révoque toutes les autres sessions de l'agent connecté ; la session courante reste ouverte.
pub(crate) async fn logout_others(
    State(state): State<AppState>,
    Signed { session: current, principal }: Signed,
    headers: HeaderMap,
) -> Response {
    let done = async {
        let mut tx = state.pool.begin().await?;
        sessions::revoke_others(&mut tx, &current, &principal, state.clock.now()).await?;
        tx.commit().await?;
        Ok::<_, SessionError>(())
    };
    match done.await {
        Ok(()) => (StatusCode::OK, state.i18n.negotiate(&headers).msg("sessions-others-done")).into_response(),
        Err(error) => {
            tracing::error!(%error, "déconnexion des autres sessions : erreur interne");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
