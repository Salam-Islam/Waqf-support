//! Nouveaux codes de récupération (P0-T8b4c2, SPEC F-AUTH-3) : depuis une session complète ré-authentifiée, dont la
//! ré-authentification (et son jeton pour cette action, en-tête `X-Waqf-Reauth`) est consommée par
//! `recovery::replace` dans la même transaction. Codes montrés une seule fois.

use askama::Template;
use axum::Json;
use axum::extract::State;
use axum::http::header::LOCATION;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use store::recovery::{self, CodesOwner};
use store::sessions::{ReauthPurpose, SessionError};

use crate::login::{failure, refused};
use crate::reauth::presented;
use crate::recovery_code::RecoveryCodes;
use crate::session::signed_in;
use crate::{AppState, assets, i18n, no_store, render, with_csrf};

#[derive(Template)]
#[template(path = "recovery_codes.html")]
struct RecoveryCodesPage<'a> {
    tr: i18n::Tr<'a>,
    csrf_token: String,
    /// Action visée par la ré-authentification, toujours demandée d'abord (le jeton ne vit que dans la page, H1).
    purpose: &'static str,
}

pub(crate) async fn page(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match signed_in(&state, &headers).await {
        Ok(Some(_)) => with_csrf(&state, &headers, |tr, csrf_token| {
            render(&RecoveryCodesPage { tr, csrf_token, purpose: "renew_codes" })
        }),
        Ok(None) => (StatusCode::SEE_OTHER, [(LOCATION, HeaderValue::from_static("/login"))]).into_response(),
        Err(error) => failure(&error),
    }
}

pub(crate) async fn renew(State(state): State<AppState>, headers: HeaderMap, Json(_): Json<Value>) -> Response {
    let Some(codes) = RecoveryCodes::generate() else {
        tracing::error!("aléa secret indisponible : codes non générés");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let saved = async {
        let Some((hash, principal)) = signed_in(&state, &headers).await? else { return Ok(false) };
        let Some(token) = presented(&headers, ReauthPurpose::RenewCodes) else { return Ok(false) };
        let mut tx = state.pool.begin().await?;
        let owner = CodesOwner::Reauthenticated { principal: &principal, session: &hash, token: &token };
        if !recovery::replace(&mut tx, owner, codes.hashes(), state.clock.now()).await? {
            return Ok(false);
        }
        tx.commit().await?;
        Ok::<_, SessionError>(true)
    };
    match saved.await {
        // Seule fois où ces codes sont montrés : réponse jamais gardée en cache, jamais journalisée.
        Ok(true) => no_store(Json(json!({ "recovery_codes": codes.shown() })).into_response()),
        Ok(false) => refused(&state, &headers),
        Err(error) => failure(&error),
    }
}
