//! Page `/admin/role-rights` (P2-T39, F-RBAC-6) : ce que l'agent et l'administrateur peuvent faire. Seul un propriétaire l'ouvre
//! (D20) ; il coche, relit qui gagne et qui perd quoi, puis confirme avec sa clé. Aucune attente, sauf s'il en règle une.

use askama::Template;
use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{Principal, can_change_sensitive_settings, can_manage_team};
use domain::bot_rules::KeyLockout;
use domain::rights::Right;
use domain::role_rights::{self, ADJUSTABLE, REQUIRES, RoleRights, RoleRightsError, RoleRules};
use domain::{Role, limits};
use serde::Deserialize;
use store::bot_rules::RulesError;
use store::conversation::RepoError;
use store::role_rights::{StoredRights, stored};
use store::service_settings::SettingsReauth;
use store::sessions::ReauthPurpose;
use store::team::{self, TeamError};

use crate::admin_bot_rules::{Moment, moment};
use crate::admin_settings::internal;
use crate::bot_switch::{Lock, lock};
use crate::inbox::Nav;
use crate::login::refused;
use crate::reauth::presented;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

const PAGE: &str = "/admin/role-rights";
/// Noms montrés par rôle avant « et d'autres ».
const NAMES_MAX: usize = 12;
/// Cases de deux colonnes, délai coché, sa durée et la version lue : le reste de l'adresse n'est pas lu.
const FIELDS_MAX: usize = 2 * ADJUSTABLE.len() + 3;

/// Les lignes du tableau, rangées par sujet comme on y travaille : titre, icône (celle de la navigation), droits.
const GROUPS: [(&str, &str, &[Right]); 4] = [
    (
        "roles-group-requests",
        "view-unassigned",
        &[Right::SharedMacros, Right::TagCatalog, Right::BulkReply, Right::Reception],
    ),
    ("roles-group-bot", "bot", &[Right::EditBot, Right::PublishBot, Right::ResumeBot, Right::AdministerBot]),
    ("roles-group-help", "help", &[Right::EditHelpCenter, Right::PublishHelpCenter]),
    ("roles-group-team", "team", &[Right::Settings, Right::PersonData, Right::ManageTeam, Right::AuditLog]),
];

/// La saisie d'un formulaire, telle quelle : noms cochés par colonne, et la durée si l'attente est cochée.
struct Draft {
    agent: Vec<String>,
    admin: Vec<String>,
    wait: Option<String>,
    /// Version du tableau d'où part la saisie, si l'adresse la donne.
    seen: Option<i64>,
}

/// Pourquoi une saisie est refusée.
#[derive(Clone, Copy)]
enum Wrong {
    Rights(RoleRightsError),
    Hours,
    /// Un nom que l'écran n'envoie jamais.
    Unknown,
}

impl Draft {
    fn of(rules: RoleRules) -> Self {
        Self {
            agent: names(|right| rules.rights.agent_has(right)),
            admin: names(|right| rules.rights.admin_has(right)),
            wait: rules.wait.map(|wait| wait.hours().to_string()),
            seen: None,
        }
    }

