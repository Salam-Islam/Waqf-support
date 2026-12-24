//! Page `/admin/organisation` (P2-T34, SPEC F-GDPR-2, D17) : l'association dit qui elle est, et la politique de
//! confidentialité (`privacy_page`) est en ligne dès que tout est rempli. Tout vider la retire, sauf si le formulaire du
//! site y mène.

use askama::Template;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{Principal, can_change_settings};
use domain::limits;
use domain::organisation::{Organisation, OrganisationError, Typed};
use store::service_settings::{SaveError, Saved, organisation, save_organisation};

use crate::admin_settings::{field, internal};
use crate::contact_form::Desk;
use crate::inbox::Nav;
use crate::session::Signed;
use crate::{AppState, assets, i18n, privacy_page, render, with_nav};

#[derive(Clone, Copy)]
enum Notice {
    Saved,
    Unchanged,
    Stale,
    /// Le formulaire du site mène à la politique : elle reste.
    Needed,
    /// Le champ refusé, et pourquoi.
    Wrong(&'static str, OrganisationError),
}

impl Notice {
    fn text(self, tr: &i18n::Tr<'_>) -> String {
        match self {
            Self::Saved => tr.msg("settings-saved"),
            Self::Unchanged => tr.msg("settings-unchanged"),
            Self::Stale => tr.msg("settings-stale"),
            Self::Needed => tr.msg("org-needed"),
            Self::Wrong(name, error) => {
                let why = match error {
                    OrganisationError::Missing => "org-missing",
                    OrganisationError::TooLong => "org-long",
                    OrganisationError::TooManyLines => "settings-signature-lines",
                    OrganisationError::Forbidden => "settings-signature-forbidden",
                    OrganisationError::Email => "org-email",
                    OrganisationError::Days => "settings-out-of-range",
                };
                tr.with(why, tr.msg(&format!("org-{name}")))
            }
        }
    }

    fn is_error(self) -> bool {
        !matches!(self, Self::Saved | Self::Unchanged)
    }

    fn is_on(self, field: &str) -> bool {
        matches!(self, Self::Wrong(name, _) if name == field)
    }
}

#[derive(Template)]
#[template(path = "admin_organisation.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    notice: Option<Notice>,
    version: i64,
    typed: Typed,
    /// Adresse de la politique, quand elle est en ligne.
    online: Option<String>,
}

impl Page<'_> {
    fn wrong(&self, field: &str) -> bool {
        self.notice.is_some_and(|notice| notice.is_on(field))
    }
}

/// `draft` : la saisie refusée et la version de sa page, montrées à la place de ce qui est en base.
async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    status: StatusCode,
    notice: Option<Notice>,
    draft: Option<(i64, Typed)>,
) -> Response {
    let read = async { organisation(&mut *state.pool.acquire().await?).await };
    let stored = match read.await {
        Ok(stored) => stored,
        Err(error) => return internal(&error),
    };
    let online = stored.organisation.is_some();
    let current = stored.organisation.as_ref().map(Organisation::typed).unwrap_or_default();
    let (version, typed) = draft.unwrap_or((stored.version, current));
    let mut res = with_nav(state, headers, principal, "/admin/organisation", |tr, csrf_token, nav| {
        let online = online.then(|| privacy_page::address(tr.lang()));
        render(&Page { tr, nav, csrf_token, notice, version, typed, online })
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
    show(&state, &headers, &principal, StatusCode::OK, None, None).await
}

pub(crate) async fn save(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    // Sans version lisible, la page est tenue pour périmée.
    let seen = field(&form, "version").parse().unwrap_or(-1);
    let typed = Typed {
        name: field(&form, "name"),
        address: field(&form, "address"),
        contact: field(&form, "contact"),
        host: field(&form, "host"),
        mail_host: field(&form, "mail_host"),
        backup_days: field(&form, "backup_days"),
        outside_eu: !field(&form, "outside_eu").is_empty(),
    };
    let needed = state.contact_form.as_deref().is_some_and(Desk::needs_our_notice);
    let new = match Organisation::parse(&typed) {
        Ok(None) if needed => Err(Notice::Needed),
        Ok(new) => Ok(new),
        Err((name, error)) => Err(Notice::Wrong(name, error)),
    };
    let new = match new {
        Ok(new) => new,
        Err(notice) => {
            let (code, draft) = (StatusCode::UNPROCESSABLE_ENTITY, Some((seen, typed)));
            return show(&state, &headers, &principal, code, Some(notice), draft).await;
        }
    };
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        save_organisation(&mut conn, &cap, new.as_ref(), seen, state.clock.now()).await
    };
    let (code, notice) = match saved.await {
        Ok(Saved::Changed) => (StatusCode::OK, Notice::Saved),
        Ok(Saved::Unchanged) => (StatusCode::OK, Notice::Unchanged),
        Err(SaveError::Stale) => (StatusCode::CONFLICT, Notice::Stale),
        Err(error) => return internal(&error),
    };
    show(&state, &headers, &principal, code, Some(notice), None).await
}
