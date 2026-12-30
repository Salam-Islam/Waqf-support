//! Page `/admin/updates` (P2-T52b, ADR 0014) : la version en service, celle qui attend, et ce que le serveur en fait. Un administrateur
//! la lit ; un propriétaire change le choix après une page de confirmation et sa clé (D20). Rien ne s'installe depuis cette page.

use askama::Template;
use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::Timestamp;
use domain::authz::{Principal, can_change_sensitive_settings, can_change_settings};
use domain::limits;
use domain::updates::{Content, Install, Release, UpdateMode, UpdateRule, Waiting};
use serde::Deserialize;
use store::conversation::RepoError;
use store::service_settings::updates::{self, Seen};
use store::service_settings::{SaveError, SettingsReauth};
use store::sessions::ReauthPurpose;

use crate::admin_bot_rules::{Moment, moment};
use crate::admin_settings::{Input, field, internal, label};
use crate::inbox::Nav;
use crate::login::refused;
use crate::reauth::presented;
use crate::session::Signed;
use crate::{AppState, Version, assets, i18n, no_store, render, with_nav};

const MODE: &str = "updates_mode";
const HOUR: &str = "updates_hour";
/// Pages publiques des versions ; l'étiquette suit.
const RELEASES: &str = "https://github.com/salam-islam/waqf-support/releases/tag/v";

#[derive(Clone, Copy)]
enum Notice {
    Saved,
    Unchanged,
    Wrong,
}

impl Notice {
    fn text(self, tr: &i18n::Tr<'_>) -> String {
        match self {
            Self::Saved => tr.msg("settings-saved"),
            Self::Unchanged => tr.msg("settings-unchanged"),
            Self::Wrong => tr.with("settings-out-of-range", tr.msg(&label(HOUR))),
        }
    }

    const fn is_error(self) -> bool {
        matches!(self, Self::Wrong)
    }
}

/// Clé de traduction d'un choix.
pub(crate) fn mode_key(mode: UpdateMode) -> String {
    format!("updates-mode-{}", mode.as_str())
}

/// Un numéro déjà installé (à la main depuis la dernière vérification) n'attend plus.
pub(crate) fn still_waiting(seen: Seen, running: &Version) -> Option<Waiting> {
    let running = match running {
        Version::Development => None,
        Version::Release(release) | Version::After { release, .. } => Release::parse(release).ok(),
    };
    seen.waiting.filter(|waiting| running.is_none_or(|running| waiting.release > running))
}

/// La dernière vérification.
enum Check {
    /// La minuterie du serveur n'est pas installée.
    Never,
    /// Elle ne passe plus.
    Late(Moment),
    Fresh(Moment),
}

fn check(seen: Seen, now: Timestamp) -> Check {
    let Some(at) = seen.checked_at else { return Check::Never };
    let age = now.as_unix_micros().saturating_sub(at.as_unix_micros());
    if u128::try_from(age).is_ok_and(|age| age > limits::UPDATE_CHECK_LATE_AFTER.as_micros()) {
        Check::Late(moment(at))
    } else {
        Check::Fresh(moment(at))
    }
}

