//! Enrôlement de la première passkey depuis un lien d'invitation (P0-T8a, ADR 0008).
//! L'état de webauthn-rs entre les options et la réponse de l'authentificateur reste en mémoire : borné, expiré après
//! `limits::ENROLMENT_VALIDITY`, jamais sérialisé (pas de fonction `danger-allow-state-serialisation`).

use askama::Template;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::ports::SecretRng;
use domain::{AgentId, DisplayName, limits};
use serde::Deserialize;
use serde_json::json;
use store::invitations::{self, InvitationError, TokenHash, UsableInvitation};
use store::recovery::{self, CodesOwner};
use webauthn_rs::prelude::{PasskeyRegistration, RegisterPublicKeyCredential};

use crate::assets;
use crate::invitation::invitation_token_hash;
use crate::os_rng::OsSecretRng;
use crate::recovery_code::RecoveryCodes;
use crate::{AppState, i18n, no_store, render, with_csrf};

/// Inscription en cours : état webauthn-rs, identifiant du futur agent et nom choisi.
pub(crate) struct Enrolment {
    registration: PasskeyRegistration,
    agent_id: AgentId,
    display_name: DisplayName,
}

#[derive(Template)]
#[template(path = "invitation.html")]
struct InvitationPage<'a> {
    tr: i18n::Tr<'a>,
    csrf_token: String,
    email: String,
    name_max: usize,
}

#[derive(Template)]
#[template(path = "invitation_invalid.html")]
struct InvalidPage<'a> {
    tr: i18n::Tr<'a>,
    csrf_token: String,
}

/// Invitation utilisable pour ce jeton. `Ok(None)` couvre ensemble : mal formé, inconnu, utilisé, expiré.
async fn usable(state: &AppState, token: &str) -> Result<Option<(TokenHash, UsableInvitation)>, InvitationError> {
    let Some(hash) = invitation_token_hash(token) else { return Ok(None) };
    let mut conn = state.pool.acquire().await?;
    Ok(invitations::peek(&mut conn, &hash, state.clock.now()).await?.map(|inv| (hash, inv)))
}

