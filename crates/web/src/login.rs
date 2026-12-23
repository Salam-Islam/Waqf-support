//! Connexion par passkey (P0-T8b2b, SPEC F-AUTH-1, ADR 0008, SECURITY §3) : adresse email d'abord, puis signature.
//! Anti-énumération : pour une adresse inconnue, défi factice avec des identifiants de passkey stables, dérivés par HMAC
//! de l'adresse (générateur de webauthn-rs) ; même forme de réponse et même échec final. Tentatives limitées par IP.

use std::net::SocketAddr;

use askama::Template;
use axum::Json;
use axum::extract::connect_info::ConnectInfo;
use axum::extract::{Extension, State};
use axum::http::header::SET_COOKIE;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use data_encoding::{BASE64URL_NOPAD, HEXLOWER_PERMISSIVE};
use domain::audit::IpHash;
use domain::ports::SecretRng;
use domain::{AgentId, EmailAddress, limits};
use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;
use store::sessions::{self, Login, SessionError};
use webauthn_rs::fake::{FakePasskeyDistribution, WebauthnFakeCredentialGenerator};
use webauthn_rs::prelude::{Passkey, PasskeyAuthentication, PublicKeyCredential, WebauthnError};

use crate::client_ip::{client_ip, ip_hash, ip_prefix_hash};
use crate::os_rng::OsSecretRng;
use crate::pending::Pending;
use crate::rate_limit::{RateLimiter, Verdict};
use crate::session::{new_session_token, session_cookie, session_hash};
use crate::settings::IpHashKey;
use crate::{AppState, assets, i18n, no_store, render, with_csrf};

/// Délai laissé à l'authentificateur, le même que celui de webauthn-rs (`DEFAULT_AUTHENTICATOR_TIMEOUT`).
const AUTHENTICATOR_TIMEOUT_MS: u64 = 300_000;
const LOGIN_ID_BYTES: usize = 16;
const CHALLENGE_BYTES: usize = 32;

enum LoginState {
    Real { agent: AgentId, passkeys: Vec<Passkey>, auth: PasskeyAuthentication },
    Decoy,
}

/// État partagé de la connexion : cérémonies en cours, limiteur, générateur d'identifiants factices.
pub(crate) struct LoginContext {
    pending: Pending<[u8; LOGIN_ID_BYTES], LoginState>,
    pub(crate) limiter: RateLimiter<IpHash>,
    /// Seconde limite, par réseau (/48 en IPv6, /24 en IPv4).
    prefixes: RateLimiter<IpHash>,
    pub(crate) recovery_pairs: RateLimiter<[u8; 32]>,
    fake: WebauthnFakeCredentialGenerator<FakePasskeyDistribution>,
    rp_id: String,
}

impl LoginContext {
    /// La clé des identifiants factices est dérivée de `ip_hash_key` (séparation de domaine) : pas de secret de plus.
    pub(crate) fn new(key: &IpHashKey, rp_id: String) -> Option<Self> {
        let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).ok()?;
        mac.update(b"waqf:webauthn-fake-credentials");
        let fake = WebauthnFakeCredentialGenerator::new(&mac.finalize().into_bytes()).ok()?;
        let pending = Pending::new(limits::LOGIN_CHALLENGE_VALIDITY, limits::LOGIN_PENDING_MAX);
        let recovery_pairs = RateLimiter::recovery_ip_account();
        let (limiter, prefixes) = (RateLimiter::login(), RateLimiter::login_prefix());
        Some(Self { pending, limiter, prefixes, recovery_pairs, fake, rp_id })
    }
}

/// Chemin de retour après connexion : relatif seulement (un seul `/` au début, ni `\`, ni caractère de contrôle,
/// `limits::LOGIN_NEXT_MAX_BYTES` au plus), sinon l'accueil. Jamais de redirection ouverte.
#[must_use]
pub fn safe_next(next: &str) -> &str {
    let relative = next.starts_with('/') && !next.starts_with("//");
    let clean = !next.contains('\\') && !next.chars().any(char::is_control);
    if relative && clean && next.len() <= limits::LOGIN_NEXT_MAX_BYTES { next } else { "/" }
}

#[derive(Template)]
#[template(path = "login.html")]
struct LoginPage<'a> {
    tr: i18n::Tr<'a>,
    csrf_token: String,
    next: String,
}

