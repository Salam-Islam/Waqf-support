//! Page `/admin/links` (P2-T37c, SECURITY §4bis) : les sites que les réponses types et le bot peuvent citer. Un administrateur
//! lit la liste ; un propriétaire la change après une page de confirmation et sa clé (D20). Un changement vaut tout de suite :
//! le bot en ligne qui cite un site retiré s'arrête.

use askama::Template;
use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{Principal, can_change_sensitive_settings, can_change_settings, can_see_bot};
use domain::inbox::neutralize_bidi;
use domain::limits;
use domain::response::{AllowedLinks, LinksError};
use serde::Deserialize;
use sqlx::PgConnection;
use store::bot::BotStoreError;
use store::bot_live::{self, Loaded, Online};
use store::bot_rules::RulesError;
use store::links;
use store::service_settings::SettingsReauth;
use store::sessions::ReauthPurpose;

use crate::admin_settings::{field, internal};
use crate::bot_switch::{Lock, lock};
use crate::inbox::Nav;
use crate::login::refused;
use crate::reauth::presented;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

enum Notice {
    Saved,
    Unchanged,
    /// La liste a changé depuis la page où la saisie a commencé.
    Stale,
    Wrong(LinksError),
}

impl Notice {
    fn text(&self, tr: &i18n::Tr<'_>) -> String {
        match self {
            Self::Saved => tr.msg("settings-saved"),
            Self::Unchanged => tr.msg("settings-unchanged"),
            Self::Stale => tr.msg("links-stale"),
            Self::Wrong(LinksError::Entry(line)) => tr.with("links-wrong", neutralize_bidi(line)),
            Self::Wrong(LinksError::TooMany) => tr.with("links-many", limits::RESPONSE_ALLOWED_LINKS_MAX),
        }
    }
}

#[derive(Template)]
#[template(path = "admin_links.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    notice: Option<Notice>,
    owner: bool,
    /// La saisie refusée, sinon la liste en vigueur.
    typed: String,
    rows: usize,
    wrong: bool,
    version: i64,
}

#[derive(Template)]
#[template(path = "admin_links_confirm.html")]
struct ConfirmPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    added: Vec<String>,
    removed: Vec<String>,
    /// La version du bot en ligne cite un site retiré : il s'arrêtera.
    stops: bool,
    /// Réponses types qui citeront un site hors de la liste.
    outside: usize,
    version: i64,
    links: String,
    lock: Option<Lock>,
}

