//! Protections de la mise en ligne du bot (P5-T17, SECURITY §4bis), dans la page des réglages : le délai de sécurité (une
//! option, éteinte par défaut) et l'accord d'une deuxième personne. Un propriétaire les change après une page qui dit ce
//! qui vaut tout de suite et ce qui attend, puis sa clé d'accès ; un administrateur annule ce qui attend.

use askama::Template;
use axum::Json;
use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{can_change_sensitive_settings, can_change_settings};
use domain::bot_rules::{BotRules, KeyLockout, SecondPersonPolicy};
use domain::inbox::utc_date;
use domain::service_settings::SettingError;
use domain::{Timestamp, limits};
use serde::Deserialize;
use store::bot::BotStoreError;
use store::bot_rules::{self, RulesError, StoredRules};
use store::service_settings::{Saved, SettingsReauth};
use store::sessions::ReauthPurpose;

use crate::admin_settings::{Draft, Notice, field, internal, show};
use crate::bot_switch::{Lock, lock};
use crate::inbox::{Nav, iso_minute};
use crate::login::refused;
use crate::reauth::presented;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

const ON: &str = "bot_lockout_on";
const HOURS: &str = "bot_lockout_hours";
const SECOND: &str = "bot_second_person";

/// Clé de traduction d'un choix d'accord.
pub(crate) fn second_key(policy: SecondPersonPolicy) -> &'static str {
    match policy {
        SecondPersonPolicy::Always => "bot-rules-always",
        SecondPersonPolicy::Risky => "bot-rules-risky",
        SecondPersonPolicy::RiskyAgents => "bot-rules-agents",
        SecondPersonPolicy::Never => "bot-rules-never",
    }
}

/// « 48 heures », ou « aucun délai ».
pub(crate) fn delay(tr: &i18n::Tr<'_>, rules: BotRules) -> String {
    rules.lockout.map_or_else(|| tr.msg("bot-rules-no-delay"), |delay| tr.with("settings-hours", delay.hours()))
}

/// L'heure d'un changement, arrondie à la minute suivante : jamais annoncée trop tôt.
pub(crate) struct Moment {
    pub(crate) iso: Option<String>,
    pub(crate) at: String,
}

pub(crate) fn moment(at: Timestamp) -> Moment {
    let minutes = at.as_unix_micros().saturating_add(59_999_999) / 60_000_000;
    let (year, month, day) = utc_date(minutes.saturating_mul(60_000_000));
    let at = format!("{year:04}-{month:02}-{day:02} {:02}:{:02}", minutes / 60 % 24, minutes % 60);
    Moment { iso: iso_minute(&at), at }
}