    fn read(query: &str) -> Self {
        let mut draft = Self { agent: Vec::new(), admin: Vec::new(), wait: None, seen: None };
        let (mut waits, mut hours) = (false, String::new());
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()).take(FIELDS_MAX) {
            match &*key {
                "agent" => draft.agent.push(value.into_owned()),
                "admin" => draft.admin.push(value.into_owned()),
                "wait" => waits = true,
                "version" => draft.seen = value.parse().ok(),
                "hours" => hours = value.trim().to_owned(),
                _ => {}
            }
        }
        draft.wait = waits.then_some(hours);
        draft
    }

    fn rules(&self) -> Result<RoleRules, Wrong> {
        let column = |names: &[String]| names.iter().map(|name| role_rights::parse(name)).collect::<Option<Vec<_>>>();
        let (Some(agent), Some(admin)) = (column(&self.agent), column(&self.admin)) else {
            return Err(Wrong::Unknown);
        };
        let rights = RoleRights::new(&agent, &admin).map_err(Wrong::Rights)?;
        let hours = |typed: &String| typed.parse().ok().and_then(KeyLockout::from_hours).ok_or(Wrong::Hours);
        Ok(RoleRules { rights, wait: self.wait.as_ref().map(hours).transpose()? })
    }

    /// La même saisie, en adresse de la page de confirmation.
    fn query(&self) -> String {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.extend_pairs(self.agent.iter().map(|name| ("agent", name)));
        query.extend_pairs(self.admin.iter().map(|name| ("admin", name)));
        if let Some(hours) = &self.wait {
            query.append_pair("wait", "1").append_pair("hours", hours);
        }
        if let Some(seen) = self.seen {
            query.append_pair("version", &seen.to_string());
        }
        query.finish()
    }
}

fn names(has: impl Fn(Right) -> bool) -> Vec<String> {
    ADJUSTABLE.iter().filter(|(right, _)| has(*right)).map(|(_, name)| (*name).to_owned()).collect()
}

/// Le libellé d'un droit réglable.
fn label(tr: &i18n::Tr<'_>, right: Right) -> String {
    tr.msg(&format!("roles-right-{}", role_rights::name(right).unwrap_or_default()))
}

/// Une case : `was`, ce qui est enregistré ; `waits`, un ajout enregistré qui n'a pas encore pris effet.
struct Cell {
    role: &'static str,
    role_key: &'static str,
    checked: bool,
    was: bool,
    waits: bool,
}

struct Line {
    name: &'static str,
    label: String,
    needs: Option<&'static str>,
    key: bool,
    cells: [Cell; 2],
}

/// Les personnes d'un rôle : les premiers noms, et combien d'autres.
struct People {
    names: Vec<String>,
    more: usize,
}

impl People {
    fn count(&self) -> usize {
        self.names.len().saturating_add(self.more)
    }
}

/// Ce qui est enregistré et attend sa date.
struct Waiting {
    labels: Vec<String>,
    /// Le délai demandé et celui qui vaut encore, s'ils diffèrent.
    wait: Option<String>,
    from: Moment,
    /// Adresse qui l'abandonne : la page de confirmation avec les règles en vigueur.
    drop: String,
}

#[derive(Template)]
#[template(path = "admin_role_rights.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    version: i64,
    /// Texte, et si c'est une erreur.
    notice: Option<(String, bool)>,
    /// Après un enregistrement : l'adresse qui remet comme avant.
    undo: Option<String>,
    groups: Vec<(&'static str, &'static str, Vec<Line>)>,
    people: [People; 2],
    alone: bool,
    /// Une saisie en cours : le tableau est ouvert, même pour une personne seule.
    open: bool,
    waits: bool,
    waited: bool,
    hours: String,
    stored_hours: String,
    bounds: (u32, u32),
    waiting: Option<Waiting>,
}

/// Ce qu'un rôle gagne et perd.
struct Effect {
    title: &'static str,
    people: People,
    given: Vec<String>,
    removed: Vec<String>,
}

#[derive(Template)]
#[template(path = "admin_role_rights_confirm.html")]
struct ConfirmPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    effects: Vec<Effect>,
    /// Ajouts qui attendaient et que cette demande abandonne.
    dropped: Vec<String>,
    /// Ce qui attendait déjà et reste demandé attendra plus longtemps.
    postponed: bool,
    /// Le délai demandé, s'il change.
    wait: Option<String>,
    from: Option<Moment>,
    version: i64,
    draft: Draft,
    back: String,
    /// Compte bloqué après un changement (G6) : il ne donne rien de plus.
    lock: Option<Lock>,
}