/// `typed` : la saisie refusée.
async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    (status, notice): (StatusCode, Option<Notice>),
    typed: Option<String>,
) -> Response {
    let read = async { links::stored(&mut *state.pool.acquire().await?, &state.settings.allowed_links).await };
    let (links, version) = match read.await {
        Ok(links) => links,
        Err(error) => return internal(&error),
    };
    let typed = typed.unwrap_or_else(|| links.entries().join("\n"));
    let rows = typed.lines().count().saturating_add(2).clamp(5, 20);
    let owner = can_change_sensitive_settings(principal).is_ok();
    let wrong = matches!(notice, Some(Notice::Wrong(_) | Notice::Stale));
    let mut res = with_nav(state, headers, principal, "/admin/links", |tr, csrf_token, nav| {
        render(&Page { tr, nav, csrf_token, notice, owner, typed, rows, wrong, version })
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

/// Le bot en ligne passe ses contrôles avec `old`, plus avec `new`.
async fn stops(
    conn: &mut PgConnection,
    principal: &Principal,
    (old, new): (&AllowedLinks, &AllowedLinks),
) -> Result<bool, BotStoreError> {
    let Ok(sees) = can_see_bot(principal) else { return Ok(false) };
    let running = matches!(bot_live::online(conn, None, &sees, old).await?, Online::Version { running: true, .. });
    Ok(running && matches!(bot_live::online(conn, None, &sees, new).await?, Online::Refused))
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
    let (typed, seen) = (field(query.as_bytes(), "links"), field(query.as_bytes(), "version"));
    let new = match AllowedLinks::typed(&typed) {
        Ok(new) => new,
        Err(error) => {
            let answer = (StatusCode::UNPROCESSABLE_ENTITY, Some(Notice::Wrong(error)));
            return show(&state, &headers, &principal, answer, Some(typed)).await;
        }
    };
    let read = async {
        let lock = lock(&state, principal.agent()).await?;
        let mut conn = state.pool.acquire().await?;
        let (old, version) = links::stored(&mut conn, &state.settings.allowed_links).await?;
        let stops = stops(&mut conn, &principal, (&old, &new)).await?;
        Ok::<_, BotStoreError>((old, version, stops, links::responses_outside(&mut conn, &new).await?, lock))
    };
    let (old, version, stops, outside, lock) = match read.await {
        Ok(read) => read,
        Err(error) => return internal(&error),
    };
    if seen.parse().is_ok_and(|seen: i64| seen != version) {
        let answer = (StatusCode::CONFLICT, Some(Notice::Stale));
        return show(&state, &headers, &principal, answer, Some(typed)).await;
    }
    let (from, to) = (old.entries(), new.entries());
    // Jamais enregistrée, la même liste s'enregistre : elle ne suivra plus la configuration du serveur.
    if version > 0 && from == to {
        return show(&state, &headers, &principal, (StatusCode::OK, Some(Notice::Unchanged)), None).await;
    }
    let only = |list: &[String], other: &[String]| -> Vec<String> {
        list.iter().filter(|entry| !other.contains(entry)).cloned().collect()
    };
    let (added, removed, links) = (only(&to, &from), only(&from, &to), to.join(" "));
    with_nav(&state, &headers, &principal, "/admin/links", |tr, csrf_token, nav| {
        let purpose = "sensitive_settings";
        render(&ConfirmPage { tr, nav, csrf_token, purpose, added, removed, stops, outside, version, links, lock })
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct LinksRequest {
    version: String,
    links: String,
}

pub(crate) async fn save(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Json(req): Json<LinksRequest>,
) -> Response {
    let Ok(cap) = can_change_sensitive_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(token) = presented(&headers, ReauthPurpose::SensitiveSettings) else { return refused(&state, &headers) };
    let (Ok(new), Ok(seen)) = (AllowedLinks::typed(&req.links), req.version.parse()) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let reauth = SettingsReauth { session: &session, token: &token };
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        let lists = (&state.settings.allowed_links, &new);
        links::save(&mut conn, &cap, reauth, lists, seen, state.clock.now()).await
    };
    match saved.await {
        Ok(_) => {}
        Err(RulesError::Stale) => return StatusCode::CONFLICT.into_response(),
        Err(RulesError::Locked) => return (StatusCode::CONFLICT, [("X-Waqf-Refused", "locked")]).into_response(),
        Err(RulesError::Reauth) => return refused(&state, &headers),
        Err(error) => return internal(&error),
    }
    // Enregistré. Si ce contrôle échoue, la prochaine visite du bot le refait (`bot_page::Source::bot`).
    match recheck(&state).await {
        Ok(Some(Loaded::Refused { version, .. })) => tracing::warn!(version, "bot arrêté : lien retiré de la liste"),
        Ok(_) => {}
        Err(error) => tracing::error!(%error, "liens permis changés, mais bot pas encore contrôlé"),
    }
    no_store(StatusCode::NO_CONTENT.into_response())
}

/// Contrôle le bot en marche avec la liste en vigueur, qu'un collègue a pu changer entre-temps : un site retiré l'arrête, avec une alerte.
async fn recheck(state: &AppState) -> Result<Option<Loaded>, BotStoreError> {
    let mut reader = match &state.reports {
        Some(pool) => Some(pool.acquire().await?),
        None => None,
    };
    let mut conn = state.pool.acquire().await?;
    if bot_live::pointer(&mut conn).await?.is_none() {
        return Ok(None);
    }
    let links = state.links(&mut conn).await?;
    bot_live::check_on_load(&mut conn, reader.as_deref_mut(), &links, state.clock.now()).await.map(Some)
}
