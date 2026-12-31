//! Exporter le bot (P5-T3g, BOT §8, D22). `GET /bot/export` pour les changements en attente, `GET /bot/history/{numéro}/export`
//! pour une version ; `POST /bot/export` rend le fichier, avec la clé d'accès signée pour cet export précis. Les règles sont
//! dans `store::bot_exchange` ; le fichier n'est jamais mis en cache.

use askama::Template;
use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{Principal, can_administer_bot, can_follow_bot};
use serde::Deserialize;
use store::bot::{self, BotStoreError};
use store::bot_exchange::{self, ExportOf};
use store::bot_key::BotKey;

use crate::bot_history::{content, held, not_found};
use crate::bot_switch::{self, Lock};
use crate::export_person::Download;
use crate::inbox::Nav;
use crate::login::refused;
use crate::reauth::token;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

#[derive(Template)]
#[template(path = "bot_export.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    /// `None` : les changements en attente.
    version: Option<u64>,
    /// Faux : aucun changement en attente.
    ready: bool,
    lock: Option<Lock>,
}

/// Ce que la page et la clé d'accès désignent : `pending`, ou un numéro de version.
pub(crate) fn target(text: &str) -> Option<ExportOf> {
    match text {
        "pending" => Some(ExportOf::Pending),
        number => number.parse().ok().map(ExportOf::Version),
    }
}

/// Une page des écrans réservés à l'administrateur du bot n'a pas pu se lire.
pub(crate) fn unread(error: &BotStoreError) -> Response {
    tracing::error!(%error, "export ou effacement du bot : erreur");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    version: Option<u64>,
    ready: bool,
) -> Response {
    let lock = match bot_switch::lock(state, principal.agent()).await {
        Ok(lock) => lock,
        Err(error) => return unread(&error),
    };
    with_nav(state, headers, principal, "/bot", |tr, csrf_token, nav| {
        render(&Page { tr, nav, csrf_token, purpose: "bot_export", version, ready, lock })
    })
    .await
}

pub(crate) async fn pending(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
) -> Response {
    if can_administer_bot(&principal).is_err() {
        return not_found();
    }
    let draft = async { bot::draft(&mut *state.pool.acquire().await?).await };
    match draft.await {
        Ok(draft) => show(&state, &headers, &principal, None, draft.is_some()).await,
        Err(error) => unread(&error),
    }
}

/// 404 aussi pour une version effacée ou illisible : elle ne s'exporte pas.
pub(crate) async fn version(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    Path(number): Path<String>,
) -> Response {
    let (Ok(_), Ok(cap)) = (can_administer_bot(&principal), can_follow_bot(&principal)) else { return not_found() };
    let Ok(number) = number.parse::<u64>() else { return not_found() };
    let read = async { held(&mut *state.pool.acquire().await?, &cap, number).await };
    match read.await {
        Ok(Some((_, kept))) if content(&kept).is_some() => show(&state, &headers, &principal, Some(number), true).await,
        Ok(_) => not_found(),
        Err(error) => unread(&error),
    }
}

/// Le code d'un échec (export ou effacement) et, pour un refus que la page explique, le nom de son message.
fn failure(error: &BotStoreError) -> (StatusCode, Option<&'static str>) {
    match error {
        BotStoreError::NoVersion => (StatusCode::NOT_FOUND, None),
        BotStoreError::Denied => (StatusCode::FORBIDDEN, None),
        // Vidés, mis en ligne ou effacés depuis l'ouverture de la page.
        BotStoreError::NoDraft | BotStoreError::Redacted => (StatusCode::CONFLICT, None),
        BotStoreError::StillLive => (StatusCode::CONFLICT, Some("live")),
        BotStoreError::TooLarge => (StatusCode::PAYLOAD_TOO_LARGE, Some("large")),
        BotStoreError::KeyLocked => (StatusCode::UNPROCESSABLE_ENTITY, Some("locked")),
        BotStoreError::UnknownResponse => (StatusCode::UNPROCESSABLE_ENTITY, Some("missing")),
        BotStoreError::Corrupt => {
            tracing::error!("export ou effacement du bot : contenu illisible ou réécrit");
            (StatusCode::UNPROCESSABLE_ENTITY, Some("unreadable"))
        }
        BotStoreError::Busy => (StatusCode::SERVICE_UNAVAILABLE, None),
        error => {
            tracing::error!(%error, "export ou effacement du bot : erreur");
            (StatusCode::INTERNAL_SERVER_ERROR, None)
        }
    }
}