pub(crate) async fn page(State(state): State<AppState>, uri: Uri, headers: HeaderMap) -> Response {
    let query = uri.query().unwrap_or("");
    let next = url::form_urlencoded::parse(query.as_bytes()).find(|(k, _)| k == "next").map(|(_, v)| v);
    let next = safe_next(next.as_deref().unwrap_or("/")).to_owned();
    with_csrf(&state, &headers, |tr, csrf_token| render(&LoginPage { tr, csrf_token, next }))
}

/// Une tentative de plus pour l'IP du client et son réseau. Sans IP sûre : 400 ; au-delà d'une limite : 429, toujours
/// le même.
pub(crate) fn gate(
    state: &AppState,
    headers: &HeaderMap,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
) -> Result<IpHash, StatusCode> {
    let peer = peer.map(|Extension(ConnectInfo(addr))| addr);
    let ip = client_ip(&state.settings.client_ip, headers, peer).ok_or(StatusCode::BAD_REQUEST)?;
    let key = &state.settings.ip_hash_key;
    let (Some(hash), Some(prefix)) = (ip_hash(key, ip), ip_prefix_hash(key, ip)) else {
        return Err(StatusCode::INTERNAL_SERVER_ERROR);
    };
    let now = state.clock.now();
    // Le réseau ne compte que les tentatives que son IP pouvait faire : une IP déjà bloquée n'use pas sa limite.
    if state.login.limiter.hit(hash, now) == Verdict::Allowed
        && state.login.prefixes.hit(prefix, now) == Verdict::Allowed
    {
        Ok(hash)
    } else {
        Err(StatusCode::TOO_MANY_REQUESTS)
    }
}

/// Message traduit dans la langue du visiteur (jamais d'information de plus que le statut).
pub(crate) fn translated(state: &AppState, headers: &HeaderMap, status: StatusCode, id: &str) -> Response {
    (status, state.i18n.negotiate(headers).msg(id)).into_response()
}

pub(crate) fn gate_refused(state: &AppState, headers: &HeaderMap, status: StatusCode) -> Response {
    if status == StatusCode::TOO_MANY_REQUESTS {
        return translated(state, headers, status, "login-too-many");
    }
    status.into_response()
}