#[derive(Template)]
#[template(path = "admin_updates.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    notice: Option<Notice>,
    owner: bool,
    version: Version,
    waiting: Option<Waiting>,
    check: Check,
    /// Valeur, clé de traduction, choisi.
    choices: [(&'static str, String, bool); 4],
    hour: Input,
}

#[derive(Template)]
#[template(path = "admin_updates_confirm.html")]
struct ConfirmPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    /// Libellé, avant, après.
    effects: [(&'static str, String, String); 2],
    /// Ce que le nouveau choix veut dire.
    meaning: String,
    version: i64,
    new: UpdateRule,
}

fn spoken_hour(hour: u32) -> String {
    format!("{hour:02}:00")
}

/// `draft` : le choix et l'heure d'une saisie refusée.
async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    (status, notice): (StatusCode, Option<Notice>),
    draft: Option<(UpdateMode, String)>,
) -> Response {
    let read = async {
        let mut conn = state.pool.acquire().await?;
        Ok::<_, RepoError>((updates::rule(&mut conn).await?.0, updates::seen(&mut conn).await?))
    };
    let (rule, seen) = match read.await {
        Ok(read) => read,
        Err(error) => return internal(&error),
    };
    let (mode, value) = draft.unwrap_or_else(|| (rule.mode(), rule.hour().to_string()));
    let [field] = &UpdateRule::FIELDS;
    let wrong = notice.is_some_and(Notice::is_error);
    let hour = Input { field, label: label(HOUR), value, wrong };
    let owner = can_change_sensitive_settings(principal).is_ok();
    let (waiting, check) = (still_waiting(seen, &state.version), check(seen, state.clock.now()));
    let version = state.version.clone();
    let choices = UpdateMode::ALL.map(|choice| (choice.as_str(), mode_key(choice), choice == mode));
    let mut res = with_nav(state, headers, principal, "/admin/updates", |tr, csrf_token, nav| {
        render(&Page { tr, nav, csrf_token, notice, owner, version, waiting, check, choices, hour })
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
    let query = query.unwrap_or_default();
    // Le choix vient d'une liste fermée : une autre valeur n'est pas une faute de frappe.
    let Some(mode) = UpdateMode::parse(&field(query.as_bytes(), MODE)) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let hour = field(query.as_bytes(), HOUR).trim().to_owned();
    let Some(new) = hour.parse().ok().and_then(|hour| UpdateRule::new(mode, hour).ok()) else {
        let answer = (StatusCode::UNPROCESSABLE_ENTITY, Some(Notice::Wrong));
        return show(&state, &headers, &principal, answer, Some((mode, hour))).await;
    };
    let read = async { updates::rule(&mut *state.pool.acquire().await?).await };
    let (old, version) = match read.await {
        Ok(read) => read,
        Err(error) => return internal(&error),
    };
    if old == new {
        return show(&state, &headers, &principal, (StatusCode::OK, Some(Notice::Unchanged)), None).await;
    }
    with_nav(&state, &headers, &principal, "/admin/updates", |tr, csrf_token, nav| {
        let effects = [
            ("updates-mode", tr.msg(&mode_key(old.mode())), tr.msg(&mode_key(new.mode()))),
            ("setting-updates_hour", spoken_hour(old.hour()), spoken_hour(new.hour())),
        ];
        let meaning = tr.msg(&format!("{}-help", mode_key(new.mode())));
        render(&ConfirmPage { nav, csrf_token, purpose: "sensitive_settings", effects, meaning, version, new, tr })
    })
    .await
}

/// Tout est du texte : le script envoie les champs du formulaire tels quels.
#[derive(Deserialize)]
pub(crate) struct UpdatesRequest {
    version: String,
    updates_mode: String,
    updates_hour: String,
}

pub(crate) async fn save(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Json(req): Json<UpdatesRequest>,
) -> Response {
    let Ok(cap) = can_change_sensitive_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(token) = presented(&headers, ReauthPurpose::SensitiveSettings) else { return refused(&state, &headers) };
    let new = UpdateMode::parse(&req.updates_mode).zip(req.updates_hour.parse().ok());
    let new = new.and_then(|(mode, hour)| UpdateRule::new(mode, hour).ok());
    let Some((new, seen)) = new.zip(req.version.parse().ok()) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let reauth = SettingsReauth { session: &session, token: &token };
    let saved = async {
        let mut conn = state.pool.acquire().await.map_err(RepoError::from)?;
        updates::save(&mut conn, &cap, reauth, new, seen, state.clock.now()).await
    };
    match saved.await {
        Ok(_) => no_store(StatusCode::NO_CONTENT.into_response()),
        Err(SaveError::Stale) => StatusCode::CONFLICT.into_response(),
        Err(SaveError::Reauth) => refused(&state, &headers),
        Err(error) => internal(&error),
    }
}
