//! Protection CSRF (SECURITY §5) : jeton lié à un cookie `__Host-` **et** à la session du navigateur (P0-T8b4b), plus la
//! vérification d'`Origin` / `Sec-Fetch-Site` sur toute requête qui n'est pas une lecture. Le jeton est l'HMAC-SHA256 du
//! cookie CSRF et de l'empreinte de la session (vide sans session) : sans la clé, impossible de le fabriquer. Pendant une
//! rotation, la clé précédente reste acceptée (formulaires déjà ouverts), jamais utilisée pour émettre.

use axum::extract::{Request, State};
use axum::http::header::{COOKIE, ORIGIN};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use data_encoding::BASE64URL_NOPAD;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use domain::ports::SecretRng;

use crate::AppState;
use crate::session::session_hash;
use crate::settings::CsrfKey;
use store::sessions::SessionHash;

const COOKIE_NAME: &str = "__Host-csrf";
const NONCE_BYTES: usize = 32;
/// Sépare cet usage de la clé de tout autre usage futur.
const CONTEXT: &[u8] = b"waqf-support/csrf/v1";

pub(crate) struct Issued {
    pub(crate) token: String,
    /// `Some` quand le navigateur n'avait pas encore de cookie valide.
    pub(crate) set_cookie: Option<String>,
}

fn mac(key: &CsrfKey, nonce: &[u8], session: Option<&SessionHash>) -> Option<Hmac<Sha256>> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).ok()?;
    mac.update(CONTEXT);
    mac.update(nonce);
    // Longueur fixe du nonce : la frontière avec l'empreinte de session est sans ambiguïté.
    if let Some(session) = session {
        mac.update(session.as_bytes());
    }
    Some(mac)
}

/// Jeton pour la session `session` qui vient de remplacer celle de la requête (ré-authentification), avec le cookie
/// CSRF que le navigateur a déjà. `None` sans cookie CSRF valide.
pub(crate) fn token_for(key: &CsrfKey, headers: &HeaderMap, session: &SessionHash) -> Option<String> {
    let tag = mac(key, &cookie_nonce(headers)?, Some(session))?.finalize().into_bytes();
    Some(BASE64URL_NOPAD.encode(&tag))
}

/// Valeur du cookie CSRF envoyé par le navigateur, si elle a la bonne forme.
fn cookie_nonce(headers: &HeaderMap) -> Option<Vec<u8>> {
    let pairs = headers.get_all(COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';'));
    let value = pairs.filter_map(|pair| pair.trim().strip_prefix(COOKIE_NAME)?.strip_prefix('=')).next()?;
    BASE64URL_NOPAD.decode(value.as_bytes()).ok().filter(|nonce| nonce.len() == NONCE_BYTES)
}

/// Jeton à placer dans la page ; crée un cookie neuf (256 bits d'aléa secret) si besoin.
/// `None` si l'aléa secret est indisponible.
pub(crate) fn issue(key: &CsrfKey, headers: &HeaderMap, rng: &mut impl SecretRng) -> Option<Issued> {
    let (nonce, set_cookie) = match cookie_nonce(headers) {
        Some(nonce) => (nonce, None),
        None => {
            let mut nonce = vec![0; NONCE_BYTES];
            rng.fill_secret(&mut nonce).ok()?;
            let value = BASE64URL_NOPAD.encode(&nonce);
            (nonce, Some(format!("{COOKIE_NAME}={value}; Path=/; Secure; HttpOnly; SameSite=Strict")))
        }
    };
    let tag = mac(key, &nonce, session_hash(headers).as_ref())?.finalize().into_bytes();
    Some(Issued { token: BASE64URL_NOPAD.encode(&tag), set_cookie })
}

/// La requête vient-elle d'une autre origine que la nôtre ? Seule protection d'une route publique sans cookie ni
/// session (P4-T2c).
pub(crate) fn foreign(state: &AppState, headers: &HeaderMap) -> Option<&'static str> {
    if headers.get("sec-fetch-site").is_some_and(|v| v != "same-origin") {
        return Some("sec-fetch-site");
    }
    if headers.get(ORIGIN).is_none_or(|v| v != state.settings.public_origin.as_str()) {
        return Some("origin");
    }
    None
}

/// Raison d'un refus, journalisée sans aucune donnée de la requête.
fn refusal(state: &AppState, headers: &HeaderMap) -> Option<&'static str> {
    if let Some(reason) = foreign(state, headers) {
        return Some(reason);
    }
    let Some(nonce) = cookie_nonce(headers) else { return Some("cookie") };
    let token = headers.get("hx-csrf").and_then(|v| BASE64URL_NOPAD.decode(v.as_bytes()).ok());
    let Some(token) = token else { return Some("token") };
    let keys = std::iter::once(&state.settings.csrf_key).chain(state.settings.csrf_key_previous.as_ref());
    // `verify_slice` compare en temps constant.
    let session = session_hash(headers);
    let valid = keys.filter_map(|key| mac(key, &nonce, session.as_ref())).any(|m| m.verify_slice(&token).is_ok());
    (!valid).then_some("token")
}

pub(crate) async fn guard(State(state): State<AppState>, req: Request, next: Next) -> Response {
    if matches!(*req.method(), Method::GET | Method::HEAD) {
        return next.run(req).await;
    }
    match refusal(&state, req.headers()) {
        None => next.run(req).await,
        Some(reason) => {
            tracing::warn!(reason, "requête refusée par la protection CSRF");
            // Dit au script qu'il faut relire la page, pas qu'un droit manque (`waqf-htmx.js`).
            (StatusCode::FORBIDDEN, [("X-Waqf-Refused", "csrf")]).into_response()
        }
    }
}
