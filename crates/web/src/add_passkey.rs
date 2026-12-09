//! Ajout d'une passkey à son propre compte (P0-T8b3b2, SPEC F-AUTH-3) : avec la session « recovery » ouverte par un
//! code de récupération, seule chose qu'elle permet (`authn::can_add_passkey`), ou depuis une session complète
//! ré-authentifiée (P0-T8b4c), ré-authentification consommée par l'ajout. Au plus `limits::PASSKEYS_PER_AGENT_MAX`
//! passkeys ; une session « recovery » est ensuite remplacée par une session complète, et peut retirer d'un coup les
//! autres passkeys du compte (relecture de sécurité de P0, M3).

use askama::Template;
use axum::Json;
use axum::extract::State;
use axum::http::header::{LOCATION, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use domain::limits;
use serde_json::{Value, json};
use store::passkeys::{self, PasskeyCap};
use store::sessions::{self, ReauthPurpose, SessionError, SessionKind};
use webauthn_rs::prelude::{CredentialID, Passkey, RegisterPublicKeyCredential};

use crate::reauth::presented;
use crate::session::{new_session_token, session_cookie, session_hash, signed_in};
use crate::{AppState, assets, i18n, no_store, render, with_csrf};

#[derive(Template)]
#[template(path = "add_passkey.html")]
struct AddPasskeyPage<'a> {
    tr: i18n::Tr<'a>,
    csrf_token: String,
    /// Session complète : la page demande d'abord la ré-authentification.
    reauth: bool,
    /// Action visée par la ré-authentification.
    purpose: &'static str,
}

/// Droit d'ajout de la session du cookie, vérifié par `authn` à chaque requête : une session complète ne l'a que
/// derrière une ré-authentification récente, sinon une session volée suffirait à ajouter la passkey d'un attaquant.
async fn allowed(state: &AppState, headers: &HeaderMap) -> Result<Option<authn::CanAddPasskey>, SessionError> {
    let Some(hash) = session_hash(headers) else { return Ok(None) };
    let mut conn = state.pool.acquire().await?;
    authn::can_add_passkey(&mut conn, &hash, state.clock.now()).await
}

