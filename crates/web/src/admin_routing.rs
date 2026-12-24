//! Page `/admin/routing` (P2-T25a, SPEC F-COLLAB-6) : à qui vont les nouvelles demandes. Les équipes, destinations des
//! règles, s'y créent, se modifient et se retirent avec le droit « réglages » (D17) ; sans lui, 404.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{FromRequestParts, Path, RawQuery, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{CanChangeSettings, Principal, can_change_settings};
use domain::routing::RoutingName;
use domain::{AgentId, TeamId, limits};
use store::agents::Assignable;
use store::teams::{self, Team, TeamError};

use crate::admin_rules::{self, RuleLine, Trial};
use crate::admin_tags::field_among;
use crate::inbox::Nav;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

/// Une personne qui peut traiter des demandes, et si elle est choisie.
struct Member {
    id: String,
    name: String,
    chosen: bool,
}

/// Formulaire d'une équipe ; `id` et `version` vides pour une nouvelle.
struct TeamForm {
    id: String,
    version: i64,
    /// Nom enregistré : le titre, même quand la saisie est refusée.
    title: String,
    name: String,
    members: Vec<Member>,
    /// Refus de cet envoi : clé de traduction.
    error: Option<&'static str>,
}

#[derive(Template)]
#[template(path = "admin_routing.html")]
struct RoutingPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    saved: bool,
    error: Option<&'static str>,
    rules: Vec<RuleLine>,
    trial: Trial,
    teams: Vec<TeamForm>,
    new_team: TeamForm,
    name_max: usize,
}

/// Le droit de changer les réglages, extrait après la session ; 404 sans lui.
pub(crate) struct Settler(pub(crate) CanChangeSettings, pub(crate) Principal);

impl FromRequestParts<AppState> for Settler {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let Signed { principal, .. } = Signed::from_request_parts(parts, state).await?;
        let can = can_change_settings(&principal).map_err(|_| StatusCode::NOT_FOUND.into_response())?;
        Ok(Self(can, principal))
    }
}

/// Un envoi refusé : l'équipe visée (`None` : la nouvelle), la version que montrait la page, sa saisie et la raison.
struct Refusal {
    team: Option<TeamId>,
    seen: i64,
    name: String,
    members: Vec<AgentId>,
    error: &'static str,
}