#[derive(Debug, thiserror::Error)]
enum ReadError {
    #[error(transparent)]
    Repo(#[from] RepoError),
    #[error(transparent)]
    Team(#[from] TeamError),
    #[error("ce propriétaire ne gère pas l'équipe")]
    Denied,
}

/// Le tableau enregistré, les agents et les administrateurs, et si le propriétaire est seul.
async fn read(state: &AppState, principal: &Principal) -> Result<(StoredRights, [People; 2], bool), ReadError> {
    let cap = can_manage_team(principal).map_err(|_| ReadError::Denied)?;
    let now = state.clock.now();
    let mut conn = state.pool.acquire().await.map_err(RepoError::from)?;
    let StoredRights { version, schedule } = stored(&mut conn).await?;
    let team = team::members(&mut conn, &cap, limits::TEAM_PAGE_MAX, now).await?;
    let people = |role| {
        let mut names: Vec<_> = team.members.iter().filter(|m| m.role == role).map(|m| m.name.clone()).collect();
        let more = names.len().saturating_sub(NAMES_MAX);
        names.truncate(NAMES_MAX);
        People { names, more }
    };
    let stored = StoredRights { version, schedule: schedule.settled(now) };
    Ok((stored, [people(Role::Agent), people(Role::Admin)], team.members.len() < 2))
}

enum Said {
    Nothing,
    Saved(Option<Draft>),
    Unchanged,
    /// Le tableau a changé depuis que la saisie a commencé.
    Stale,
    Wrong(Wrong),
}

/// `draft` : une saisie pas encore enregistrée.
async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    said: Said,
    draft: Option<Draft>,
) -> Response {
    let (StoredRights { version, schedule }, people, alone) = match read(state, principal).await {
        Ok(read) => read,
        Err(error) => return internal(&error),
    };
    let (current, asked) = (schedule.current, schedule.asked());
    let open = draft.is_some() || matches!(said, Said::Saved(_));
    let draft = draft.unwrap_or_else(|| Draft::of(asked));
    let status = match said {
        Said::Wrong(_) => StatusCode::UNPROCESSABLE_ENTITY,
        Said::Stale => StatusCode::CONFLICT,
        _ => StatusCode::OK,
    };
    let mut res = with_nav(state, headers, principal, PAGE, |tr, csrf_token, nav| {
        let notice = match &said {
            Said::Nothing => None,
            Said::Saved(_) => Some((tr.msg("roles-saved"), false)),
            Said::Unchanged => Some((tr.msg("roles-unchanged"), false)),
            Said::Stale => Some((tr.msg("roles-changed"), true)),
            Said::Wrong(wrong) => Some((explain(&tr, *wrong), true)),
        };
        let undo = match said {
            Said::Saved(Some(before)) => {
                Some(format!("{PAGE}/confirm?{}", Draft { seen: Some(version), ..before }.query()))
            }
            _ => None,
        };
        let line = |right: Right| {
            let name = role_rights::name(right).unwrap_or_default();
            let cell = |role, role_key, typed: &[String], has: fn(RoleRights, Right) -> bool| Cell {
                role,
                role_key,
                checked: typed.iter().any(|typed| typed == name),
                was: has(asked.rights, right),
                waits: has(asked.rights, right) && !has(current.rights, right),
            };
            Line {
                name,
                label: label(&tr, right),
                needs: REQUIRES.iter().find(|(r, _)| *r == right).and_then(|(_, needed)| role_rights::name(*needed)),
                key: right.needs_reauth(),
                cells: [
                    cell("agent", "roles-agent", &draft.agent, RoleRights::agent_has),
                    cell("admin", "roles-admin", &draft.admin, RoleRights::admin_has),
                ],
            }
        };
        let groups =
            GROUPS.map(|(title, icon, rights)| (title, icon, rights.iter().copied().map(line).collect())).into();
        let waiting = schedule.next.map(|(_, at)| Waiting {
            labels: given(&tr, current.rights, asked.rights),
            wait: (current.wait != asked.wait).then(|| {
                let until_then = tr.with("roles-wait-until-then", hours(&tr, current.wait));
                format!("{}{}{}. {until_then}", tr.msg("roles-wait"), tr.msg("roles-colon"), hours(&tr, asked.wait))
            }),
            from: moment(at),
            drop: format!("{PAGE}/confirm?{}", Draft { seen: Some(version), ..Draft::of(current) }.query()),
        });
        render(&Page {
            nav,
            csrf_token,
            version,
            notice,
            undo,
            groups,
            people,
            alone,
            open,
            waits: draft.wait.is_some(),
            waited: asked.wait.is_some(),
            hours: draft.wait.unwrap_or_default(),
            stored_hours: asked.wait.map(|wait| wait.hours().to_string()).unwrap_or_default(),
            bounds: (limits::BOT_KEY_LOCKOUT_MIN_HOURS, limits::BOT_KEY_LOCKOUT_MAX_HOURS),
            waiting,
            tr,
        })
    })
    .await;
    if res.status().is_success() {
        *res.status_mut() = status;
    }
    res
}

fn explain(tr: &i18n::Tr<'_>, wrong: Wrong) -> String {
    match wrong {
        Wrong::Rights(RoleRightsError::Requires(needed)) => tr.with("roles-error-needs", label(tr, needed)),
        Wrong::Rights(RoleRightsError::AdminLacks(right)) => tr.with("roles-error-admin", label(tr, right)),
        Wrong::Hours => tr.with("settings-out-of-range", tr.msg("roles-wait-hours")),
        Wrong::Rights(RoleRightsError::Fixed(_)) | Wrong::Unknown => tr.msg("roles-error-unknown"),
    }
}

/// Un délai, en toutes lettres.
fn hours(tr: &i18n::Tr<'_>, wait: Option<KeyLockout>) -> String {
    wait.map_or_else(|| tr.msg("roles-wait-none"), |wait| tr.with("settings-hours", wait.hours()))
}

/// Droits que `after` donne à l'agent ou à l'administrateur et que `before` ne donnait pas, avec le rôle.
fn given(tr: &i18n::Tr<'_>, before: RoleRights, after: RoleRights) -> Vec<String> {
    let gained = |role: &str, right: Right, had: bool, has: bool| {
        (has && !had).then(|| format!("{}{}{}", tr.msg(role), tr.msg("roles-colon"), label(tr, right)))
    };
    let agent =
        ADJUSTABLE.iter().map(|(right, _)| ("roles-agent", *right, before.agent_has(*right), after.agent_has(*right)));
    let admin =
        ADJUSTABLE.iter().map(|(right, _)| ("roles-admin", *right, before.admin_has(*right), after.admin_has(*right)));
    agent.chain(admin).filter_map(|(role, right, had, has)| gained(role, right, had, has)).collect()
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    if can_change_sensitive_settings(&principal).is_err() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let query = query.unwrap_or_default();
    let (said, draft) = match query.split_once('&') {
        // Ce qui valait avant : une adresse illisible n'offre pas de retour.
        Some(("saved=1", before)) => {
            let before = Draft::read(before);
            (Said::Saved(before.rules().is_ok().then_some(before)), None)
        }
        _ if query == "start=1" => (Said::Nothing, Some(Draft::of(RoleRules::STARTING))),
        _ => (Said::Nothing, None),
    };
    show(&state, &headers, &principal, said, draft).await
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
    let draft = Draft::read(&query.unwrap_or_default());
    let (StoredRights { version, schedule: old }, [agents, admins], _) = match read(&state, &principal).await {
        Ok(read) => read,
        Err(error) => return internal(&error),
    };
    // Sinon, la saisie remettrait sans le dire ce qu'un autre propriétaire vient de changer.
    if draft.seen.is_some_and(|seen| seen != version) {
        return show(&state, &headers, &principal, Said::Stale, None).await;
    }
    let wanted = match draft.rules() {
        Ok(wanted) => wanted,
        Err(wrong) => return show(&state, &headers, &principal, Said::Wrong(wrong), Some(draft)).await,
    };
    let new = match old.ask(wanted, state.clock.now()) {
        Ok(new) => new,
        Err(error) => return internal(&error),
    };
    if new == old {
        return show(&state, &headers, &principal, Said::Unchanged, None).await;
    }
    let lock = match old.current.loosened_by(wanted) {
        true => lock(&state, principal.agent()).await,
        false => Ok(None),
    };
    let lock = match lock {
        Ok(lock) => lock,
        Err(error) => return internal(&error),
    };
    with_nav(&state, &headers, &principal, PAGE, |tr, csrf_token, nav| {
        let (before, asked) = (old.current, old.asked());
        let effect = |title, people, has: fn(RoleRights, Right) -> bool| {
            let changed = |from: RoleRights, to: RoleRights| -> Vec<String> {
                let lines = ADJUSTABLE.iter().filter(|(right, _)| has(to, *right) && !has(from, *right));
                lines.map(|(right, _)| label(&tr, *right)).collect()
            };
            let (given, removed) = (changed(before.rights, wanted.rights), changed(wanted.rights, before.rights));
            Effect { title, people, given, removed }
        };
        let effects = [
            effect("roles-agents", agents, RoleRights::agent_has as fn(RoleRights, Right) -> bool),
            effect("roles-admins", admins, RoleRights::admin_has),
        ];
        let effects = effects.into_iter().filter(|e| !e.given.is_empty() || !e.removed.is_empty()).collect();
        // Ce qui attendait et n'est plus demandé ; `before` a déjà ce qui vaut.
        let waited = given(&tr, before.rights, asked.rights);
        let still = given(&tr, before.rights, wanted.rights);
        let kept =
            waited.iter().any(|line| still.contains(line)) || (asked.wait != before.wait && asked.wait == wanted.wait);
        let postponed = old.next.is_some() && new.next.is_some() && kept;
        let dropped = waited.into_iter().filter(|line| !still.contains(line)).collect();
        render(&ConfirmPage {
            nav,
            csrf_token,
            purpose: "sensitive_settings",
            effects,
            dropped,
            postponed,
            wait: (before.wait != wanted.wait || asked.wait != wanted.wait).then(|| hours(&tr, wanted.wait)),
            from: new.next.map(|(_, at)| moment(at)),
            version,
            back: format!("{PAGE}?saved=1&{}", Draft::of(asked).query()),
            draft,
            lock,
            tr,
        })
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct RightsRequest {
    version: String,
    /// Noms séparés par une espace.
    agent: String,
    admin: String,
    /// Vide : aucune attente.
    hours: String,
}

pub(crate) async fn save(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Json(req): Json<RightsRequest>,
) -> Response {
    let Ok(cap) = can_change_sensitive_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(token) = presented(&headers, ReauthPurpose::SensitiveSettings) else { return refused(&state, &headers) };
    let column = |names: &str| names.split_whitespace().map(str::to_owned).collect();
    let wait = Some(req.hours).filter(|hours| !hours.is_empty());
    let draft = Draft { agent: column(&req.agent), admin: column(&req.admin), wait, seen: None };
    let (Ok(wanted), Ok(seen)) = (draft.rules(), req.version.parse()) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let reauth = SettingsReauth { session: &session, token: &token };
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        store::role_rights::save(&mut conn, &cap, reauth, wanted, seen, state.clock.now()).await
    };
    match saved.await {
        Ok(_) => no_store(StatusCode::NO_CONTENT.into_response()),
        Err(RulesError::Stale) => StatusCode::CONFLICT.into_response(),
        Err(RulesError::Locked) => (StatusCode::CONFLICT, [("X-Waqf-Refused", "locked")]).into_response(),
        Err(RulesError::Reauth) => refused(&state, &headers),
        Err(error) => internal(&error),
    }
}
