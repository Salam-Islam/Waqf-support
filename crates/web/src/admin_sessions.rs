//! Page `/admin/sessions` (P2-T40c, F-AUTH-4) : au bout de combien de temps une connexion s'arrête. Un administrateur la lit ; un
//! propriétaire la change après une page de confirmation et sa clé (D20).

use askama::Template;
use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{Principal, can_change_sensitive_settings, can_change_settings};
use domain::service_settings::{Field, SessionRule, SettingError};
use serde::Deserialize;
use store::conversation::RepoError;
use store::service_settings::{SaveError, SettingsReauth, save_session_rule, session_rule, sessions_ended};
use store::sessions::ReauthPurpose;

use crate::admin_home::spoken;
use crate::admin_settings::{Input, internal, label, numbers, shown, typed};
use crate::inbox::Nav;
use crate::login::refused;
use crate::reauth::presented;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

const FIELDS: &[Field; 2] = &SessionRule::FIELDS;

#[derive(Clone, Copy)]
enum Notice {
    Saved,
    Unchanged,
    Wrong(&'static str),
}

impl Notice {
    fn text(self, tr: &i18n::Tr<'_>) -> String {
        match self {
            Self::Saved => tr.msg("settings-saved"),
            Self::Unchanged => tr.msg("settings-unchanged"),
            Self::Wrong(name) => tr.with("settings-out-of-range", tr.msg(&label(name))),
        }
    }

    const fn is_error(self) -> bool {
        matches!(self, Self::Wrong(_))
    }
}

#[derive(Template)]
#[template(path = "admin_sessions.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    notice: Option<Notice>,
    owner: bool,
    inputs: Vec<Input>,
}

#[derive(Template)]
#[template(path = "admin_sessions_confirm.html")]
struct ConfirmPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    /// Libellé, avant, après.
    effects: Vec<(String, String, String)>,
    /// Connexions ouvertes qui s'arrêteraient tout de suite.
    ended: i64,
    version: i64,
    values: Vec<(&'static str, u32)>,
}

/// `draft` : la saisie refusée.
async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    (status, notice): (StatusCode, Option<Notice>),
    draft: Option<[String; 2]>,
) -> Response {
    let read = async { session_rule(&mut *state.pool.acquire().await?).await };
    let rule = match read.await {
        Ok((rule, _)) => rule,
        Err(error) => return internal(&error),
    };
    let texts = draft.unwrap_or_else(|| shown(FIELDS, rule.values()));
    let wrong = |name| matches!(notice, Some(Notice::Wrong(wrong)) if wrong == name);
    let inputs = FIELDS.iter().zip(texts);
    let inputs =
        inputs.map(|(field, value)| Input { field, label: label(field.name), value, wrong: wrong(field.name) });
    let inputs = inputs.collect();
    let owner = can_change_sensitive_settings(principal).is_ok();
    let mut res = with_nav(state, headers, principal, "/admin/sessions", |tr, csrf_token, nav| {
        render(&Page { tr, nav, csrf_token, notice, owner, inputs })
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
    RawQuery(query): RawQuery,
) -> Response {
    if can_change_settings(&principal).is_err() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let notice = (query.as_deref() == Some("saved=1")).then_some(Notice::Saved);
    show(&state, &headers, &principal, (StatusCode::OK, notice), None).await
}

/// Page de confirmation : rien n'est encore enregistré.
pub(crate) async fn confirm(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    if can_change_sensitive_settings(&principal).is_err() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let typed = typed(FIELDS, query.unwrap_or_default().as_bytes());
    let new = match numbers(FIELDS, &typed).and_then(SessionRule::from_values) {
        Ok(new) => new,
        Err(SettingError::OutOfRange(name) | SettingError::FirstAfterResolution(name)) => {
            let answer = (StatusCode::UNPROCESSABLE_ENTITY, Some(Notice::Wrong(name)));
            return show(&state, &headers, &principal, answer, Some(typed)).await;
        }
        Err(error) => return internal(&error),
    };
    let read = async {
        let mut conn = state.pool.acquire().await?;
        let (old, version) = session_rule(&mut conn).await?;
        Ok::<_, RepoError>((old, version, sessions_ended(&mut conn, new, state.clock.now()).await?))
    };
    let (old, version, ended) = match read.await {
        Ok(read) => read,
        Err(error) => return internal(&error),
    };
    if old == new {
        return show(&state, &headers, &principal, (StatusCode::OK, Some(Notice::Unchanged)), None).await;
    }
    with_nav(&state, &headers, &principal, "/admin/sessions", |tr, csrf_token, nav| {
        let effects = FIELDS.iter().zip(old.values().into_iter().zip(new.values()));
        let effects = effects
            .map(|(field, (from, to))| (label(field.name), spoken(&tr, field, from), spoken(&tr, field, to)))
            .collect();
        let values = FIELDS.iter().map(|field| field.name).zip(new.values()).collect();
        render(&ConfirmPage { nav, csrf_token, purpose: "sensitive_settings", effects, ended, version, values, tr })
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct SessionsRequest {
    version: i64,
    signed_in_idle_hours: u32,
    signed_in_max_days: u32,
}

pub(crate) async fn save(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Json(req): Json<SessionsRequest>,
) -> Response {
    let Ok(cap) = can_change_sensitive_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(token) = presented(&headers, ReauthPurpose::SensitiveSettings) else { return refused(&state, &headers) };
    let Ok(new) = SessionRule::from_values([req.signed_in_idle_hours, req.signed_in_max_days]) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let reauth = SettingsReauth { session: &session, token: &token };
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        save_session_rule(&mut conn, &cap, reauth, new, req.version, state.clock.now()).await
    };
    match saved.await {
        Ok(_) => no_store(StatusCode::NO_CONTENT.into_response()),
        Err(SaveError::Stale) => StatusCode::CONFLICT.into_response(),
        Err(SaveError::Reauth) => refused(&state, &headers),
        Err(error) => internal(&error),
    }
}
