//! Page `/admin/profiles` (P2-T36b, SPEC F-ADMIN-4) : seul, petite équipe, équipe avec contrôle. Un administrateur la lit ; un
//! propriétaire applique un profil après une page qui montre avant et après, puis sa clé (D20).

use askama::Template;
use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{Principal, can_change_sensitive_settings, can_change_settings};
use domain::bot_rules::{Schedule, SecondPersonPolicy};
use domain::profile::Profile;
use domain::routing::Routing;
use serde::Deserialize;
use store::bot::BotStoreError;
use store::bot_rules::{RulesError, StoredRules};
use store::profile::{ProfileError, apply};
use store::service_settings::SettingsReauth;
use store::sessions::ReauthPurpose;

use crate::admin_bot_rules::{Moment, delay, frees, moment, second_key, stored};
use crate::admin_settings::{field, internal};
use crate::bot_switch::{Lock, lock};
use crate::inbox::Nav;
use crate::login::refused;
use crate::reauth::presented;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

/// Clé de traduction du nom d'un profil ; `None` : réglages choisis un par un.
pub(crate) fn name(profile: Option<Profile>) -> &'static str {
    match profile {
        Some(Profile::Solo) => "profile-solo",
        Some(Profile::SmallTeam) => "profile-small-team",
        Some(Profile::Controlled) => "profile-controlled",
        None => "profile-none",
    }
}

fn routing_key(routing: Routing) -> &'static str {
    if routing == Routing::On { "hub-routing-on" } else { "hub-routing-off" }
}

/// Ce que les profils règlent, tel qu'enregistré.
struct Read {
    version: i64,
    schedule: Schedule,
    routing: Routing,
    /// Un profil a déjà été appliqué.
    applied: bool,
}

impl Read {
    /// Le profil suivi. Tant que rien n'est enregistré, aucun : personne n'a encore choisi.
    fn profile(&self) -> Option<Profile> {
        (self.version > 0).then(|| Profile::of(self.routing, self.schedule)).flatten()
    }
}

async fn read(state: &AppState) -> Result<Read, BotStoreError> {
    let StoredRules { version, schedule } = stored(state).await?;
    let mut conn = state.pool.acquire().await?;
    let routing = store::routing::state(&mut conn).await?;
    let applied = store::first_setup::profile_applied(&mut *conn).await?;
    Ok(Read { version, schedule: schedule.settled(state.clock.now()), routing, applied })
}

/// Le profil que suivent les réglages.
pub(crate) async fn current(state: &AppState) -> Result<Option<Profile>, BotStoreError> {
    Ok(read(state).await?.profile())
}

#[derive(Template)]
#[template(path = "admin_profiles.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    /// Message au-dessus du formulaire, et si c'est une erreur.
    notice: Option<(&'static str, bool)>,
    owner: bool,
    /// Clé du profil que suivent les réglages.
    current: &'static str,
    /// Valeur, clé et choix de chaque profil.
    choices: [(&'static str, &'static str, bool); 3],
    /// L'accord d'une deuxième personne attend encore d'être assoupli.
    waits: bool,
}