pub(crate) fn failure(error: &SessionError) -> Response {
    tracing::error!(%error, "connexion : erreur interne");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

/// Même réponse pour tout échec de vérification : adresse inconnue, cérémonie expirée, signature fausse.
pub(crate) fn refused(state: &AppState, headers: &HeaderMap) -> Response {
    translated(state, headers, StatusCode::UNAUTHORIZED, "login-refused")
}

/// Défi factice, de même forme que celui de webauthn-rs, avec des identifiants stables pour cette adresse.
fn decoy(login: &LoginContext, email: &EmailAddress) -> Option<Value> {
    let email = email.as_str().to_lowercase();
    // Le générateur renvoie parfois une liste vide (comptes sans passkey ailleurs) : jamais ici, où tout agent en a une.
    let ids = (0u8..4)
        .find_map(|n| login.fake.generate(&[email.as_bytes(), &[n]].concat()).ok().filter(|ids| !ids.is_empty()))?;
    let mut challenge = [0; CHALLENGE_BYTES];
    OsSecretRng.fill_secret(&mut challenge).ok()?;
    let allow: Vec<Value> =
        ids.iter().map(|id| json!({ "type": "public-key", "id": BASE64URL_NOPAD.encode(id) })).collect();
    Some(json!({ "publicKey": {
        "challenge": BASE64URL_NOPAD.encode(&challenge),
        "timeout": AUTHENTICATOR_TIMEOUT_MS,
        "rpId": login.rp_id,
        "allowCredentials": allow,
        "userVerification": "required",
    }}))
}

/// Passkeys enregistrées que cette version sait relire. Une passkey illisible (format changé par une mise à jour)
/// empêche de se connecter avec elle : le journal le dit, sans dire de qui.
pub(crate) fn readable(stored: &[String]) -> Vec<Passkey> {
    let passkeys: Vec<Passkey> = stored.iter().filter_map(|json| serde_json::from_str(json).ok()).collect();
    if passkeys.len() < stored.len() {
        tracing::warn!(nombre = stored.len() - passkeys.len(), "passkey enregistrée illisible : ignorée");
    }
    passkeys
}

/// Vraies options, sans les indications de transport, que le défi factice ne peut pas imiter.
fn real(state: &AppState, agent: AgentId, stored: &[String]) -> Option<(Value, LoginState)> {
    let passkeys = readable(stored);
    let (challenge, auth) = state.webauthn.start_passkey_authentication(&passkeys).ok()?;
    let mut options = serde_json::to_value(challenge).ok()?;
    for credential in options.pointer_mut("/publicKey/allowCredentials")?.as_array_mut()? {
        credential.as_object_mut()?.remove("transports");
    }
    Some((options, LoginState::Real { agent, passkeys, auth }))
}

#[derive(Deserialize)]
pub(crate) struct OptionsRequest {
    email: String,
}

pub(crate) async fn options(
    State(state): State<AppState>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(req): Json<OptionsRequest>,
) -> Response {
    let owner = match gate(&state, &headers, peer) {
        Ok(owner) => owner,
        Err(status) => return gate_refused(&state, &headers, status),
    };
    let Ok(email) = EmailAddress::parse(&req.email) else { return StatusCode::UNPROCESSABLE_ENTITY.into_response() };
    let account = async {
        let mut conn = state.pool.acquire().await?;
        store::passkeys::for_login(&mut conn, &email).await
    };
    let found = match account.await {
        Ok(Some(account)) => real(&state, account.agent, &account.passkeys),
        Ok(None) => decoy(&state.login, &email).map(|options| (options, LoginState::Decoy)),
        Err(error) => return failure(&error),
    };
    let mut id = [0; LOGIN_ID_BYTES];
    let (Some((mut options, login)), Ok(())) = (found, OsSecretRng.fill_secret(&mut id)) else {
        tracing::error!("webauthn : options de connexion impossibles");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if !state.login.pending.put_capped(owner, id, login, state.clock.now()) {
        tracing::warn!("trop de connexions en cours : demande refusée");
        return translated(&state, &headers, StatusCode::SERVICE_UNAVAILABLE, "login-busy");
    }
    if let Some(map) = options.as_object_mut() {
        map.insert("login_id".to_owned(), Value::from(HEXLOWER_PERMISSIVE.encode(&id)));
    }
    no_store(Json(options).into_response())
}

#[derive(Deserialize)]
pub(crate) struct FinishRequest {
    login_id: String,
    next: String,
    credential: PublicKeyCredential,
}

pub(crate) async fn finish(
    State(state): State<AppState>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(req): Json<FinishRequest>,
) -> Response {
    let ip_hash = match gate(&state, &headers, peer) {
        Ok(hash) => hash,
        Err(status) => return gate_refused(&state, &headers, status),
    };
    let now = state.clock.now();
    let id = HEXLOWER_PERMISSIVE.decode(req.login_id.as_bytes()).ok().and_then(|id| id.try_into().ok());
    let Some(LoginState::Real { agent, mut passkeys, auth }) = id.and_then(|id| state.login.pending.take(&id, now))
    else {
        return refused(&state, &headers);
    };
    let result = match state.webauthn.finish_passkey_authentication(&req.credential, &auth) {
        Ok(result) => result,
        Err(WebauthnError::CredentialPossibleCompromise) => {
            tracing::warn!("compteur de signatures en recul (passkey peut-être copiée) : connexion refusée");
            let audited =
                async { sessions::counter_regression(&mut *state.pool.acquire().await?, agent, ip_hash).await };
            if let Err(error) = audited.await {
                tracing::error!(%error, "recul du compteur : audit impossible");
            }
            return refused(&state, &headers);
        }
        Err(_) => return refused(&state, &headers),
    };
    let Some(passkey) = passkeys.iter_mut().find(|p| p.cred_id() == result.cred_id()) else {
        return refused(&state, &headers);
    };
    let changed = passkey.update_credential(&result) == Some(true);
    let passkey_json = if changed { serde_json::to_string(passkey).ok() } else { None };
    let Ok((token, new_session)) = new_session_token() else {
        tracing::error!("aléa secret indisponible : session non créée");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let old_session = session_hash(&headers);
    let login = Login {
        agent,
        credential_id: passkey.cred_id(),
        passkey_json: passkey_json.as_deref(),
        new_session: &new_session,
        old_session: old_session.as_ref(),
        ip_hash,
    };
    let saved = async {
        let mut tx = state.pool.begin().await?;
        let done = sessions::login(&mut tx, login, now).await?;
        tx.commit().await?;
        Ok::<_, SessionError>(done)
    };
    match saved.await {
        Ok(Some(done)) => {
            let body = json!({ "next": safe_next(&req.next), "reminder": done.remind_second_passkey });
            no_store(([(SET_COOKIE, session_cookie(&token))], Json(body)).into_response())
        }
        Ok(None) => refused(&state, &headers),
        Err(error) => failure(&error),
    }
}
