//! Page d'un compte de l'équipe, `/admin/team/{id}` (P5-T14d2b1, SPEC F-RBAC-4 et 5, G8, G10) : changer son rôle,
//! désactiver ou réactiver son compte, fermer ses sessions (P2-T21b), cocher ou retirer ses droits en plus (P5-T14d2b2, F-RBAC-3). La page n'existe que pour qui peut gérer ce compte (`CanManageTeam`, D16, puis
//! `rights::may_change`) : 404 sinon, sans dire si le compte existe. Chaque geste exige une ré-authentification par
//! passkey faite pour la gestion de l'équipe (`X-Waqf-Reauth`), consommée par lui seul ; `store::team` relit ensuite
//! les rôles sous verrou, applique G8 et G10, écrit le journal et l'annonce.

use askama::Template;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{AccountState, CanManageTeam, can_manage_team};
use domain::rights::{Extra, GrantLength, TeamChange, active_extras, may_change};
use domain::{AgentId, Role};
use serde::Deserialize;
use sqlx::{Postgres, Transaction};
use store::agents;
use store::conversation::RepoError;
use store::sessions::{self, ReauthPurpose, SessionError};
use store::team::{self, TeamError};

use crate::admin_team::{day, extra_key, role_key};
use crate::inbox::Nav;
use crate::login::refused;
use crate::reauth::presented;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

/// Rôle proposé dans la liste : valeur envoyée et clé de traduction.
pub(crate) struct RoleChoice {
    pub(crate) value: &'static str,
    pub(crate) key: &'static str,
}

/// Droit en plus proposé sur la page d'un agent : coché s'il est actif, avec sa date de fin.
struct ExtraChoice {
    value: &'static str,
    key: &'static str,
    held: bool,
    until: Option<String>,
    /// D11 et D12 seulement : une durée peut être donnée (F-RBAC-3).
    may_expire: bool,
    /// Son rôle le donne déjà (P2-T39).
    by_role: bool,
    /// L'auteur ne l'a pas par son rôle : il peut le retirer, pas le donner.
    blocked: bool,
    /// Celui qu'il exige (D11 sans D10 est refusé) : valeur et clé. La page coche les deux.
    needs: Option<(&'static str, &'static str)>,
}

#[derive(Template)]
#[template(path = "admin_team_member.html")]
struct MemberPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    id: String,
    name: String,
    role: &'static str,
    roles: Vec<RoleChoice>,
    extras: Vec<ExtraChoice>,
    /// Au moins un droit en plus actif (liste montrée avant la ré-authentification).
    held_any: bool,
    /// Bornes d'une durée (`domain::limits`).
    days: (u16, u16),
    disabled: bool,
}

