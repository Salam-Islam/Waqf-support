//! Connexion par code de récupération (P0-T8b3b2, SPEC F-AUTH-3, AC-AUTH-4) : ouvre une session « recovery » de
//! 15 min, qui ne sert qu'à ajouter une passkey. Limites : celle de la connexion par IP, puis
//! `limits::RECOVERY_MAX_ATTEMPTS_PER_IP_AND_ACCOUNT` par couple (IP, adresse), comptées sur une empreinte HMAC (jamais
//! l'adresse en clair), avant toute lecture du code. Jamais par adresse seule (audit du 9 déc. 2026, M5). Même refus pour une adresse inconnue, un code faux, utilisé ou mal formé.

use std::net::SocketAddr;

use axum::Json;
use axum::extract::connect_info::ConnectInfo;
use axum::extract::{Extension, State};
use axum::http::header::SET_COOKIE;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::EmailAddress;
use domain::audit::IpHash;
use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use serde_json::json;
use sha2::Sha256;
use store::recovery::{self, RecoveryCodeHash, RecoveryLogin};
use store::sessions::SessionError;

use crate::login::{failure, gate, gate_refused, refused};
use crate::rate_limit::Verdict;
use crate::recovery_code::parse_code;
use crate::session::{new_session_token, session_cookie, session_hash};
use crate::settings::IpHashKey;
use crate::{AppState, no_store};

/// Page où la session « recovery » mène : l'ajout d'une passkey.
const ADD_PASSKEY_PATH: &str = "/passkeys/new";

/// Empreinte du couple (IP, adresse, casse ignorée) pour la limite, avec séparation de domaine. L'empreinte d'IP a une
/// taille fixe : aucune ambiguïté entre les deux parties.
fn ip_account_key(key: &IpHashKey, ip: &IpHash, email: &EmailAddress) -> Option<[u8; 32]> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).ok()?;
    mac.update(b"waqf:recovery-ip-account:");
    mac.update(ip.as_bytes());
    mac.update(email.as_str().to_lowercase().as_bytes());
    Some(mac.finalize().into_bytes().into())
}

#[derive(Deserialize)]
pub(crate) struct RecoveryRequest {
    email: String,
    code: String,
}

pub(crate) async fn recover(
    State(state): State<AppState>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(req): Json<RecoveryRequest>,
) -> Response {
    let ip_hash = match gate(&state, &headers, peer) {
        Ok(hash) => hash,
        Err(status) => return gate_refused(&state, &headers, status),
    };
    let now = state.clock.now();
    let Ok(email) = EmailAddress::parse(&req.email) else { return refused(&state, &headers) };
    let Some(pair) = ip_account_key(&state.settings.ip_hash_key, &ip_hash, &email) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if state.login.recovery_pairs.hit(pair, now) != Verdict::Allowed {
        return gate_refused(&state, &headers, StatusCode::TOO_MANY_REQUESTS);
    }
    let Some(code) = parse_code(&req.code) else { return refused(&state, &headers) };
    let Ok((token, new_session)) = new_session_token() else {
        tracing::error!("aléa secret indisponible : session non créée");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let code = RecoveryCodeHash::of_code(&code);
    let old_session = session_hash(&headers);
    let login = RecoveryLogin {
        email: &email,
        code: &code,
        new_session: &new_session,
        old_session: old_session.as_ref(),
        ip_hash,
    };
    let used = async {
        let mut tx = state.pool.begin().await?;
        let found = recovery::consume(&mut tx, login, now).await?;
        tx.commit().await?;
        Ok::<_, SessionError>(found)
    };
    match used.await {
        Ok(Some(_)) => {
            let body = json!({ "next": ADD_PASSKEY_PATH });
            no_store(([(SET_COOKIE, session_cookie(&token))], Json(body)).into_response())
        }
        Ok(None) => refused(&state, &headers),
        Err(error) => failure(&error),
    }
}
