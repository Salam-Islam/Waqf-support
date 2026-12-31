//! Page `/admin/team`, « Équipe » (P5-T14d2a, G12, G13, SPEC AC-RBAC-5-4) : chaque compte actif, son rôle, ses
//! droits en plus encore actifs avec leur date de fin et sa dernière connexion, pour la revue trimestrielle des accès.
//! En lecture seule, réservée à qui gère l'équipe (`CanManageTeam`, D16) : 404 pour les autres, renvoi à la connexion
//! sans session. S'il ne reste qu'un propriétaire actif, un avertissement le dit (G13). Ni adresse ni numéro de compte.

use askama::Template;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{CanManageTeam, can_manage_team};
use domain::inbox::utc_date;
use domain::limits;
use domain::rights::{Extra, TeamChange, may_change};
use domain::{Role, Timestamp};
use store::team::{self, Member};

use crate::inbox::Nav;
use crate::session::Signed;
use crate::{AppState, assets, i18n, render, with_nav};

/// Un droit en plus prêt pour l'affichage : clé de traduction et date de fin (AAAA-MM-JJ), s'il en a une.
struct ExtraRow {
    key: &'static str,
    until: Option<String>,
}

struct Row {
    /// Lien vers la page du compte, si l'auteur peut le gérer (G8, G10).
    href: Option<String>,
    name: String,
    role: &'static str,
    extras: Vec<ExtraRow>,
    last_seen: Option<String>,
}

#[derive(Template)]
#[template(path = "admin_team.html")]
struct TeamPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    rows: Vec<Row>,
    truncated: bool,
    /// Avertissement G13 (clé de traduction) : aucun ou un seul propriétaire actif.
    owner_warning: Option<&'static str>,
    max: u16,
}

pub(crate) fn day(at: Timestamp) -> String {
    let (year, month, day) = utc_date(at.as_unix_micros());
    format!("{year:04}-{month:02}-{day:02}")
}

pub(crate) fn role_key(role: Role) -> &'static str {
    match role {
        Role::Owner => "team-role-owner",
        Role::Admin => "team-role-admin",
        Role::Agent => "team-role-agent",
        Role::KbEditor => "team-role-kb-editor",
        Role::Viewer => "team-role-viewer",
    }
}

pub(crate) fn extra_key(extra: Extra) -> &'static str {
    match extra {
        Extra::EditBot => "team-extra-bot-edit",
        Extra::PublishBot => "team-extra-bot-publish",
        Extra::ResumeBot => "team-extra-bot-resume",
        Extra::EditHelpCenter => "team-extra-kb-edit",
        Extra::PublishHelpCenter => "team-extra-kb-publish",
        Extra::SharedMacros => "team-extra-shared-macros",
        Extra::TagCatalog => "team-extra-tag-catalog",
        Extra::BulkReply => "team-extra-bulk-reply",
    }
}

fn row(cap: &CanManageTeam, member: Member) -> Row {
    let extras =
        member.grants.iter().map(|g| ExtraRow { key: extra_key(g.extra()), until: g.ends_at().map(day) }).collect();
    let account = TeamChange::Account { target: member.agent, role: member.role };
    let href = may_change(cap.agent(), cap.access(), &account).is_ok().then(|| format!("/admin/team/{}", member.agent));
    Row { href, name: member.name, role: role_key(member.role), extras, last_seen: member.last_seen.map(day) }
}

/// Avertissement G13 pour ce nombre de propriétaires actifs.
pub(crate) fn owner_warning(owners: i64) -> Option<&'static str> {
    match owners {
        0 => Some("team-no-owner"),
        1 => Some("team-single-owner"),
        _ => None,
    }
}

fn internal(error: &dyn std::fmt::Display) -> Response {
    tracing::error!(%error, "page « Équipe » : erreur");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
) -> Response {
    let Ok(cap) = can_manage_team(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let max = limits::TEAM_PAGE_MAX;
    let listed = async { team::members(&mut *state.pool.acquire().await?, &cap, max, state.clock.now()).await };
    let found = match listed.await {
        Ok(found) => found,
        Err(error) => return internal(&error),
    };
    let owner_warning = owner_warning(found.owners);
    let rows = found.members.into_iter().map(|member| row(&cap, member)).collect();
    with_nav(&state, &headers, &principal, "/admin/team", |tr, csrf_token, nav| {
        render(&TeamPage { nav, tr, csrf_token, rows, truncated: found.truncated, owner_warning, max })
    })
    .await
}
