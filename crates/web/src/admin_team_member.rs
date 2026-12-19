//! Page d'un compte de l'équipe, `/admin/team/{id}` (P5-T14d2b1, SPEC F-RBAC-4 et 5, G8, G10) : changer son rôle,
//! désactiver ou réactiver son compte. La page n'existe que pour qui peut gérer ce compte (`CanManageTeam`, D16, puis
//! `rights::may_change`) : 404 sinon, sans dire si le compte existe. Chaque geste exige une ré-authentification par
//! passkey faite pour la gestion de l'équipe (`X-Waqf-Reauth`), consommée par lui seul ; `store::team` relit ensuite
//! les rôles sous verrou, applique G8 et G10, écrit le journal et l'annonce.

use askama::Template;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::header::LOCATION;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{AccountState, CanManageTeam, can_manage_team};
use domain::rights::{TeamChange, may_change};
use domain::{AgentId, Role};
use serde::Deserialize;
use sqlx::{Postgres, Transaction};
use store::agents;
use store::sessions::{self, ReauthPurpose, SessionError};
use store::team::{self, TeamError};

use crate::admin_team::role_key;
use crate::login::refused;
use crate::reauth::presented;
use crate::session::signed_in;
use crate::{AppState, assets, i18n, no_store, render, with_csrf};

/// Rôle proposé dans la liste : valeur envoyée et clé de traduction.
struct RoleChoice {
    value: &'static str,
    key: &'static str,
}

#[derive(Template)]
#[template(path = "admin_team_member.html")]
struct MemberPage<'a> {
    tr: i18n::Tr<'a>,
    csrf_token: String,
    purpose: &'static str,
    id: String,
    name: String,
    role: &'static str,
    roles: Vec<RoleChoice>,
    disabled: bool,
}

fn internal(error: &dyn std::fmt::Display) -> Response {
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
    if may_change(cap.agent(), cap.role(), &TeamChange::Account { target, role }).is_err() {
        return Ok(None);
    }
    Ok(agents::display_name(&mut conn, target).await?.map(|name| (name, role, account)))
}

pub(crate) async fn page(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let principal = match signed_in(&state, &headers).await {
        Ok(Some((_, principal))) => principal,
        Ok(None) => return (StatusCode::SEE_OTHER, [(LOCATION, HeaderValue::from_static("/login"))]).into_response(),
        Err(error) => return internal(&error),
    };
    let (Ok(cap), Ok(target)) = (can_manage_team(&principal), AgentId::parse(&id)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (name, role, account) = match manageable(&state, &cap, target).await {
        Ok(Some(found)) => found,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return internal(&error),
    };
    let roles = [Role::Viewer, Role::Agent, Role::Admin, Role::Owner]
        .into_iter()
        .filter(|to| may_change(cap.agent(), cap.role(), &TeamChange::SetRole { target, from: role, to: *to }).is_ok())
        .map(|to| RoleChoice { value: to.as_str(), key: role_key(to) })
        .collect();
    let disabled = account == AccountState::Disabled;
    with_csrf(&state, &headers, |tr, csrf_token| {
        render(&MemberPage {
            tr,
            csrf_token,
            purpose: "manage_team",
            id: target.to_string(),
            name,
            role: role_key(role),
            roles,
            disabled,
        })
    })
}

#[derive(Deserialize)]
pub(crate) struct RoleRequest {
    role: String,
}

#[derive(Deserialize)]
pub(crate) struct AccessRequest {
    disabled: bool,
}

/// Pourquoi un geste est refusé avant de toucher à l'équipe.
enum Refusal {
    /// Pas le droit de gérer l'équipe (D16) : 404, comme la page.
    NotFound,
    /// Pas de session, ou pas de ré-authentification valable pour ce geste.
    Reauth,
    Internal(SessionError),
}

impl Refusal {
    fn response(self, state: &AppState, headers: &HeaderMap) -> Response {
        match self {
            Refusal::NotFound => StatusCode::NOT_FOUND.into_response(),
            Refusal::Reauth => refused(state, headers),
            Refusal::Internal(error) => internal(&error),
        }
    }
}

/// La capacité de la personne et la transaction du geste, où sa ré-authentification pour la gestion de l'équipe est
/// déjà consommée : le geste s'y fait, et seul un geste réussi la valide (un refus garde le jeton, comme `passkeys`).
async fn authorized(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(CanManageTeam, Transaction<'static, Postgres>), Refusal> {
    let now = state.clock.now();
    let checked = async {
        let Some((hash, principal)) = signed_in(state, headers).await? else { return Ok(Err(Refusal::Reauth)) };
        let Ok(cap) = can_manage_team(&principal) else { return Ok(Err(Refusal::NotFound)) };
        let Some(token) = presented(headers, ReauthPurpose::ManageTeam) else { return Ok(Err(Refusal::Reauth)) };
        let mut tx = state.pool.begin().await?;
        if !sessions::consume_reauth(&mut tx, &hash, principal.agent(), &token, now).await? {
            return Ok(Err(Refusal::Reauth));
        }
        Ok::<_, SessionError>(Ok((cap, tx)))
    };
    checked.await.unwrap_or_else(|error| Err(Refusal::Internal(error)))
}

/// Réponse au geste ; la transaction n'est validée (jeton consommé, changement écrit) que s'il a réussi.
async fn finish(tx: Transaction<'static, Postgres>, done: Result<(), TeamError>) -> Response {
    let done = match done {
        Ok(()) => tx.commit().await.map_err(TeamError::from),
        Err(error) => Err(error),
    };
    match done {
        Ok(()) => no_store(Json(serde_json::json!({ "done": true })).into_response()),
        Err(TeamError::Refused(_) | TeamError::Grants(_)) => StatusCode::FORBIDDEN.into_response(),
        Err(TeamError::NotFound) => StatusCode::NOT_FOUND.into_response(),
        Err(TeamError::Disabled | TeamError::Stale) => StatusCode::CONFLICT.into_response(),
        Err(error) => internal(&error),
    }
}

pub(crate) async fn set_role(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<RoleRequest>,
) -> Response {
    let (cap, mut tx) = match authorized(&state, &headers).await {
        Ok(gate) => gate,
        Err(refusal) => return refusal.response(&state, &headers),
    };
    let Ok(target) = AgentId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    // L'ancien rôle `kb_editor` n'est plus attribuable (migration 0050) : refusé comme un rôle inconnu.
    let Some(to) = Role::parse(&req.role).filter(|role| *role != Role::KbEditor) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let done = team::set_role(&mut tx, &cap, target, to, state.clock.now()).await;
    finish(tx, done).await
}

pub(crate) async fn set_access(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<AccessRequest>,
) -> Response {
    let (cap, mut tx) = match authorized(&state, &headers).await {
        Ok(gate) => gate,
        Err(refusal) => return refusal.response(&state, &headers),
    };
    let Ok(target) = AgentId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let done = team::set_disabled(&mut tx, &cap, target, req.disabled, state.clock.now()).await;
    finish(tx, done).await
}