fn failure(error: &InvitationError) -> Response {
    tracing::error!(%error, "invitation : erreur interne");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

/// Même réponse pour tout jeton non utilisable : la page ne révèle pas si un jeton a existé.
fn invalid(state: &AppState, headers: &HeaderMap) -> Response {
    let mut res = with_csrf(state, headers, |tr, csrf_token| render(&InvalidPage { tr, csrf_token }));
    *res.status_mut() = StatusCode::NOT_FOUND;
    res
}

pub(crate) async fn page(State(state): State<AppState>, Path(token): Path<String>, headers: HeaderMap) -> Response {
    match usable(&state, &token).await {
        Ok(Some((_, inv))) => with_csrf(&state, &headers, |tr, csrf_token| {
            let email = inv.email().as_str().to_owned();
            render(&InvitationPage { tr, csrf_token, email, name_max: limits::AGENT_DISPLAY_NAME_MAX_CHARS })
        }),
        Ok(None) => invalid(&state, &headers),
        Err(error) => failure(&error),
    }
}

#[derive(Deserialize)]
pub(crate) struct OptionsRequest {
    display_name: String,
}

pub(crate) async fn options(
    State(state): State<AppState>,
    Path(token): Path<String>,
    headers: HeaderMap,
    Json(req): Json<OptionsRequest>,
) -> Response {
    let (hash, inv) = match usable(&state, &token).await {
        Ok(Some(found)) => found,
        Ok(None) => return invalid(&state, &headers),
        Err(error) => return failure(&error),
    };
    let Ok(name) = DisplayName::parse(&req.display_name) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let mut random = [0; 16];
    let user = OsSecretRng.fill_secret(&mut random).ok().map(|()| uuid::Builder::from_random_bytes(random).into_uuid());
    let Some((user, agent_id)) = user.and_then(|u| AgentId::from_uuid(u).ok().map(|id| (u, id))) else {
        tracing::error!("aléa secret indisponible : enrôlement impossible");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let Ok((mut challenge, registration)) =
        state.webauthn.start_passkey_registration(user, inv.email().as_str(), name.as_str(), None)
    else {
        tracing::error!("webauthn : options d'enrôlement impossibles");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let enrolment = Enrolment { registration, agent_id, display_name: name };
    if !state.pending.put(hash, enrolment, state.clock.now()) {
        tracing::warn!("trop d'enrôlements en cours : demande refusée");
        return crate::login::translated(&state, &headers, StatusCode::SERVICE_UNAVAILABLE, "invitation-busy");
    }
    challenge.public_key.rp.name = state.i18n.negotiate(&headers).app_name();
    no_store(Json(challenge).into_response())
}

pub(crate) async fn passkey(
    State(state): State<AppState>,
    Path(token): Path<String>,
    headers: HeaderMap,
    Json(credential): Json<RegisterPublicKeyCredential>,
) -> Response {
    let now = state.clock.now();
    let Some(hash) = invitation_token_hash(&token) else { return invalid(&state, &headers) };
    let Some(enrolment) = state.pending.take(&hash, now) else { return invalid(&state, &headers) };
    let Ok(passkey) = state.webauthn.finish_passkey_registration(&credential, &enrolment.registration) else {
        tracing::warn!("webauthn : réponse d'authentificateur refusée");
        return StatusCode::BAD_REQUEST.into_response();
    };
    let (Ok(passkey_json), Some(codes)) = (serde_json::to_string(&passkey), RecoveryCodes::generate()) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    // Agent, passkey et codes de récupération dans la même transaction ; les codes vont à l'agent créé (`NewAgent`).
    let saved = async {
        let mut tx = state.pool.begin().await?;
        let inv = invitations::accept(&mut tx, &hash, now).await?;
        let (id, name) = (enrolment.agent_id, &enrolment.display_name);
        let new =
            store::agents::create_with_passkey(&mut tx, inv, id, name, passkey.cred_id(), &passkey_json, now).await?;
        if !recovery::replace(&mut tx, CodesOwner::NewAgent(&new), codes.hashes(), now).await? {
            return Err(InvitationError::RecoveryCodes(store::sessions::SessionError::Corrupt));
        }
        tx.commit().await?;
        Ok::<(), InvitationError>(())
    };
    match saved.await {
        // Seule fois où les codes sont montrés : réponse jamais gardée en cache, jamais journalisée.
        Ok(()) => no_store((StatusCode::CREATED, Json(json!({ "recovery_codes": codes.shown() }))).into_response()),
        Err(
            InvitationError::Unknown
            | InvitationError::AlreadyUsed
            | InvitationError::Expired
            | InvitationError::Revoked,
        ) => invalid(&state, &headers),
        Err(error) => failure(&error),
    }
}

#[cfg(test)]
mod tests {
    use crate::pending::Pending;
    use domain::{Timestamp, limits};
    use store::invitations::TokenHash;

    fn key(n: u8) -> TokenHash {
        TokenHash::of_token(&[n; 32])
    }

    #[test]
    fn ac_p0_t8a_enrolment_state_bounded_and_expires() {
        let start = Timestamp::EPOCH;
        let pending = Pending::new(limits::ENROLMENT_VALIDITY, limits::ENROLMENT_PENDING_MAX);
        for i in 0..limits::ENROLMENT_PENDING_MAX {
            assert!(pending.put(key(u8::try_from(i).unwrap()), i, start));
        }
        assert!(!pending.put(key(255), 0, start), "table pleine : refus clair");
        assert!(pending.put(key(0), 100, start), "la même invitation peut recommencer");
        assert_eq!(pending.take(&key(1), start), Some(1), "aucune inscription d'un autre invité n'a été évincée");

        let expiry = start.checked_add(limits::ENROLMENT_VALIDITY).unwrap();
        assert_eq!(pending.take(&key(2), expiry), None, "expiré au bout de 5 min");
        assert!(pending.put(key(255), 0, expiry), "les inscriptions expirées sont purgées");
        assert_eq!(pending.take(&key(255), expiry), Some(0));
        assert_eq!(pending.take(&key(255), expiry), None, "un état ne sert qu'une fois");
    }
}
