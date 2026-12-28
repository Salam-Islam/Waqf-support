//! Page `/admin/export` (P2-T13d, SPEC F-GDPR-3, D21) : le propriétaire fait préparer une copie de toutes les données, avec sa
//! clé d'accès. La copie se fait en tâche de fond et reste sur le serveur : la page dit où elle est, jamais son contenu,
//! et n'offre aucun téléchargement.

use askama::Template;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::can_export_everything;
use domain::inbox::neutralize_bidi;
use domain::limits;
use store::full_copies::{self, Copy, CopyError, State as Step};
use store::sessions::{Activity, ReauthPurpose};
use tokio::sync::mpsc::error::TrySendError;

use crate::admin_settings::{field, internal};
use crate::inbox::Nav;
use crate::login::refused;
use crate::reauth::presented;
use crate::session::{Reread, Signed};
use crate::{AppState, assets, i18n, no_store, render, with_nav};

const PATH: &str = "/admin/export";

#[derive(Template)]
#[template(path = "admin_export.html")]
struct ExportPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    /// Le service a un dossier où écrire.
    able: bool,
    /// La page attendait seule la fin de la préparation, qui est arrivée : elle montre un lien, sans prolonger la session.
    over: bool,
    last: Option<Copy>,
    keep_days: u64,
}

impl ExportPage<'_> {
    /// Une copie est en préparation ou prête : pas de deuxième.
    fn busy(&self) -> bool {
        self.last.as_ref().is_some_and(|last| matches!(last.state, Step::Running | Step::Ready { .. }))
    }

    fn count(&self, key: &str, count: &i64) -> String {
        self.tr.with(key, *count)
    }

    fn why(&self, key: &str, reason: &str) -> String {
        self.tr.msg(&format!("{key}{reason}"))
    }

    /// Une taille en Mio commencés, puis en Gio.
    fn size(&self, bytes: &i64) -> String {
        let mib = u64::try_from(*bytes).unwrap_or_default().div_ceil(1024 * 1024);
        if mib < 1024 {
            return self.tr.with("whole-mib", mib);
        }
        self.tr.with("whole-gib", mib.div_ceil(1024))
    }
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Reread(Signed { principal, .. }, activity): Reread,
    headers: HeaderMap,
) -> Response {
    let Ok(cap) = can_export_everything(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let read = async { full_copies::last(&mut *state.pool.acquire().await?, &cap).await };
    let mut last = match read.await {
        Ok(last) => last,
        Err(error) => return internal(&error),
    };
    let running = last.as_ref().is_some_and(|last| last.state == Step::Running);
    let over = activity == Activity::Background && !running;
    if let Some(last) = &mut last {
        last.by = neutralize_bidi(&last.by);
    }
    let (able, keep_days) = (state.copies.is_some(), limits::FULL_EXPORT_KEEP.as_secs() / 86_400);
    with_nav(&state, &headers, &principal, PATH, |tr, csrf_token, nav| {
        render(&ExportPage { tr, nav, csrf_token, purpose: "export_everything", able, over, last, keep_days })
    })
    .await
}

/// 202 : la préparation commence. 423 : une copie est déjà en préparation, ou prête. 503 : la tâche de fond ne répond pas.
pub(crate) async fn start(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
) -> Response {
    let Ok(cap) = can_export_everything(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(token) = presented(&headers, ReauthPurpose::ExportEverything) else { return refused(&state, &headers) };
    let Some(copies) = &state.copies else { return StatusCode::SERVICE_UNAVAILABLE.into_response() };
    // La place d'abord : une demande notée en base a toujours quelqu'un pour la faire.
    let place = match copies.try_reserve() {
        Ok(place) => place,
        Err(TrySendError::Full(())) => return StatusCode::LOCKED.into_response(),
        Err(TrySendError::Closed(())) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    let asked = async {
        let mut conn = state.pool.acquire().await?;
        full_copies::request(&mut conn, cap, &session, &token, state.clock.now()).await
    };
    match asked.await {
        Ok(order) => {
            place.send(order);
            no_store(StatusCode::ACCEPTED.into_response())
        }
        Err(CopyError::Reauth) => refused(&state, &headers),
        Err(CopyError::Busy) => StatusCode::LOCKED.into_response(),
        Err(error) => internal(&error),
    }
}

/// Supprime la copie que la page montrait. Sans clé : ce geste ne donne rien à un compte volé, et la copie se refait.
pub(crate) async fn remove(State(state): State<AppState>, Signed { principal, .. }: Signed, form: Bytes) -> Response {
    let Ok(cap) = can_export_everything(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let removed = async {
        let mut conn = state.pool.acquire().await?;
        full_copies::remove(&mut conn, &cap, &field(&form, "copy"), state.clock.now()).await
    };
    match removed.await {
        // Déjà partie : la page relue dit pourquoi.
        Ok(_) => no_store([("HX-Redirect", PATH)].into_response()),
        Err(error) => internal(&error),
    }
}
