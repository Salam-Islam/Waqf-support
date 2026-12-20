//! Inviter une personne depuis l'écran Équipe, `/admin/team/invite` (P5-T14d2b3, SPEC F-AUTH-2, F-RBAC-4, G10) :
//! seulement avec un rôle que l'auteur peut donner (jamais propriétaire ni l'ancien `kb_editor`), après une
//! ré-authentification par passkey pour la gestion de l'équipe. Le lien d'invitation est rendu une seule fois, à
//! l'auteur, qui le transmet ; seule l'empreinte du jeton est gardée (INV-9). La page liste les liens vivants que
//! l'auteur aurait pu créer, et chacun se retire (P5-T14d2b4).

use askama::Template;
use axum::Json;
use axum::extract::State;
use axum::http::header::LOCATION;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{CanManageTeam, can_manage_team};
use domain::rights::{TeamChange, may_change};
use domain::{EmailAddress, Role, limits};
use serde::Deserialize;
use store::team::{self, TeamError};

use crate::admin_team::{day, role_key};
use crate::admin_team_member::{RoleChoice, authorized, finish_with, internal};
use crate::invitation::new_invitation_token;
use crate::session::signed_in;
use crate::{AppState, assets, i18n, render, with_csrf};

#[derive(Template)]
#[template(path = "admin_team_invite.html")]
struct InvitePage<'a> {
    tr: i18n::Tr<'a>,
    csrf_token: String,
    purpose: &'static str,
    roles: Vec<RoleChoice>,
    open: Vec<OpenRow>,
    /// Liste coupée à `limits::OPEN_INVITATIONS_MAX`.
    cut: bool,
}

/// Lien vivant montré sur la page : adresse, rôle, dernier jour.
struct OpenRow {
    email: String,
    role: &'static str,
    until: String,
}

pub(crate) async fn page(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let principal = match signed_in(&state, &headers).await {
        Ok(Some((_, principal))) => principal,
        Ok(None) => return (StatusCode::SEE_OTHER, [(LOCATION, HeaderValue::from_static("/login"))]).into_response(),
        Err(error) => return internal(&error),
    };
    let Ok(cap) = can_manage_team(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let roles = [Role::Viewer, Role::Agent, Role::Admin, Role::Owner]
        .into_iter()
        .filter(|role| may_change(cap.agent(), cap.role(), &TeamChange::Invite { role: *role }).is_ok())
        .map(|role| RoleChoice { value: role.as_str(), key: role_key(role) })
        .collect();
    let (open, cut) = match open_rows(&state, &cap).await {
        Ok(found) => found,
        Err(error) => return internal(&error),
    };
    with_csrf(&state, &headers, |tr, csrf_token| {
        render(&InvitePage { tr, csrf_token, purpose: "manage_team", roles, open, cut })
    })
}

async fn open_rows(state: &AppState, cap: &CanManageTeam) -> Result<(Vec<OpenRow>, bool), TeamError> {
    let mut conn = state.pool.acquire().await?;
    let (open, cut) = team::open_invitations(&mut conn, cap, limits::OPEN_INVITATIONS_MAX, state.clock.now()).await?;
    let rows = open
        .iter()
        .map(|i| OpenRow { email: i.email().to_owned(), role: role_key(i.role()), until: day(i.expires_at()) })
        .collect();
    Ok((rows, cut))
}

#[derive(Deserialize)]
pub(crate) struct InviteRequest {
    email: String,
    role: String,
}

pub(crate) async fn invite(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<InviteRequest>,
) -> Response {
    let (cap, mut tx) = match authorized(&state, &headers).await {
        Ok(gate) => gate,
        Err(refusal) => return refusal.response(&state, &headers),
    };
    // L'ancien rôle `kb_editor` n'est plus attribuable (migration 0050) : refusé comme un rôle inconnu.
    let (Ok(email), Some(role)) =
        (EmailAddress::parse(&req.email), Role::parse(&req.role).filter(|role| *role != Role::KbEditor))
    else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let (token, hash) = match new_invitation_token() {
        Ok(drawn) => drawn,
        Err(error) => return internal(&error),
    };
    let done = team::invite(&mut tx, &cap, &hash, &email, role, state.clock.now()).await;
    let link = format!("{}/invitation/{}", state.settings.public_origin.as_str(), token.as_str());
    finish_with(tx, done, serde_json::json!({ "link": link })).await
}

#[derive(Deserialize)]
pub(crate) struct RevokeRequest {
    email: String,
}

/// Retire le lien vivant d'une adresse (404 s'il n'y en a pas que l'auteur aurait pu créer).
pub(crate) async fn revoke(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<RevokeRequest>,
) -> Response {
    let (cap, mut tx) = match authorized(&state, &headers).await {
        Ok(gate) => gate,
        Err(refusal) => return refusal.response(&state, &headers),
    };
    let Ok(email) = EmailAddress::parse(&req.email) else { return StatusCode::UNPROCESSABLE_ENTITY.into_response() };
    let done = team::revoke_invitation(&mut tx, &cap, &email, state.clock.now()).await;
    finish_with(tx, done, serde_json::json!({ "done": true })).await
}