pub(crate) fn internal(error: &dyn std::fmt::Display) -> Response {
    tracing::error!(%error, "écran Équipe : erreur");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

/// Le compte visé, s'il existe et que l'auteur peut le gérer (G8, G10) : son nom, son rôle et son état.
async fn manageable(
    state: &AppState,
    cap: &CanManageTeam,
    target: AgentId,
) -> Result<Option<(String, Role, AccountState)>, sqlx::Error> {
    let mut conn = state.pool.acquire().await?;
    let Some((role, account)) = agents::account(&mut conn, target).await? else { return Ok(None) };
    if may_change(cap.agent(), cap.access(), &TeamChange::Account { target, role }).is_err() {
        return Ok(None);
    }
    Ok(agents::display_name(&mut conn, target).await?.map(|name| (name, role, account)))
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (Ok(cap), Ok(target)) = (can_manage_team(&principal), AgentId::parse(&id)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (name, role, account) = match manageable(&state, &cap, target).await {
        Ok(Some(found)) => found,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            store::tally::note_error(&error);
            return internal(&error);
        }
    };
    let roles = [Role::Viewer, Role::Agent, Role::Admin, Role::Owner]
        .into_iter()
        .filter(|to| {
            may_change(cap.agent(), cap.access(), &TeamChange::SetRole { target, from: role, to: *to }).is_ok()
        })
        .map(|to| RoleChoice { value: to.as_str(), key: role_key(to) })
        .collect();
    let disabled = account == AccountState::Disabled;
    let extras = if role == Role::Agent && !disabled {
        match extra_choices(&state, &cap, target).await {
            Ok(extras) => extras,
            Err(error) => return internal(&error),
        }
    } else {
        Vec::new()
    };
    let held_any = extras.iter().any(|e| e.held);
    with_nav(&state, &headers, &principal, "/admin/team", |tr, csrf_token, nav| {
        render(&MemberPage {
            nav,
            tr,
            csrf_token,
            purpose: "manage_team",
            id: target.to_string(),
            name,
            role: role_key(role),
            roles,
            extras,
            held_any,
            days: (domain::limits::GRANT_MIN_DAYS, domain::limits::GRANT_MAX_DAYS),
            disabled,
        })
    })
    .await
}

/// Les huit droits en plus, cochés s'ils sont actifs maintenant.
async fn extra_choices(state: &AppState, cap: &CanManageTeam, target: AgentId) -> Result<Vec<ExtraChoice>, RepoError> {
    let now = state.clock.now();
    let mut conn = state.pool.acquire().await?;
    let grants = agents::grants(&mut conn, target).await?;
    let active = active_extras(&grants, now);
    let table = store::role_rights::in_force(&mut conn, now).await?;
    Ok(Extra::ALL
        .into_iter()
        .map(|extra| ExtraChoice {
            value: extra.as_str(),
            key: extra_key(extra),
            held: active.contains(extra),
            until: grants
                .iter()
                .find(|g| g.extra() == extra && active.contains(extra))
                .and_then(|g| g.ends_at())
                .map(day),
            may_expire: extra.may_expire(),
            by_role: table.agent_has(extra.right()),
            blocked: !cap.access().may_give(extra) && !active.contains(extra),
            needs: extra.requires().map(|needed| (needed.as_str(), extra_key(needed))),
        })
        .collect())
}

#[derive(Deserialize)]
pub(crate) struct RoleRequest {
    role: String,
}

#[derive(Deserialize)]
pub(crate) struct AccessRequest {
    disabled: bool,
}

/// Un droit à cocher, avec sa durée en jours (sans durée : sans fin).
#[derive(Deserialize)]
pub(crate) struct GiveRequest {
    extra: String,
    days: Option<u16>,
}

/// Droits à cocher et droits à retirer, en un seul geste.
#[derive(Deserialize)]
pub(crate) struct ExtrasRequest {
    give: Vec<GiveRequest>,
    remove: Vec<String>,
}

/// Droits à cocher avec leur durée, et droits à retirer.
struct ExtrasWanted {
    give: Vec<(Extra, GrantLength)>,
    remove: Vec<Extra>,
}

/// La demande lue en types du domaine ; `None` si elle est vide ou fausse (422). Sa longueur est bornée par le corps
/// (`limits::TEAM_FORM_MAX_BYTES`) et, une fois lue, par le refus des doublons : au plus les huit droits en plus.
fn extras_wanted(req: &ExtrasRequest) -> Option<ExtrasWanted> {
    if req.give.is_empty() && req.remove.is_empty() {
        return None;
    }
    let mut give = Vec::new();
    for item in &req.give {
        let length = match item.days {
            Some(days) => GrantLength::days(days).ok()?,
            None => GrantLength::FOREVER,
        };
        give.push((Extra::parse(&item.extra)?, length));
    }
    let remove = req.remove.iter().map(|name| Extra::parse(name)).collect::<Option<Vec<_>>>()?;
    // Un même droit nommé deux fois (ou à la fois donné et retiré) est une demande fausse, pas un retrait discret.
    let named: Vec<Extra> = give.iter().map(|(extra, _)| *extra).chain(remove.iter().copied()).collect();
    if Extra::ALL.iter().any(|extra| named.iter().filter(|e| *e == extra).count() > 1) {
        return None;
    }
    Some(ExtrasWanted { give, remove })
}

/// Pourquoi un geste est refusé avant de toucher à l'équipe.
pub(crate) enum Refusal {
    /// Pas le droit de gérer l'équipe (D16) : 404, comme la page.
    NotFound,
    /// Pas de ré-authentification valable pour ce geste.
    Reauth,
    /// L'équipe a changé entre-temps (`TeamError::Stale`), ou la base a échoué.
    Team(TeamError),
    Internal(SessionError),
}

impl Refusal {
    pub(crate) fn response(self, state: &AppState, headers: &HeaderMap) -> Response {
        match self {
            Refusal::NotFound => StatusCode::NOT_FOUND.into_response(),
            Refusal::Reauth => refused(state, headers),
            Refusal::Team(error) => team_refused(&error),
            Refusal::Internal(error) => internal(&error),
        }
    }
}

/// La capacité de la personne et la transaction du geste, où sa ré-authentification pour la gestion de l'équipe est
/// déjà consommée, les comptes de l'auteur et de `target` (absent : l'auteur seul) pris avant : le geste s'y fait, et seul un geste réussi la valide (un refus garde le jeton, comme `passkeys`).
pub(crate) async fn authorized(
    state: &AppState,
    Signed { session: hash, principal }: Signed,
    headers: &HeaderMap,
    target: Option<AgentId>,
) -> Result<(CanManageTeam, Transaction<'static, Postgres>), Refusal> {
    let now = state.clock.now();
    let checked = async {
        let Ok(cap) = can_manage_team(&principal) else { return Ok(Err(Refusal::NotFound)) };
        let Some(token) = presented(headers, ReauthPurpose::ManageTeam) else { return Ok(Err(Refusal::Reauth)) };
        let mut tx = state.pool.begin().await?;
        if let Err(error) = team::hold(&mut tx, &cap, target.unwrap_or(cap.agent()), state.clock.now()).await {
            return Ok(Err(Refusal::Team(error)));
        }
        if !sessions::consume_reauth(&mut tx, &hash, principal.agent(), &token, now).await? {
            return Ok(Err(Refusal::Reauth));
        }
        Ok::<_, SessionError>(Ok((cap, tx)))
    };
    checked.await.unwrap_or_else(|error| Err(Refusal::Internal(error)))
}

/// Réponse au geste ; la transaction n'est validée (jeton consommé, changement écrit) que s'il a réussi.
async fn finish(tx: Transaction<'static, Postgres>, done: Result<(), TeamError>) -> Response {
    finish_with(tx, done, serde_json::json!({ "done": true })).await
}

/// Comme `finish`, avec la réponse d'un geste réussi.
pub(crate) async fn finish_with(
    tx: Transaction<'static, Postgres>,
    done: Result<(), TeamError>,
    ok: serde_json::Value,
) -> Response {
    let done = match done {
        Ok(()) => tx.commit().await.map_err(TeamError::from),
        Err(error) => Err(error),
    };
    match done {
        Ok(()) => no_store(Json(ok).into_response()),
        Err(error) => team_refused(&error),
    }
}

fn team_refused(error: &TeamError) -> Response {
    match error {
        TeamError::Refused(_) => StatusCode::FORBIDDEN.into_response(),
        // Droit qui en exige un autre (un compte qui n'est pas agent est déjà refusé par `may_change`, en 403).
        TeamError::Grants(_) => StatusCode::UNPROCESSABLE_ENTITY.into_response(),
        TeamError::NotFound => StatusCode::NOT_FOUND.into_response(),
        TeamError::Disabled | TeamError::Stale | TeamError::Taken => StatusCode::CONFLICT.into_response(),
        error => internal(error),
    }
}

pub(crate) async fn set_role(
    State(state): State<AppState>,
    signed: Signed,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<RoleRequest>,
) -> Response {
    let target = AgentId::parse(&id).ok();
    let (cap, mut tx) = match authorized(&state, signed, &headers, target).await {
        Ok(gate) => gate,
        Err(refusal) => return refusal.response(&state, &headers),
    };
    let Some(target) = target else { return StatusCode::NOT_FOUND.into_response() };
    // L'ancien rôle `kb_editor` n'est plus attribuable (migration 0050) : refusé comme un rôle inconnu.
    let Some(to) = Role::parse(&req.role).filter(|role| *role != Role::KbEditor) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let done = team::set_role(&mut tx, &cap, target, to, state.clock.now()).await;
    finish(tx, done).await
}

pub(crate) async fn set_access(
    State(state): State<AppState>,
    signed: Signed,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<AccessRequest>,
) -> Response {
    let target = AgentId::parse(&id).ok();
    let (cap, mut tx) = match authorized(&state, signed, &headers, target).await {
        Ok(gate) => gate,
        Err(refusal) => return refusal.response(&state, &headers),
    };
    let Some(target) = target else { return StatusCode::NOT_FOUND.into_response() };
    let done = team::set_disabled(&mut tx, &cap, target, req.disabled, state.clock.now()).await;
    finish(tx, done).await
}

/// Ferme toutes les sessions du compte (F-AUTH-4) : ordinateur partagé, appareil perdu. Rien d'autre ne change.
pub(crate) async fn close_sessions(
    State(state): State<AppState>,
    signed: Signed,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let target = AgentId::parse(&id).ok();
    let (cap, mut tx) = match authorized(&state, signed, &headers, target).await {
        Ok(gate) => gate,
        Err(refusal) => return refusal.response(&state, &headers),
    };
    let Some(target) = target else { return StatusCode::NOT_FOUND.into_response() };
    let done = team::close_sessions(&mut tx, &cap, target, state.clock.now()).await;
    finish(tx, done).await
}

/// Retire puis coche des droits en plus (retirer D10 emporte D11) : tout ou rien, dans la transaction du geste.
pub(crate) async fn set_extras(
    State(state): State<AppState>,
    signed: Signed,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<ExtrasRequest>,
) -> Response {
    let target = AgentId::parse(&id).ok();
    let (cap, mut tx) = match authorized(&state, signed, &headers, target).await {
        Ok(gate) => gate,
        Err(refusal) => return refusal.response(&state, &headers),
    };
    let Some(target) = target else { return StatusCode::NOT_FOUND.into_response() };
    let Some(ExtrasWanted { give, remove }) = extras_wanted(&req) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let done = team::change_extras(&mut tx, &cap, target, &give, &remove, state.clock.now()).await;
    finish(tx, done).await
}
