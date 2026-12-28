//! Page `/admin/public` (P2-T37a, F-ADMIN-1, D17) : ce que le public trouve. Le centre d'aide (éteint, aperçu, public) s'y règle
//! sans redémarrer ; jamais enregistré, il suit la configuration du serveur. Ouvrir au public est au propriétaire (D20) ; fermer,
//! à un administrateur aussi.

use askama::Template;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{Principal, can_change_sensitive_settings, can_change_settings};
use store::service_settings::{SaveError, Saved, save_help_center};

use crate::admin_settings::{field, internal};
use crate::inbox::Nav;
use crate::session::Signed;
use crate::{AppState, HelpCenter, assets, i18n, render, with_nav};

enum Notice {
    Saved,
    Unchanged,
    Stale,
    OwnerOnly,
    /// Aucun état choisi.
    Mode,
}

impl Notice {
    const fn key(&self) -> &'static str {
        match self {
            Self::Saved => "settings-saved",
            Self::Unchanged => "settings-unchanged",
            Self::Stale => "settings-stale",
            Self::OwnerOnly => "public-owner",
            Self::Mode => "public-mode",
        }
    }

    const fn is_error(&self) -> bool {
        !matches!(self, Self::Saved | Self::Unchanged)
    }
}

#[derive(Template)]
#[template(path = "admin_public.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    notice: Option<Notice>,
    /// Peut-il ouvrir au public ?
    owner: bool,
    help_version: i64,
    help: HelpCenter,
}

async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    status: StatusCode,
    notice: Option<Notice>,
) -> Response {
    if let Err(error) = state.service.reload(&state.pool).await {
        return internal(&error);
    }
    let (help, help_version) = (state.help_center(), state.service.site().help_version);
    let owner = can_change_sensitive_settings(principal).is_ok();
    let mut res = with_nav(state, headers, principal, "/admin/public", |tr, csrf_token, nav| {
        render(&Page { tr, nav, csrf_token, notice, owner, help_version, help })
    })
    .await;
    if res.status().is_success() {
        *res.status_mut() = status;
    }
    res
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
) -> Response {
    if can_change_settings(&principal).is_err() {
        return StatusCode::NOT_FOUND.into_response();
    }
    show(&state, &headers, &principal, StatusCode::OK, None).await
}

/// `POST /admin/public/help`.
pub(crate) async fn save_help(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let owner = can_change_sensitive_settings(&principal).ok();
    let Some(to) = HelpCenter::parse(&field(&form, "help")) else {
        return show(&state, &headers, &principal, StatusCode::UNPROCESSABLE_ENTITY, Some(Notice::Mode)).await;
    };
    let seen = field(&form, "help_version").parse().unwrap_or(-1);
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        let change = (state.help.server, to);
        save_help_center(&mut conn, (&cap, owner.as_ref()), &state.service, change, seen).await
    };
    let (code, notice) = match saved.await {
        Ok(Saved::Changed) => (StatusCode::OK, Notice::Saved),
        Ok(Saved::Unchanged) => (StatusCode::OK, Notice::Unchanged),
        Err(SaveError::Stale) => (StatusCode::CONFLICT, Notice::Stale),
        Err(SaveError::OwnerOnly) => (StatusCode::FORBIDDEN, Notice::OwnerOnly),
        Err(error) => return internal(&error),
    };
    show(&state, &headers, &principal, code, Some(notice)).await
}
