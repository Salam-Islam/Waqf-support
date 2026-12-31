//! Page `/admin/ai` (P6-T5b2d, F-AI-ASSIST) : allumer les brouillons de l'IA, leur limite du jour et l'âge des fiches, et ce que
//! l'IA ne connaît pas. Un administrateur la lit ; un propriétaire la change après une page de confirmation et sa clé (D20).

use askama::Template;
use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{Principal, can_change_sensitive_settings, can_change_settings};
use domain::service_settings::{AI_DRAFTS, AiDrafts, Field, SettingError};
use serde::Deserialize;
use store::conversation::RepoError;
use store::service_settings::{SaveError, SettingsReauth, ai_drafts, overview, save_ai_drafts};
use store::sessions::ReauthPurpose;
use store::sources::{self, SourcesError};

use crate::admin_ai_service::{Draft, Notice as ServiceNotice, Section, section};
use crate::admin_home::spoken;
use crate::admin_settings::{Input, field, internal, label, numbers, shown, typed};
use crate::help_media::place;
use crate::inbox::Nav;
use crate::login::refused;
use crate::reauth::presented;
use crate::session::Signed;
use crate::{AiModel, AiPlace, AppState, assets, i18n, no_store, render, with_nav};

const FIELDS: &[Field; 2] = &AI_DRAFTS;

#[derive(Clone, Copy)]
enum Notice {
    Saved,
    Unchanged,
    Wrong(&'static str),
    /// Aucun modèle n'est configuré : rien à allumer.
    NoModel,
}

impl Notice {
    fn text(self, tr: &i18n::Tr<'_>) -> String {
        match self {
            Self::Saved => tr.msg("settings-saved"),
            Self::Unchanged => tr.msg("settings-unchanged"),
            Self::Wrong(name) => tr.with("settings-out-of-range", tr.msg(&label(name))),
            Self::NoModel => tr.msg("ai-no-model"),
        }
    }

