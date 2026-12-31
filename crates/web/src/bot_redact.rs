//! Effacer les textes d'une ancienne version du bot (« caviarder », P5-T3g, BOT §6.7, D22). `GET /bot/history/{numéro}/redact` dit
//! ce qui part, ce qui reste et où le même texte peut encore se trouver ; `POST /bot/redact` efface, avec la clé d'accès signée
//! pour cette version. Les règles sont dans `store::bot_redact`. Le geste par défaut est de laisser la version telle quelle.

use askama::Template;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{can_administer_bot, can_follow_bot};
use serde::Deserialize;
use store::bot::BotStoreError;
use store::bot_key::BotKey;
use store::bot_redact;

use crate::bot_export::{refusal, unread};
use crate::bot_history::{Line, held, line, not_found};
use crate::bot_switch::{self, Lock};
use crate::inbox::Nav;
use crate::login::refused;
use crate::reauth::token;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

#[derive(Template)]
#[template(path = "bot_redact.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    line: Line,
    lock: Option<Lock>,
}

/// 404 aussi pour une version déjà effacée : sa page le dit.
pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    Path(number): Path<String>,
) -> Response {
    let (Ok(_), Ok(cap)) = (can_administer_bot(&principal), can_follow_bot(&principal)) else { return not_found() };
    let Ok(number) = number.parse::<u64>() else { return not_found() };
    let read = async {
        let found = held(&mut *state.pool.acquire().await?, &cap, number).await?;
        Ok::<_, BotStoreError>((found, bot_switch::lock(&state, principal.agent()).await?))
    };
    let (version, lock) = match read.await {
        Ok((Some((version, _)), lock)) if !version.redacted => (version, lock),
        Ok(_) => return not_found(),
        Err(error) => return unread(&error),
    };
    with_nav(&state, &headers, &principal, "/bot", |tr, csrf_token, nav| {
        render(&Page { purpose: "bot_redact", line: line(&tr, version), lock, tr, nav, csrf_token })
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct RedactRequest {
    version: String,
}

/// 204 : effacée, ou déjà effacée avant.
pub(crate) async fn redact(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Json(req): Json<RedactRequest>,
) -> Response {
    let Ok(cap) = can_administer_bot(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let Ok(version) = req.version.parse::<u64>() else { return StatusCode::UNPROCESSABLE_ENTITY.into_response() };
    let Some(token) = token(&headers) else { return refused(&state, &headers) };
    let key = BotKey { session: &session, token: &token };
    let done =
        async { bot_redact::redact(&mut *state.pool.acquire().await?, &cap, key, version, state.clock.now()).await };
    match done.await {
        Ok(()) => no_store(StatusCode::NO_CONTENT.into_response()),
        Err(error) => refusal(&state, &headers, &error),
    }
}