pub(crate) fn refusal(state: &AppState, headers: &HeaderMap, error: &BotStoreError) -> Response {
    if matches!(error, BotStoreError::KeyRequired) {
        return refused(state, headers);
    }
    let (status, why) = failure(error);
    match why {
        Some(why) => (status, [("X-Waqf-Refused", why)]).into_response(),
        None => status.into_response(),
    }
}

#[derive(Deserialize)]
pub(crate) struct ExportRequest {
    version: String,
}

pub(crate) async fn export(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Json(req): Json<ExportRequest>,
) -> Response {
    let Ok(cap) = can_administer_bot(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let Some(of) = target(&req.version) else { return StatusCode::UNPROCESSABLE_ENTITY.into_response() };
    let Some(token) = token(&headers) else { return refused(&state, &headers) };
    // Des places à part : un téléchargement figé ne bloque pas les fichiers que les agents joignent.
    let Ok(slot) = state.bot_exports.clone().try_acquire_owned() else {
        return (StatusCode::LOCKED, [("X-Waqf-Refused", "busy")]).into_response();
    };
    let key = BotKey { session: &session, token: &token };
    let made =
        async { bot_exchange::export(&mut *state.pool.acquire().await?, &cap, key, of, state.clock.now()).await };
    let file = match made.await {
        Ok(file) => file,
        Err(error) => return refusal(&state, &headers, &error),
    };
    let name = match of {
        ExportOf::Pending => "bot-en-attente.json".to_owned(),
        ExportOf::Version(number) => format!("bot-version-{number}.json"),
    };
    let headers = [
        (CONTENT_TYPE, "application/json".to_owned()),
        (CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
    ];
    no_store((headers, Body::from(Bytes::from_owner(Download::new(file, slot)))).into_response())
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use store::bot::BotStoreError;
    use store::bot_exchange::ExportOf;

    use super::{failure, target};

    #[test]
    fn ac_p5_t3_export_target_has_one_spelling() {
        assert_eq!(target("pending"), Some(ExportOf::Pending));
        assert_eq!(target("12"), Some(ExportOf::Version(12)));
        for bad in ["", "x", "-1", "Pending", "18446744073709551616"] {
            assert_eq!(target(bad), None, "{bad}");
        }
    }

    #[test]
    fn ac_p5_t3_export_and_redact_failures_named() {
        for (error, said) in [
            (BotStoreError::NoVersion, (StatusCode::NOT_FOUND, None)),
            (BotStoreError::Denied, (StatusCode::FORBIDDEN, None)),
            (BotStoreError::NoDraft, (StatusCode::CONFLICT, None)),
            (BotStoreError::Redacted, (StatusCode::CONFLICT, None)),
            (BotStoreError::StillLive, (StatusCode::CONFLICT, Some("live"))),
            (BotStoreError::TooLarge, (StatusCode::PAYLOAD_TOO_LARGE, Some("large"))),
            (BotStoreError::KeyLocked, (StatusCode::UNPROCESSABLE_ENTITY, Some("locked"))),
            (BotStoreError::UnknownResponse, (StatusCode::UNPROCESSABLE_ENTITY, Some("missing"))),
            (BotStoreError::Corrupt, (StatusCode::UNPROCESSABLE_ENTITY, Some("unreadable"))),
            (BotStoreError::Busy, (StatusCode::SERVICE_UNAVAILABLE, None)),
            (BotStoreError::Quota, (StatusCode::INTERNAL_SERVER_ERROR, None)),
        ] {
            assert_eq!(failure(&error), said, "{error}");
        }
    }
}
