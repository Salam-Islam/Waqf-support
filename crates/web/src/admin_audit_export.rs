//! Page `/admin/audit/export` (P2-T24, SPEC F-ADMIN-2, D21) : le propriétaire télécharge le journal d'audit signé, avec sa clé
//! d'accès, un fichier par confirmation. Le fichier se fait en mémoire, dans les bornes d'`export_after` ; la page propose
//! ensuite ce qui suit le dernier. Les autres reçoivent 404.

use askama::Template;
use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::can_export_audit;
use domain::limits;
use serde::Deserialize;
use store::audit::{AuditExportKey, AuditStoreError};
use store::audit_export::{self, Asked, AuditExportError, Last};
use store::sessions::ReauthPurpose;

use crate::export_person::Download;
use crate::inbox::Nav;
use crate::login::refused;
use crate::rate_limit::Verdict;
use crate::reauth::presented;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

/// Le fichier va-t-il jusqu'au bout du journal (`true`), ou une borne l'a-t-elle coupé (`false`) ?
const COMPLETE: &str = "x-waqf-complete";

#[derive(Template)]
#[template(path = "admin_audit_export.html")]
struct ExportPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    /// `false` : la base de lecture n'est pas configurée.
    served: bool,
    last: Option<Last>,
}

fn failure(error: &dyn std::fmt::Display) -> Response {
    tracing::error!(%error, "export du journal d'audit : erreur");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
) -> Response {
    let Ok(cap) = can_export_audit(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let last = match &state.reports {
        Some(ro) => audit_export::last(ro, &cap).await,
        None => Ok(None),
    };
    let last = match last {
        Ok(last) => last,
        Err(error) => {
            store::tally::note_error(&error);
            return failure(&error);
        }
    };
    let served = state.reports.is_some();
    with_nav(&state, &headers, &principal, "/admin/audit", |tr, csrf_token, nav| {
        render(&ExportPage { tr, nav, csrf_token, purpose: "export_audit", served, last })
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct ExportRequest {
    /// Dernière ligne déjà exportée ; 0 : tout le journal.
    after: u32,
}

/// 200 : le fichier. 409 : la ligne de départ n'est plus au journal. 423 : un autre export est en cours. 429 : trop d'exports.
/// 503 : pas de rôle de lecture.
pub(crate) async fn export(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Json(req): Json<ExportRequest>,
) -> Response {
    let Ok(cap) = can_export_audit(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(token) = presented(&headers, ReauthPurpose::ExportAudit) else { return refused(&state, &headers) };
    let Some(ro) = &state.reports else { return StatusCode::SERVICE_UNAVAILABLE.into_response() };
    let Ok(slot) = state.audit_slot.clone().try_acquire_owned() else { return StatusCode::LOCKED.into_response() };
    let now = state.clock.now();
    if state.audit_exports.hit(principal.agent(), now) == Verdict::Limited {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    let key = match AuditExportKey::derive(state.settings.ip_hash_key.as_bytes()) {
        Ok(key) => key,
        Err(error) => return failure(&error),
    };
    let after = i64::from(req.after);
    let asked = Asked { session: &session, token: &token, after, max_bytes: limits::AUDIT_EXPORT_MAX_BYTES };
    match audit_export::export(ro, &state.pool, &cap, asked, &key, now).await {
        Ok(file) => {
            let headers = [
                (CONTENT_TYPE.as_str(), "application/x-ndjson".to_owned()),
                (
                    CONTENT_DISPOSITION.as_str(),
                    format!("attachment; filename=\"journal-audit-{after}-{}.jsonl\"", file.last_seq),
                ),
                (COMPLETE, file.complete.to_string()),
            ];
            let body = Body::from(Bytes::from_owner(Download::new(file.jsonl.into_bytes(), slot)));
            no_store((headers, body).into_response())
        }
        Err(AuditExportError::Reauth) => refused(&state, &headers),
        Err(AuditExportError::Store(AuditStoreError::AnchorMissing)) => {
            tracing::error!("export du journal d'audit : la ligne de départ demandée n'est pas au journal");
            StatusCode::CONFLICT.into_response()
        }
        Err(error) => failure(&error),
    }
}