async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    (status, notice): (StatusCode, Option<(&'static str, bool)>),
) -> Response {
    let read = match read(state).await {
        Ok(read) => read,
        Err(error) => return internal(&error),
    };
    let owner = can_change_sensitive_settings(principal).is_ok();
    let (current, waits) = (read.profile(), read.schedule.next.is_some());
    let mut res = with_nav(state, headers, principal, "/admin/profiles", |tr, csrf_token, nav| {
        let choices = Profile::ALL.map(|p| (p.as_str(), name(Some(p)), current == Some(p)));
        render(&Page { tr, nav, csrf_token, notice, owner, current: name(current), choices, waits })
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
    let notice = (query.as_deref() == Some("saved=1")).then_some(("profile-applied", false));
    show(&state, &headers, &principal, (StatusCode::OK, notice)).await
}

/// Une ligne : libellé, avant, après, et la clé du moment où elle commence.
struct Effect {
    label: &'static str,
    before: String,
    after: String,
    when: &'static str,
}

#[derive(Template)]
#[template(path = "admin_profiles_confirm.html")]
struct ConfirmPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    /// Valeur et clé du profil.
    profile: (&'static str, &'static str),
    /// Il faudra toujours deux personnes.
    two_needed: bool,
    alone: bool,
    effects: Vec<Effect>,
    /// Heure où commence ce qui attend.
    from: Option<Moment>,
    /// Un assouplissement attendait déjà : celui-ci le remplace.
    replaces: bool,
    /// Les protections du bot changent : l'administration reçoit un email.
    told: bool,
    version: i64,
    routing: Routing,
    lock: Option<Lock>,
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
    let Some(profile) = Profile::parse(&field(query.unwrap_or_default().as_bytes(), "profile")) else {
        let answer = (StatusCode::UNPROCESSABLE_ENTITY, Some(("profile-choose", true)));
        return show(&state, &headers, &principal, answer).await;
    };
    let Read { version, schedule: old, routing, applied } = match read(&state).await {
        Ok(read) => read,
        Err(error) => return internal(&error),
    };
    let wanted = profile.rules(old);
    let new = match old.ask(wanted, state.clock.now()) {
        Ok(new) => new,
        Err(error) => return internal(&error),
    };
    // Jamais appliqué, un profil déjà suivi s'applique quand même : le guide de mise en route attend ce choix (P2-T42a).
    let written = version == 0 || new != old;
    if applied && !written && routing == profile.routing() {
        return show(&state, &headers, &principal, (StatusCode::OK, Some(("profile-same", false)))).await;
    }
    // Le blocage d'un compte qui vient de changer ne concerne que les protections du bot.
    let lock = if written { lock(&state, principal.agent()).await } else { Ok(None) };
    let lock = match lock {
        Ok(lock) => lock,
        Err(error) => return internal(&error),
    };
    // Redemander ce qui attend déjà garde sa date.
    let later = if new.next == old.next { "profile-asked" } else { "bot-rules-later" };
    let when = |same: bool, waits: bool| match (same, waits) {
        (true, _) => "bot-rules-same",
        (false, true) => later,
        (false, false) => "bot-rules-now",
    };
    let (now, next) = (old.current, new.current);
    with_nav(&state, &headers, &principal, "/admin/profiles", |tr, csrf_token, nav| {
        let mut effects = vec![
            Effect {
                label: "settings-routing",
                before: tr.msg(routing_key(routing)),
                after: tr.msg(routing_key(profile.routing())),
                when: when(routing == profile.routing(), false),
            },
            Effect {
                label: "setting-bot_second_person",
                before: tr.msg(second_key(now.second)),
                after: tr.msg(second_key(wanted.second)),
                when: when(now.second == wanted.second, next.second != wanted.second),
            },
        ];
        // Un délai plus court, ou sa fin, attendait déjà : le profil le garde, mais sa date peut reculer avec le reste.
        if wanted.lockout != now.lockout {
            effects.push(Effect {
                label: "setting-bot_lockout_hours",
                before: delay(&tr, now),
                after: delay(&tr, wanted),
                when: when(false, next.lockout != wanted.lockout),
            });
        }
        render(&ConfirmPage {
            nav,
            csrf_token,
            purpose: "sensitive_settings",
            profile: (profile.as_str(), name(Some(profile))),
            two_needed: wanted.second == SecondPersonPolicy::Always,
            alone: frees(now.second, wanted.second),
            effects,
            from: new.next.map(|(_, at)| moment(at)),
            replaces: old.next.is_some() && new != old,
            told: written,
            version,
            routing,
            lock,
            tr,
        })
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct ProfileRequest {
    version: String,
    routing: String,
    profile: String,
}

pub(crate) async fn save(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Json(req): Json<ProfileRequest>,
) -> Response {
    let Ok(cap) = can_change_sensitive_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(token) = presented(&headers, ReauthPurpose::SensitiveSettings) else { return refused(&state, &headers) };
    let (Some(profile), Ok(version), Some(routing)) =
        (Profile::parse(&req.profile), req.version.parse(), Routing::parse(&req.routing))
    else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let reauth = SettingsReauth { session: &session, token: &token };
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        apply(&mut conn, &cap, reauth, (state.bot_second, profile), (version, routing), state.clock.now()).await
    };
    match saved.await {
        Ok(_) => no_store(StatusCode::NO_CONTENT.into_response()),
        Err(ProfileError::Rules(RulesError::Stale)) => StatusCode::CONFLICT.into_response(),
        Err(ProfileError::Rules(RulesError::Locked)) => {
            (StatusCode::CONFLICT, [("X-Waqf-Refused", "locked")]).into_response()
        }
        Err(ProfileError::Rules(RulesError::Reauth)) => refused(&state, &headers),
        Err(error) => internal(&error),
    }
}