pub(crate) fn internal(error: &dyn std::fmt::Display) -> Response {
    tracing::error!(%error, "page de la répartition : erreur");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

fn members(agents: &[Assignable], chosen: &[AgentId]) -> Vec<Member> {
    let chosen: Vec<String> = chosen.iter().map(ToString::to_string).collect();
    let member =
        |a: &Assignable| Member { chosen: chosen.contains(&a.id), id: a.id.clone(), name: a.display_name.clone() };
    agents.iter().map(member).collect()
}

async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    (status, saved, error): (StatusCode, bool, Option<&'static str>),
    refusal: Option<Refusal>,
    query: Option<&str>,
) -> Response {
    let facts = match admin_rules::facts(state).await {
        Ok(facts) => facts,
        Err(error) => return internal(&error),
    };
    // L'équipe visée vient d'être retirée : son formulaire n'est plus là pour dire le refus.
    let gone = refusal.as_ref().and_then(|r| r.team).is_some_and(|id| facts.teams.iter().all(|t| t.id != id));
    let error = error.or(gone.then_some("routing-stale"));
    let form = |team: Option<Team>| {
        let refused = refusal.as_ref().filter(|r| r.team == team.as_ref().map(|t| t.id));
        let known = team.as_ref().map(|t| t.members.as_slice()).unwrap_or_default();
        TeamForm {
            id: team.as_ref().map(|t| t.id.as_uuid().hyphenated().to_string()).unwrap_or_default(),
            // La version vue par la page refusée : corrigée puis renvoyée, elle reste périmée si l'équipe a changé.
            version: refused.map(|r| r.seen).or(team.as_ref().map(|t| t.version)).unwrap_or_default(),
            members: members(&facts.agents, refused.map_or(known, |r| &r.members)),
            error: refused.map(|r| r.error),
            title: team.as_ref().map(|t| t.name.clone()).unwrap_or_default(),
            name: refused.map(|r| r.name.clone()).or(team.map(|t| t.name)).unwrap_or_default(),
        }
    };
    let teams = facts.teams.iter().map(|team| form(Some(team.clone()))).collect();
    let new_team = form(None);
    let mut res = with_nav(state, headers, principal, "/admin/settings", |tr, csrf_token, nav| {
        let name_max = limits::ROUTING_NAME_MAX_CHARS;
        let rules = admin_rules::lines(&facts, &tr);
        let trial = admin_rules::trial(&facts, &tr, query.unwrap_or_default().as_bytes());
        render(&RoutingPage { tr, nav, csrf_token, saved, error, rules, trial, teams, new_team, name_max })
    })
    .await;
    if res.status().is_success() {
        *res.status_mut() = status;
    }
    res
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Settler(_, principal): Settler,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let saved = query.as_deref() == Some("saved=1");
    show(&state, &headers, &principal, (StatusCode::OK, saved, None), None, query.as_deref()).await
}

pub(crate) fn field(form: &[u8], name: &str) -> String {
    field_among(form, name, limits::ROUTING_FORM_MAX_FIELDS)
}

/// Les membres cochés ; un identifiant illisible est une requête mal formée.
fn chosen(form: &[u8]) -> Option<Vec<AgentId>> {
    url::form_urlencoded::parse(form)
        .take(limits::ROUTING_FORM_MAX_FIELDS)
        .filter(|(key, _)| key == "member")
        .map(|(_, id)| AgentId::parse(&id).ok())
        .collect()
}

pub(crate) async fn create_team(
    State(state): State<AppState>,
    Settler(cap, principal): Settler,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    write_team(&state, &cap, &principal, &headers, None, &form).await
}

pub(crate) async fn update_team(
    State(state): State<AppState>,
    Settler(cap, principal): Settler,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: Bytes,
) -> Response {
    let Ok(id) = TeamId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    write_team(&state, &cap, &principal, &headers, Some(id), &form).await
}

/// Crée l'équipe, ou modifie `team`.
async fn write_team(
    state: &AppState,
    cap: &CanChangeSettings,
    principal: &Principal,
    headers: &HeaderMap,
    team: Option<TeamId>,
    form: &[u8],
) -> Response {
    let Some(members) = chosen(form) else { return StatusCode::BAD_REQUEST.into_response() };
    let typed = field(form, "name");
    // Sans version lisible, la page est tenue pour périmée.
    let seen = field(form, "version").parse().unwrap_or(-1);
    let refuse = |error, members| Some(Refusal { team, seen, name: typed.clone(), members, error });
    let Some(name) = RoutingName::parse(&typed) else {
        let refusal = refuse("routing-team-invalid", members);
        return show(state, headers, principal, (StatusCode::UNPROCESSABLE_ENTITY, false, None), refusal, None).await;
    };
    let written = async {
        let mut conn = state.pool.acquire().await?;
        match team {
            Some(id) => teams::update(&mut conn, cap, (id, seen), &name, &members).await,
            None => teams::create(&mut conn, cap, &name, &members).await,
        }
    };
    let error = match written.await {
        Ok(()) => return saved(),
        Err(TeamError::Stale) => return stale(state, headers, principal).await,
        Err(TeamError::NameTaken) => "routing-team-taken",
        Err(TeamError::Full) => "routing-team-full",
        Err(TeamError::MemberUnavailable) => "routing-team-member",
        Err(error) => return internal(&error),
    };
    let refusal = refuse(error, members);
    show(state, headers, principal, (StatusCode::CONFLICT, false, None), refusal, None).await
}

pub(crate) async fn retire_team(
    State(state): State<AppState>,
    Settler(cap, principal): Settler,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: Bytes,
) -> Response {
    let Ok(id) = TeamId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let seen = field(&form, "version").parse().unwrap_or(-1);
    let retired = async { teams::retire(&mut *state.pool.acquire().await?, &cap, id, seen).await };
    match retired.await {
        Ok(()) => saved(),
        Err(TeamError::Stale) => stale(&state, &headers, &principal).await,
        Err(error) => internal(&error),
    }
}

pub(crate) fn saved() -> Response {
    no_store([("HX-Redirect", "/admin/routing?saved=1")].into_response())
}

pub(crate) async fn stale(state: &AppState, headers: &HeaderMap, principal: &Principal) -> Response {
    show(state, headers, principal, (StatusCode::CONFLICT, false, Some("routing-stale")), None, None).await
}
