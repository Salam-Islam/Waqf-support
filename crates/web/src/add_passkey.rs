//! Ajout d'une passkey à son propre compte (P0-T8b3b2, SPEC F-AUTH-3) : avec la session « recovery » ouverte par un
//! code de récupération, seule chose qu'elle permet (`authn::can_add_passkey`), ou depuis une session complète
//! ré-authentifiée (P0-T8b4c), ré-authentification consommée par l'ajout. Au plus `limits::PASSKEYS_PER_AGENT_MAX`
//! passkeys ; une session « recovery » est ensuite remplacée par une session complète, et peut retirer d'un coup les
//! autres passkeys du compte (relecture de sécurité de P0, M3).

use askama::Template;
use axum::Json;
use axum::extract::{FromRequestParts, State};
use axum::http::header::SET_COOKIE;
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use domain::authz::Principal;
use domain::limits;
use serde_json::{Value, json};
use store::passkeys::{self, PasskeyCap};
use store::sessions::{self, ReauthPurpose, SessionError, SessionHash, SessionKind};
use webauthn_rs::prelude::{CredentialID, RegisterPublicKeyCredential};

use crate::inbox::Nav;
use crate::login::refused;
use crate::reauth::presented;
use crate::session::{Signed, new_session_token, session_cookie, session_hash};
use crate::{AppState, assets, i18n, no_store, render, with_csrf, with_nav};

#[derive(Template)]
#[template(path = "add_passkey.html")]
struct RecoveryAddPage<'a> {
    tr: i18n::Tr<'a>,
    csrf_token: String,
    /// Lu par le formulaire de ré-authentification, que cette page ne montre pas.
    purpose: &'static str,
}

/// La même depuis « Mon compte et sécurité » : la navigation, et d'abord la ré-authentification.
#[derive(Template)]
#[template(path = "add_passkey_signed.html")]
struct AddPasskeyPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    /// Action visée par la ré-authentification.
    purpose: &'static str,
}

/// Droit d'ajout de la session du cookie, vérifié par `authn` à chaque requête : une session complète ne l'a que
/// derrière une ré-authentification récente, sinon une session volée suffirait à ajouter la passkey d'un attaquant.
/// Rendu avec l'empreinte de cette session.
async fn allowed(state: &AppState, headers: &HeaderMap) -> Result<Option<Adding>, SessionError> {
    let Some(hash) = session_hash(headers) else { return Ok(None) };
    let mut conn = state.pool.acquire().await?;
    let can = authn::can_add_passkey(&mut conn, &hash, state.clock.now()).await?;
    Ok(can.map(|can| Adding { can, session: hash }))
}

/// Ce droit, exigé par les deux temps de l'ajout ; sans lui, la page redemande la confirmation, ou la connexion.
pub(crate) struct Adding {
    can: authn::CanAddPasskey,
    session: SessionHash,
}

impl FromRequestParts<AppState> for Adding {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        match allowed(state, &parts.headers).await {
            Ok(Some(can)) => Ok(can),
            // Session valable, mais confirmation absente ou expirée : ce n'est pas la session qui est en cause.
            Ok(None) => Err(match Signed::from_request_parts(parts, state).await {
                Ok(_) => refused(state, &parts.headers),
                Err(unsigned) => unsigned,
            }),
            Err(error) => Err(failure(&error)),
        }
    }
}

/// Qui ouvre la page : une session « recovery », ou une session complète, qui se ré-authentifiera d'abord.
pub(crate) enum Opening {
    Recovery,
    Full(Principal),
}

impl FromRequestParts<AppState> for Opening {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        match allowed(state, &parts.headers).await {
            Ok(Some(Adding { can, .. })) if can.kind() == SessionKind::Recovery => Ok(Self::Recovery),
            Ok(_) => Signed::from_request_parts(parts, state).await.map(|signed| Self::Full(signed.principal)),
            Err(error) => Err(failure(&error)),
        }
    }
}

fn failure(error: &SessionError) -> Response {
    tracing::error!(%error, "ajout de passkey : erreur interne");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

pub(crate) async fn page(State(state): State<AppState>, opening: Opening, headers: HeaderMap) -> Response {
    let purpose = "add_passkey";
    match opening {
        Opening::Recovery => {
            with_csrf(&state, &headers, |tr, csrf_token| render(&RecoveryAddPage { tr, csrf_token, purpose }))
        }
        // Toujours la confirmation d'abord : le jeton qu'elle donne ne vit que dans la page (H1).
        Opening::Full(principal) => {
            with_nav(&state, &headers, &principal, "/passkeys", |tr, csrf_token, nav| {
                render(&AddPasskeyPage { tr, nav, csrf_token, purpose })
            })
            .await
        }
    }
}

pub(crate) async fn options(
    State(state): State<AppState>,
    Adding { can, .. }: Adding,
    headers: HeaderMap,
    Json(_): Json<Value>,
) -> Response {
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
    let existing: Vec<CredentialID> =
        crate::login::readable(&who.passkeys).iter().map(|p| p.cred_id().clone()).collect();
    let uuid = can.agent().as_uuid();
    let started = state.webauthn.start_passkey_registration(uuid, &who.email, &who.display_name, Some(existing));
    let Ok((mut challenge, registration)) = started else {
        tracing::error!("webauthn : options d'ajout de passkey impossibles");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if !state.adding.put(can.agent(), registration, state.clock.now()) {
        tracing::warn!("trop d'ajouts de passkey en cours : demande refusée");
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    challenge.public_key.rp.name = state.i18n.negotiate(&headers).app_name();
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
    Adding { can, session: old }: Adding,
    headers: HeaderMap,
    uri: Uri,
    Json(credential): Json<RegisterPublicKeyCredential>,
) -> Response {
    let now = state.clock.now();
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
        // Les sessions avant le journal d'audit (`passkeys::add`), comme une déconnexion : pas d'interblocage.
        if rotate && !sessions::upgrade_recovery(&mut tx, &old, &new, can.agent(), now).await? {
            return Ok(false);
        }
        let cap = if remove_others { PasskeyCap::ReplacingOthers } else { PasskeyCap::Enforced };
        if !passkeys::add(&mut tx, can.agent(), passkey.cred_id(), &json, now, cap).await? {
            return Ok(false);
        }
        if remove_others {
            passkeys::remove_others(&mut tx, can.agent(), passkey.cred_id(), now).await?;
        }
        tx.commit().await?;
        Ok::<_, SessionError>(true)
    };
    match saved.await {
        Ok(true) if rotate => {
            no_store(([(SET_COOKIE, session_cookie(&token))], Json(json!({ "next": "/" }))).into_response())
        }
        // Ajoutée depuis « Mon compte et sécurité » : retour là où elle se voit.
        Ok(true) => no_store(Json(json!({ "next": "/passkeys" })).into_response()),
        Ok(false) => StatusCode::CONFLICT.into_response(),
        Err(error) => failure(&error),
    }
}
