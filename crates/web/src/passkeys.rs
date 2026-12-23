//! Mes passkeys (relecture de sécurité de P0, M3 ; SPEC F-AUTH-6) : liste avec la date du dernier usage, et retrait
//! d'une passkey perdue ou volée derrière une ré-authentification pour cette action (jeton `X-Waqf-Reauth`). Jamais
//! la dernière ; les autres sessions de l'agent tombent avec elle.

use askama::Template;
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use data_encoding::BASE64URL_NOPAD;
use serde::Deserialize;
use serde_json::json;
use store::passkeys::{self, Removal};
use store::sessions::{self, ReauthPurpose, SessionError};

use crate::login::{failure, refused};
use crate::reauth::presented;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_csrf};

/// Ligne de la liste : identifiant en base64url (attribut), libellé et dates déjà formatés.
struct Item {
    id: String,
    label: String,
    created: String,
    last_used: String,
}

#[derive(Template)]
#[template(path = "passkeys.html")]
struct PasskeysPage<'a> {
    tr: i18n::Tr<'a>,
    csrf_token: String,
    purpose: &'static str,
    items: Vec<Item>,
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
) -> Response {
    let found = async { passkeys::list(&mut *state.pool.acquire().await?, principal.agent()).await };
    let listed = match found.await {
        Ok(listed) => listed,
        Err(error) => return failure(&error),
    };
    let items = listed
        .into_iter()
        .map(|p| Item {
            id: BASE64URL_NOPAD.encode(&p.credential_id),
            label: p.label,
            created: p.created,
            last_used: p.last_used.unwrap_or_else(|| "—".to_owned()),
        })
        .collect();
    with_csrf(&state, &headers, |tr, csrf_token| {
        render(&PasskeysPage { tr, csrf_token, purpose: "remove_passkey", items })
    })
}

#[derive(Deserialize)]
pub(crate) struct RemoveRequest {
    credential_id: String,
}

pub(crate) async fn remove(
    State(state): State<AppState>,
    Signed { session: hash, principal }: Signed,
    headers: HeaderMap,
    Json(req): Json<RemoveRequest>,
) -> Response {
    let Ok(credential_id) = BASE64URL_NOPAD.decode(req.credential_id.as_bytes()) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let now = state.clock.now();
    let done = async {
        let Some(token) = presented(&headers, ReauthPurpose::RemovePasskey) else { return Ok(None) };
        let mut tx = state.pool.begin().await?;
        if !sessions::consume_reauth(&mut tx, &hash, principal.agent(), &token, now).await? {
            return Ok(None);
        }
        // Les sessions avant le journal d'audit, comme une déconnexion : l'inverse finirait en interblocage. Un retrait
        // refusé n'est pas validé : aucune session n'est alors fermée.
        sessions::revoke_others(&mut tx, &hash, &principal, now).await?;
        let removal = passkeys::remove(&mut tx, principal.agent(), &credential_id, now).await?;
        if removal == Removal::Removed {
            tx.commit().await?;
        }
        Ok::<_, SessionError>(Some(removal))
    };
    match done.await {
        Ok(Some(Removal::Removed)) => no_store(Json(json!({ "removed": true })).into_response()),
        Ok(Some(Removal::Last)) => StatusCode::CONFLICT.into_response(),
        Ok(Some(Removal::NotFound)) => StatusCode::NOT_FOUND.into_response(),
        Ok(None) => refused(&state, &headers),
        Err(error) => failure(&error),
    }
}