    const fn is_error(self) -> bool {
        matches!(self, Self::Wrong(_) | Self::NoModel)
    }
}

/// Fiches du sommaire, et celles que l'IA ne connaît pas : clé de la phrase, et combien (jamais 0).
struct Cards {
    known: usize,
    missing: Vec<(&'static str, usize)>,
}

#[derive(Template)]
#[template(path = "admin_ai.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    notice: Option<Notice>,
    owner: bool,
    model: bool,
    place: &'a AiPlace,
    /// Ce qui est coché : le réglage en vigueur, ou la saisie refusée.
    on: bool,
    inputs: Vec<Input>,
    /// Sans modèle, l'IA ne lit rien.
    cards: Option<Cards>,
    /// Un autre service que le modèle du serveur (P6-T11e2).
    service: Option<Section>,
}

#[derive(Template)]
#[template(path = "admin_ai_confirm.html")]
struct ConfirmPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    /// Libellé, avant, après ; seulement ce qui change.
    effects: Vec<(&'static str, String, String)>,
    /// Ce que le changement demande de savoir, en clés de traduction.
    notes: Vec<&'static str>,
    place: &'a AiPlace,
    version: i64,
    on: bool,
    values: Vec<(&'static str, u32)>,
}

#[derive(Debug, thiserror::Error)]
enum ReadError {
    #[error(transparent)]
    Repo(#[from] RepoError),
    #[error(transparent)]
    Sources(#[from] SourcesError),
}

/// Les fiches sont lues et découpées sur un fil à part, chacun son tour : des centaines d'articles gêneraient les autres pages.
async fn read(state: &AppState) -> Result<(AiDrafts, Option<Cards>), StatusCode> {
    let place = place(&state.help.renders).await?;
    let (pool, now, model) = (state.pool.clone(), state.clock.now(), state.ai.clone());
    let work = store::tally::carried(async move {
        let _place = place;
        let mut conn = pool.acquire().await.map_err(RepoError::from)?;
        let (settings, _) = ai_drafts(&mut conn).await?;
        let Some(AiModel { left_out, .. }) = model else { return Ok((settings, None)) };
        let read = sources::cards(&mut conn, now, settings.verified_since(now)).await?;
        drop(conn);
        Ok::<_, ReadError>((settings, Some(cards(&read, left_out(&read.cards)))))
    });
    let handle = tokio::runtime::Handle::current();
    let read = tokio::task::spawn_blocking(move || handle.block_on(work)).await;
    read.map_err(|error| internal(&error).status())?.map_err(|error| internal(&error).status())
}

/// Sans modèle, rien ne part : la page parle du serveur.
pub(crate) fn place_of(state: &AppState) -> &AiPlace {
    state.ai.as_ref().map_or(&AiPlace::Ours, |model| &model.place)
}

fn cards(read: &sources::Cards, left_out: usize) -> Cards {
    let mut missing = vec![
        ("ai-cards-stale", read.stale),
        ("ai-cards-too-long", read.too_long),
        ("ai-cards-left-out", left_out + read.unread),
    ];
    missing.retain(|(_, count)| *count > 0);
    Cards { known: read.cards.len().saturating_sub(left_out), missing }
}

/// `draft` : la saisie refusée.
async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    (status, notice): (StatusCode, Option<Notice>),
    draft: Option<(bool, [String; 2])>,
) -> Response {
    render_page(state, headers, principal, (status, notice), draft, (None, None)).await
}

/// La même page, avec ce qu'il advient du service extérieur et sa saisie refusée.
pub(crate) async fn with_service(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    status: StatusCode,
    (notice, draft): (ServiceNotice, Option<Draft>),
) -> Response {
    render_page(state, headers, principal, (status, None), None, (Some(notice), draft)).await
}

async fn render_page(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    (status, notice): (StatusCode, Option<Notice>),
    draft: Option<(bool, [String; 2])>,
    (service_notice, service_draft): (Option<ServiceNotice>, Option<Draft>),
) -> Response {
    let service = match section(state, service_notice, service_draft).await {
        Ok(service) => service,
        Err(error) => return internal(&error),
    };
    let (settings, cards) = match read(state).await {
        Ok(read) => read,
        Err(refused) => return refused.into_response(),
    };
    let (on, texts) = draft.unwrap_or_else(|| (settings.on(), shown(FIELDS, settings.values())));
    let wrong = |name| matches!(notice, Some(Notice::Wrong(wrong)) if wrong == name);
    let inputs = FIELDS.iter().zip(texts);
    let inputs =
        inputs.map(|(field, value)| Input { field, label: label(field.name), value, wrong: wrong(field.name) });
    let inputs = inputs.collect();
    let (owner, model) = (can_change_sensitive_settings(principal).is_ok(), state.ai.is_some());
    let place = place_of(state);
    let mut res = with_nav(state, headers, principal, "/admin/ai", |tr, csrf_token, nav| {
        render(&Page { tr, nav, csrf_token, notice, owner, model, place, on, inputs, cards, service })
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

/// Ce que la personne doit savoir avant de confirmer.
async fn notes(state: &AppState, old: AiDrafts, new: AiDrafts) -> Result<Vec<&'static str>, RepoError> {
    if old.on() == new.on() {
        return Ok(Vec::new());
    }
    let mut notes = vec![if new.on() { "ai-note-on" } else { "ai-note-off" }];
    let (published, ours) = (overview(&state.pool).await?.policy, state.door.server().our_policy);
    if published {
        notes.push("ai-note-policy");
    }
    match (ours, new.on()) {
        (false, true) => notes.push("ai-note-other-policy-on"),
        (false, false) => notes.push("ai-note-other-policy-off"),
        (true, true) if !published => notes.push("ai-note-no-policy"),
        (true, _) => {}
    }
    Ok(notes)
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
    let on = field(query.as_bytes(), "ai_on") == "1";
    let typed = typed(FIELDS, query.as_bytes());
    let refuse = async |notice, typed| {
        let answer = (StatusCode::UNPROCESSABLE_ENTITY, Some(notice));
        show(&state, &headers, &principal, answer, Some((on, typed))).await
    };
    let new = match numbers(FIELDS, &typed).and_then(|values| AiDrafts::new(on, values)) {
        Ok(new) => new,
        Err(SettingError::OutOfRange(name) | SettingError::FirstAfterResolution(name)) => {
            return refuse(Notice::Wrong(name), typed).await;
        }
        Err(error) => return internal(&error),
    };
    if on && state.ai.is_none() {
        return refuse(Notice::NoModel, typed).await;
    }
    let read = async {
        let (old, version) = ai_drafts(&mut *state.pool.acquire().await?).await?;
        Ok::<_, RepoError>((old, version, notes(&state, old, new).await?))
    };
    let (old, version, notes) = match read.await {
        Ok(read) => read,
        Err(error) => return internal(&error),
    };
    if old == new {
        return show(&state, &headers, &principal, (StatusCode::OK, Some(Notice::Unchanged)), None).await;
    }
    let place = place_of(&state);
    with_nav(&state, &headers, &principal, "/admin/ai", |tr, csrf_token, nav| {
        let state = |set: AiDrafts| tr.msg(if set.on() { "hub-on" } else { "hub-off" });
        let days = |set: AiDrafts| {
            let ([_, field], [_, days]) = (FIELDS, set.values());
            spoken(&tr, field, days)
        };
        let effects = [
            ("setting-ai_on", state(old), state(new)),
            ("setting-ai_calls_a_day", old.calls().to_string(), new.calls().to_string()),
            ("setting-ai_fresh_days", days(old), days(new)),
        ];
        let effects = effects.into_iter().filter(|(_, before, after)| before != after).collect();
        let values = FIELDS.iter().map(|field| field.name).zip(new.values()).collect();
        render(&ConfirmPage {
            nav,
            csrf_token,
            purpose: "sensitive_settings",
            effects,
            notes,
            place,
            version,
            on,
            values,
            tr,
        })
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct AiRequest {
    version: i64,
    /// 1 : allumée ; 0 : éteinte.
    ai_on: u32,
    ai_calls_a_day: u32,
    ai_fresh_days: u32,
}

pub(crate) async fn save(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Json(req): Json<AiRequest>,
) -> Response {
    let Ok(cap) = can_change_sensitive_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(token) = presented(&headers, ReauthPurpose::SensitiveSettings) else { return refused(&state, &headers) };
    let on = matches!(req.ai_on, 0 | 1).then_some(req.ai_on == 1);
    let new = on.and_then(|on| AiDrafts::new(on, [req.ai_calls_a_day, req.ai_fresh_days]).ok());
    let Some(new) = new.filter(|new| !new.on() || state.ai.is_some()) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let reauth = SettingsReauth { session: &session, token: &token };
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        save_ai_drafts(&mut conn, &cap, reauth, new, req.version, state.clock.now()).await
    };
    match saved.await {
        Ok(_) => no_store(StatusCode::NO_CONTENT.into_response()),
        Err(SaveError::Stale) => StatusCode::CONFLICT.into_response(),
        Err(SaveError::Reauth) => refused(&state, &headers),
        Err(error) => internal(&error),
    }
}
