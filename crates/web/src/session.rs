//! Jeton et cookie de session (P0-T8b1, SECURITY §3) : 256 bits d'aléa secret du système, en base seulement son
//! empreinte SHA-256 ; cookie `__Host-sid`, `Secure`, `HttpOnly`, `SameSite=Strict`. Déconnexion : `POST /logout` ;
//! « déconnecter mes autres sessions » : `POST /sessions/others` (P0-T8b4a).

use std::fmt;

use axum::extract::State;
use axum::http::header::{COOKIE, LOCATION, SET_COOKIE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use data_encoding::BASE64URL_NOPAD;
use domain::limits;
use domain::ports::{SecretRng, SecretRngError};
use store::sessions::{self, Activity, SessionError, SessionHash};

use crate::AppState;
use crate::os_rng::OsSecretRng;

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

/// En-tête `Set-Cookie` de la session : valable `limits::SESSION_MAX_LIFETIME`, comme la session elle-même.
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
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    // Depuis le menu du profil (htmx, P1-T20d) : la page entière part vers l'accueil.
    if headers.contains_key("hx-request") {
        return (StatusCode::OK, [("HX-Redirect", "/"), (SET_COOKIE.as_str(), CLEARED_COOKIE)]).into_response();
    }
    (StatusCode::SEE_OTHER, [(LOCATION, "/"), (SET_COOKIE, CLEARED_COOKIE)]).into_response()
}

/// Agent authentifié par le cookie de session (session complète d'un compte actif), avec l'empreinte de son jeton.
pub(crate) async fn signed_in(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Option<(SessionHash, domain::authz::Principal)>, SessionError> {
    // Page relue par le temps réel (P1-T8c), sans geste de l'agent : pas une activité. L'en-tête ne peut que retirer
    // l'activité, jamais en ajouter ni ouvrir quoi que ce soit.
    let activity = if headers.contains_key(BACKGROUND) { Activity::Background } else { Activity::Agent };
    signed_in_for(state, headers, activity).await
}

/// En-tête posé par `waqf-live.js` sur une relecture lancée par le temps réel.
const BACKGROUND: &str = "x-waqf-background";

/// Comme `signed_in` ; `Activity::Background` pour une requête que la page envoie seule (n'entretient pas la session).
pub(crate) async fn signed_in_for(
    state: &AppState,
    headers: &HeaderMap,
    activity: Activity,
) -> Result<Option<(SessionHash, domain::authz::Principal)>, SessionError> {
    let Some(hash) = session_hash(headers) else { return Ok(None) };
    let mut conn = state.pool.acquire().await?;
    let principal = authn::authenticate_for(&mut conn, &hash, state.clock.now(), activity).await?;
    Ok(principal.map(|principal| {
        crate::access_log::note_role(principal.role());
        (hash, principal)
    }))
}

/// Révoque toutes les autres sessions de l'agent connecté ; la session courante reste ouverte.
pub(crate) async fn logout_others(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let done = async {
        let Some((current, principal)) = signed_in(&state, &headers).await? else { return Ok(false) };
        let mut tx = state.pool.begin().await?;
        sessions::revoke_others(&mut tx, &current, &principal, state.clock.now()).await?;
        tx.commit().await?;
        Ok::<_, SessionError>(true)
    };
    match done.await {
        Ok(true) => (StatusCode::OK, state.i18n.negotiate(&headers).msg("sessions-others-done")).into_response(),
        Ok(false) => StatusCode::UNAUTHORIZED.into_response(),
        Err(error) => {
            tracing::error!(%error, "déconnexion des autres sessions : erreur interne");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