fn failure(error: &SessionError) -> Response {
    tracing::error!(%error, "ajout de passkey : erreur interne");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

pub(crate) async fn page(State(state): State<AppState>, headers: HeaderMap) -> Response {
    // Session complète : toujours la confirmation d'abord, le jeton qu'elle donne ne vit que dans la page (H1).
    let reauth = match allowed(&state, &headers).await {
        Ok(Some(can)) if can.kind() == SessionKind::Recovery => false,
        Ok(_) => match signed_in(&state, &headers).await {
            Ok(Some(_)) => true,
            Ok(None) => {
                return (StatusCode::SEE_OTHER, [(LOCATION, HeaderValue::from_static("/login"))]).into_response();
            }
            Err(error) => return failure(&error),
        },
        Err(error) => return failure(&error),
    };
    with_csrf(&state, &headers, |tr, csrf_token| {
        render(&AddPasskeyPage { tr, csrf_token, reauth, purpose: "add_passkey" })
    })
}

pub(crate) async fn options(State(state): State<AppState>, headers: HeaderMap, Json(_): Json<Value>) -> Response {
    let can = match allowed(&state, &headers).await {
        Ok(Some(can)) => can,
        Ok(None) => return StatusCode::UNAUTHORIZED.into_response(),
        Err(error) => return failure(&error),
    };
    let registrant = async { passkeys::registrant(&mut *state.pool.acquire().await?, can.agent()).await };
    let who = match registrant.await {
        Ok(Some(who)) => who,
        Ok(None) => return StatusCode::UNAUTHORIZED.into_response(),
        Err(error) => return failure(&error),
    };
    // En récupération, la nouvelle passkey peut remplacer toutes les autres : le plafond ne la refuse pas d'avance.
    if can.kind() == SessionKind::Full && who.passkeys.len() >= limits::PASSKEYS_PER_AGENT_MAX {
        return StatusCode::CONFLICT.into_response();
    }
    let existing: Vec<CredentialID> = who
        .passkeys
        .iter()
        .filter_map(|json| serde_json::from_str::<Passkey>(json).ok())
        .map(|p| p.cred_id().clone())
        .collect();
    let uuid = can.agent().as_uuid();
    let started = state.webauthn.start_passkey_registration(uuid, &who.email, &who.display_name, Some(existing));
    let Ok((challenge, registration)) = started else {
        tracing::error!("webauthn : options d'ajout de passkey impossibles");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if !state.adding.put(can.agent(), registration, state.clock.now()) {
        tracing::warn!("trop d'ajouts de passkey en cours : demande refusée");
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    no_store(Json(challenge).into_response())
}

/// En session « recovery » : le compte a-t-il déjà le maximum de passkeys ? (Toujours `false` en session complète.)
async fn recovery_account_full(
    state: &AppState,
    can: &authn::CanAddPasskey,
    rotate: bool,
) -> Result<bool, SessionError> {
    if !rotate {
        return Ok(false);
    }
    let who = passkeys::registrant(&mut *state.pool.acquire().await?, can.agent()).await?;
    Ok(who.is_some_and(|who| who.passkeys.len() >= limits::PASSKEYS_PER_AGENT_MAX))
}

pub(crate) async fn passkey(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
    Json(credential): Json<RegisterPublicKeyCredential>,
) -> Response {
    let now = state.clock.now();
    let (can, Some(old)) = (allowed(&state, &headers).await, session_hash(&headers)) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let can = match can {
        Ok(Some(can)) => can,
        Ok(None) => return StatusCode::UNAUTHORIZED.into_response(),
        Err(error) => return failure(&error),
    };
    let Some(registration) = state.adding.take(&can.agent(), now) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Ok(passkey) = state.webauthn.finish_passkey_registration(&credential, &registration) else {
        tracing::warn!("webauthn : réponse d'authentificateur refusée");
        return StatusCode::BAD_REQUEST.into_response();
    };
    let (Ok(json), Ok((token, new))) = (serde_json::to_string(&passkey), new_session_token()) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let rotate = can.kind() == SessionKind::Recovery;
    // Session « recovery » seulement (M3) : les autres passkeys, peut-être perdues ou volées, sont retirées avec l'ajout.
    // Compte déjà plein : retrait imposé, sinon la récupération finirait en impasse (options données, ajout refusé).
    let full = match recovery_account_full(&state, &can, rotate).await {
        Ok(full) => full,
        Err(error) => return failure(&error),
    };
    let remove_others = rotate && (full || uri.query() == Some("remove_others=1"));
    let reauth_token = presented(&headers, ReauthPurpose::AddPasskey);
    let saved = async {
        let mut tx = state.pool.begin().await?;
        // Session complète : jeton de ré-authentification pour l'ajout de passkey, consommé ici (H1).
        let consumed = match &reauth_token {
            Some(proof) => sessions::consume_reauth(&mut tx, &old, can.agent(), proof, now).await?,
            None => false,
        };
        if !rotate && !consumed {
            return Ok(false);
        }
        let cap = if remove_others { PasskeyCap::ReplacingOthers } else { PasskeyCap::Enforced };
        if !passkeys::add(&mut tx, can.agent(), passkey.cred_id(), &json, now, cap).await? {
            return Ok(false);
        }
        if remove_others {
            passkeys::remove_others(&mut tx, can.agent(), passkey.cred_id(), now).await?;
        }
        if rotate && !sessions::upgrade_recovery(&mut tx, &old, &new, can.agent(), now).await? {
            return Ok(false);
        }
        tx.commit().await?;
        Ok::<_, SessionError>(true)
    };
    match saved.await {
        Ok(true) if rotate => {
            no_store(([(SET_COOKIE, session_cookie(&token))], Json(json!({ "next": "/" }))).into_response())
        }
        Ok(true) => no_store(Json(json!({ "next": "/" })).into_response()),
        Ok(false) => StatusCode::CONFLICT.into_response(),
        Err(error) => failure(&error),
    }
}