/// La partie « bot » de la page des réglages.
pub(crate) struct Section {
    pub(crate) version: i64,
    /// Le délai de sécurité est coché.
    pub(crate) on: bool,
    /// Saisie refusée, ou règles en vigueur (sans délai : la durée proposée).
    pub(crate) hours: String,
    pub(crate) choices: Vec<(&'static str, &'static str, bool)>,
    pub(crate) wrong: bool,
    /// Assouplissement qui attend : durée s'il reste un délai, clé de l'accord, heure.
    pub(crate) next: Option<(Option<u32>, &'static str, Moment)>,
    pub(crate) limits: (u32, u32, u32),
}

pub(crate) async fn stored(state: &AppState) -> Result<StoredRules, BotStoreError> {
    bot_rules::stored(&mut *state.pool.acquire().await?, state.bot_second).await
}

/// `typed` : la durée et le choix d'une saisie refusée, délai coché (sinon la durée ne se lit pas).
pub(crate) async fn section(state: &AppState, typed: Option<Typed>) -> Result<Section, BotStoreError> {
    let StoredRules { version, schedule } = stored(state).await?;
    let schedule = schedule.settled(state.clock.now());
    let wrong = typed.is_some();
    let rules = schedule.current;
    let (on, hours, second) = typed.unwrap_or_else(|| {
        let hours = rules.lockout.unwrap_or_default().hours().to_string();
        (rules.lockout.is_some(), hours, rules.second.as_str().into())
    });
    let choice = |policy: SecondPersonPolicy| (policy.as_str(), second_key(policy), policy.as_str() == second);
    Ok(Section {
        version,
        on,
        hours,
        choices: SecondPersonPolicy::ALL.map(choice).into(),
        wrong,
        next: schedule
            .next
            .map(|(rules, at)| (rules.lockout.map(KeyLockout::hours), second_key(rules.second), moment(at))),
        limits: (limits::BOT_KEY_LOCKOUT_MIN_HOURS, limits::BOT_KEY_LOCKOUT_MAX_HOURS, limits::BOT_KEY_LOCKOUT_HOURS),
    })
}

/// Un assouplissement attend-il encore ? Dit sur les pages du bot, même si l'email d'alerte n'arrive pas.
pub(crate) async fn waits(state: &AppState) -> Result<bool, BotStoreError> {
    Ok(stored(state).await?.schedule.settled(state.clock.now()).next.is_some())
}

/// Les règles qui valent maintenant, pour les pages de mise en ligne.
pub(crate) async fn in_force(state: &AppState) -> Result<BotRules, BotStoreError> {
    bot_rules::in_force(&mut *state.pool.acquire().await?, state.bot_second, state.clock.now()).await
}

/// Case du délai, durée, accord. Case décochée : la durée ne se lit pas ; une valeur inconnue est refusée, jamais lue comme
/// « pas de délai ».
fn wanted(on: &str, hours: &str, second: &str) -> Option<BotRules> {
    let lockout = match on {
        "" | "off" => None,
        "on" => Some(hours.trim().parse().ok().and_then(KeyLockout::from_hours)?),
        _ => return None,
    };
    Some(BotRules { lockout, second: SecondPersonPolicy::parse(second)? })
}

/// L'accord devient plus souple, au point qu'une personne publiera seule un changement à risque.
pub(crate) fn frees(before: SecondPersonPolicy, after: SecondPersonPolicy) -> bool {
    after < SecondPersonPolicy::Risky.min(before)
}

/// Saisie de la page : délai coché, durée, accord.
pub(crate) type Typed = (bool, String, String);

struct Effect {
    label: &'static str,
    before: String,
    after: String,
    waits: bool,
}

#[derive(Template)]
#[template(path = "admin_bot_rules_confirm.html")]
struct ConfirmPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    effects: [Effect; 2],
    /// Heure où commence ce qui attend.
    from: Option<Moment>,
    /// Un assouplissement attendait déjà : celui-ci le remplace.
    replaces: bool,
    /// Le délai apparaît ou s'allonge : il vaut aussi pour qui le coche.
    longer: bool,
    /// Voir [`frees`].
    alone: bool,
    always: bool,
    version: i64,
    /// Valeurs renvoyées à l'enregistrement.
    on: &'static str,
    hours: u32,
    second: &'static str,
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
    let query = query.unwrap_or_default();
    let [on, hours, second] = [ON, HOURS, SECOND].map(|name| field(query.as_bytes(), name));
    let Some(wanted) = wanted(&on, &hours, &second) else {
        let draft = Draft::bot((on == "on", hours, second));
        let notice = Some(Notice::Wrong(SettingError::OutOfRange(HOURS)));
        return show(&state, &headers, &principal, StatusCode::UNPROCESSABLE_ENTITY, notice, draft).await;
    };
    let now = state.clock.now();
    let read = async { Ok::<_, BotStoreError>((stored(&state).await?, lock(&state, principal.agent()).await?)) };
    let (StoredRules { version, schedule }, lock) = match read.await {
        Ok(read) => read,
        Err(error) => return internal(&error),
    };
    let old = schedule.settled(now);
    let new = match old.ask(wanted, now) {
        Ok(new) => new,
        Err(error) => return internal(&error),
    };
    // Jamais enregistrées, les mêmes valeurs s'enregistrent : elles ne suivront plus la configuration du serveur.
    if version > 0 && new == old {
        return show(&state, &headers, &principal, StatusCode::OK, Some(Notice::Unchanged), Draft::default()).await;
    }
    with_nav(&state, &headers, &principal, "/admin/settings", |tr, csrf_token, nav| {
        let second = |rules: BotRules| tr.msg(second_key(rules.second));
        let effects = [
            Effect {
                label: "setting-bot_lockout_hours",
                before: delay(&tr, old.current),
                after: delay(&tr, wanted),
                waits: new.current.lockout != wanted.lockout,
            },
            Effect {
                label: "setting-bot_second_person",
                before: second(old.current),
                after: second(wanted),
                waits: new.current.second != wanted.second,
            },
        ];
        render(&ConfirmPage {
            nav,
            csrf_token,
            purpose: "sensitive_settings",
            effects,
            from: new.next.map(|(_, at)| moment(at)),
            replaces: old.next.is_some(),
            longer: wanted.lockout > old.current.lockout,
            alone: frees(old.current.second, wanted.second),
            always: wanted.second == SecondPersonPolicy::Always,
            version,
            on: if wanted.lockout.is_some() { "on" } else { "off" },
            hours: wanted.lockout.unwrap_or_default().hours(),
            second: wanted.second.as_str(),
            lock,
            tr,
        })
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct RulesRequest {
    version: String,
    bot_lockout_on: String,
    bot_lockout_hours: String,
    bot_second_person: String,
}

pub(crate) async fn save(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Json(req): Json<RulesRequest>,
) -> Response {
    let Ok(cap) = can_change_sensitive_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(token) = presented(&headers, ReauthPurpose::SensitiveSettings) else { return refused(&state, &headers) };
    let (Some(wanted), Ok(seen)) =
        (wanted(&req.bot_lockout_on, &req.bot_lockout_hours, &req.bot_second_person), req.version.parse())
    else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let reauth = SettingsReauth { session: &session, token: &token };
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        bot_rules::save(&mut conn, &cap, reauth, (state.bot_second, wanted), seen, state.clock.now()).await
    };
    match saved.await {
        Ok(_) => no_store(StatusCode::NO_CONTENT.into_response()),
        Err(RulesError::Stale) => StatusCode::CONFLICT.into_response(),
        Err(RulesError::Locked) => (StatusCode::CONFLICT, [("X-Waqf-Refused", "locked")]).into_response(),
        Err(RulesError::Reauth) => refused(&state, &headers),
        Err(error) => internal(&error),
    }
}

/// Annule l'assouplissement qui attend.
pub(crate) async fn cancel(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let seen = field(&form, "bot_version").parse().unwrap_or(-1);
    let done = async {
        let mut conn = state.pool.acquire().await?;
        bot_rules::cancel(&mut conn, &cap, state.bot_second, seen, state.clock.now()).await
    };
    let (code, notice) = match done.await {
        Ok(Saved::Changed) => (StatusCode::OK, Notice::BotKept),
        Ok(Saved::Unchanged) => (StatusCode::OK, Notice::Unchanged),
        Err(RulesError::Stale) => (StatusCode::CONFLICT, Notice::Stale),
        Err(error) => return internal(&error),
    };
    show(&state, &headers, &principal, code, Some(notice), Draft::default()).await
}

#[cfg(test)]
mod tests {
    use super::{Timestamp, moment};

    #[test]
    fn ac_p5_t17_warned_when_someone_becomes_free_to_publish_alone() {
        use domain::bot_rules::SecondPersonPolicy::{Always, Never, Risky, RiskyAgents};
        for (before, after) in [(Always, RiskyAgents), (Risky, RiskyAgents), (Risky, Never), (RiskyAgents, Never)] {
            assert!(super::frees(before, after), "{before:?} {after:?}");
        }
        for (before, after) in [(Always, Risky), (Risky, Risky), (Never, Never), (Never, RiskyAgents), (Never, Always)]
        {
            assert!(!super::frees(before, after), "{before:?} {after:?}");
        }
    }

    #[test]
    fn ac_p5_t17_moment_is_never_early() -> Result<(), Box<dyn std::error::Error>> {
        // 1er janvier 2027, 23 h 59 (UTC).
        let base = 1_798_847_940_000_000;
        for (micros, shown) in [(0, "2027-01-01 23:59"), (1, "2027-01-02 00:00"), (60_000_000, "2027-01-02 00:00")] {
            let moment = moment(Timestamp::from_unix_micros(base + micros)?);
            assert_eq!(moment.at, shown);
            assert_eq!(moment.iso, Some(format!("{}Z", shown.replace(' ', "T"))));
        }
        Ok(())
    }
}
