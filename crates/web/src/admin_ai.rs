//! Page `/admin/ai` (P6-T5b2d, F-AI-ASSIST) : allumer l'IA, le modèle de chaque fonction (P6-T12), sa limite du jour et l'âge des fiches, et ce que
//! l'IA ne connaît pas. Un administrateur la lit ; un propriétaire la change après une page de confirmation et sa clé (D20).

use std::collections::HashMap;

use askama::Template;
use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::ai_use::{AiUse, AiUses, UseModel};
use domain::authz::{Principal, can_change_sensitive_settings, can_change_settings};
use domain::service_settings::{AI_DRAFTS, AiDrafts, Field, SettingError};
use serde::Deserialize;
use store::bot::BotStoreError;
use store::conversation::RepoError;
use store::service_settings::{SaveError, SettingsReauth, ai_drafts, overview, save_ai_drafts};
use store::sessions::ReauthPurpose;
use store::sources::{self, SourcesError};

use crate::admin_ai_service::{Draft, Notice as ServiceNotice, Section, name as service_name, ready, section};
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
    /// Le service extérieur ne peut pas encore servir (ADR 0031 §4).
    NotReady,
    /// Trop peu d'appels par jour pour une seule réponse : combien il en faut.
    TooFew(u32),
}

impl Notice {
    fn text(self, tr: &i18n::Tr<'_>) -> String {
        match self {
            Self::Saved => tr.msg("settings-saved"),
            Self::Unchanged => tr.msg("settings-unchanged"),
            Self::Wrong(name) => tr.with("settings-out-of-range", tr.msg(&label(name))),
            Self::NoModel => tr.msg("ai-no-model"),
            Self::NotReady => tr.msg("ai-not-ready"),
            Self::TooFew(least) => tr.with("ai-too-few", least),
        }
    }

    const fn is_error(self) -> bool {
        matches!(self, Self::Wrong(_) | Self::NoModel | Self::NotReady | Self::TooFew(_))
    }
}

/// Fiches du sommaire, et celles que l'IA ne connaît pas : clé de la phrase, et combien (jamais 0).
struct Cards {
    known: usize,
    missing: Vec<(&'static str, usize)>,
}

/// Une fonction et son choix.
struct UseRow {
    of: AiUse,
    choices: Vec<Choice>,
}

struct Choice {
    value: u32,
    model: UseModel,
    chosen: bool,
    /// Montré, mais pas encore permis : la liste de ce qui manque est dessous.
    closed: bool,
}

/// Le modèle que cette fonction appelle est installé : la voix a le sien (`[voice]`), les autres partagent celui de `[ai]`.
fn installed(state: &AppState, of: AiUse) -> bool {
    if of == AiUse::Voice { state.voice.is_some() } else { state.ai.is_some() }
}

/// Le modèle du serveur d'abord : c'est le choix de départ. Le service extérieur ne se propose qu'enregistré, à une fonction qui l'accepte.
fn choices(of: AiUse, chosen: UseModel, service: Option<&Section>) -> Vec<Choice> {
    let ready = service.is_some_and(|section| section.missing.is_empty());
    let known = service.is_some_and(|section| section.saved.is_some());
    [UseModel::Server, UseModel::Service, UseModel::Off]
        .into_iter()
        .filter(|one| *one != UseModel::Service || of.accepts(*one) && known)
        .map(|model| Choice {
            value: model.number(),
            model,
            chosen: model == chosen,
            closed: model == UseModel::Service && !ready && model != chosen,
        })
        .collect()
}

/// Le nom d'un choix, à l'écran ; `service` : celui du service extérieur.
fn model_name(tr: &i18n::Tr<'_>, model: UseModel, service: Option<&str>) -> String {
    match model {
        UseModel::Off => tr.msg("ai-model-off"),
        UseModel::Server => tr.msg("ai-model-server"),
        UseModel::Service => tr.with("ai-model-service", service.unwrap_or("?")),
    }
}

/// Ce qui a été tapé dans la page, quand elle est refusée.
struct Typed {
    on: bool,
    uses: AiUses,
    texts: [String; 2],
}

#[derive(Template)]
#[template(path = "admin_ai.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    notice: Option<Notice>,
    owner: bool,
    /// Un modèle au moins est installé ; `reads` : celui de `[ai]`, qui lit les demandes.
    model: bool,
    reads: bool,
    place: AiPlace,
    /// Ce qui est coché : le réglage en vigueur, ou la saisie refusée.
    on: bool,
    /// Le modèle de chaque fonction (P6-T12).
    uses: Vec<UseRow>,
    inputs: Vec<Input>,
    /// Les limites en place, en mots : le nom de leur repli.
    limits: String,
    /// En place, trop peu d'appels par jour pour une seule réponse (limite d'avant cette règle) : combien il en faut.
    too_few: Option<u32>,
    /// Sans modèle, l'IA ne lit rien.
    cards: Option<Cards>,
    /// Un autre service que le modèle du serveur (P6-T11e2).
    service: Option<Section>,
}

impl Page<'_> {
    /// Une limite est à corriger : son repli s'ouvre.
    fn limits_wrong(&self) -> bool {
        self.too_few.is_some()
            || matches!(self.notice, Some(Notice::TooFew(_)))
            || self.inputs.iter().any(|input| input.wrong)
    }

    /// La voix a son modèle.
    fn voice(&self) -> bool {
        self.uses.iter().any(|row| row.of == AiUse::Voice)
    }

    /// Le service extérieur est le choix montré.
    fn outside(&self) -> bool {
        self.uses.iter().flat_map(|row| &row.choices).any(|one| one.chosen && one.model == UseModel::Service)
    }

    fn model_name(&self, model: UseModel) -> String {
        let saved = self.service.as_ref().and_then(|section| section.saved.as_ref());
        model_name(&self.tr, model, saved.map(|saved| saved.name.as_str()))
    }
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
    place: AiPlace,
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
async fn read(state: &AppState) -> Result<(AiDrafts, AiPlace, Option<Cards>), StatusCode> {
    let place = place(&state.help.renders).await?;
    let (pool, now, model) = (state.pool.clone(), state.clock.now(), state.ai.clone());
    let work = store::tally::carried(async move {
        let _place = place;
        let mut conn = pool.acquire().await.map_err(RepoError::from)?;
        let (settings, _) = ai_drafts(&mut conn).await?;
        let place = AiPlace::now(model.as_ref(), &mut conn).await?;
        let Some(AiModel { left_out, .. }) = model else { return Ok((settings, place, None)) };
        let read = sources::cards(&mut conn, now, settings.verified_since(now)).await?;
        drop(conn);
        Ok::<_, ReadError>((settings, place, Some(cards(&read, left_out(&read.cards)))))
    });
    let handle = tokio::runtime::Handle::current();
    let read = tokio::task::spawn_blocking(move || handle.block_on(work)).await;
    read.map_err(|error| internal(&error).status())?.map_err(|error| internal(&error).status())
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
    draft: Option<Typed>,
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
    draft: Option<Typed>,
    (service_notice, service_draft): (Option<ServiceNotice>, Option<Draft>),
) -> Response {
    let service = match section(state, service_notice, service_draft).await {
        Ok(service) => service,
        Err(error) => return internal(&error),
    };
    let (settings, place, cards) = match read(state).await {
        Ok(read) => read,
        Err(refused) => return refused.into_response(),
    };
    let Typed { on, uses, texts } = draft.unwrap_or_else(|| Typed {
        on: settings.on(),
        uses: settings.uses(),
        texts: shown(FIELDS, settings.values()),
    });
    let uses = AiUse::ALL
        .into_iter()
        .filter(|of| installed(state, *of))
        .map(|of| UseRow { of, choices: choices(of, uses.get(of), service.as_ref()) })
        .collect();
    let wrong = |name| matches!(notice, Some(Notice::Wrong(wrong)) if wrong == name);
    let inputs = FIELDS.iter().zip(texts);
    let inputs =
        inputs.map(|(field, value)| Input { field, label: label(field.name), value, wrong: wrong(field.name) });
    let inputs = inputs.collect();
    let (owner, reads) = (can_change_sensitive_settings(principal).is_ok(), state.ai.is_some());
    let model = reads || state.voice.is_some();
    let mut res = with_nav(state, headers, principal, "/admin/ai", |tr, csrf_token, nav| {
        let [_, days] = settings.values();
        let days = if days == 0 { tr.msg("ai-limits-any-age") } else { tr.with("ai-limits-days", days) };
        let limits = format!("{} · {days}", tr.with("ai-limits-calls", settings.calls()));
        // Sans modèle, rien n'est proposé de toute façon, et la page le dit déjà.
        let too_few = settings.calls_wanted().filter(|_| reads);
        render(&Page {
            tr,
            nav,
            csrf_token,
            notice,
            owner,
            model,
            reads,
            place,
            on,
            uses,
            inputs,
            limits,
            too_few,
            cards,
            service,
        })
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
    let moved = old.outside() != new.outside();
    let switched = old.on() != new.on() || (moved && new.on());
    let mut notes = Vec::new();
    // La seule fonction qui lit sans qu'un agent le demande.
    let arrivals = new.runs(AiUse::Tags) && !old.runs(AiUse::Tags);
    if state.ai.is_some() && arrivals {
        notes.push("ai-note-tags");
    }
    if new.outside() && (moved || !old.on() && new.on()) {
        notes.push("ai-note-outside");
    }
    if !old.moves_policy(new) {
        return Ok(notes);
    }
    if state.ai.is_none() && new.on() {
        // La voix seule : aucun message n'est lu, et la politique de confidentialité ne change pas.
        return Ok(vec!["ai-note-voice"]);
    }
    if switched {
        notes.insert(0, if new.on() { "ai-note-on" } else { "ai-note-off" });
    }
    let (published, ours) = (overview(&state.pool).await?.policy, state.door.server().our_policy);
    if published {
        notes.push("ai-note-policy");
    }
    // Ne plus lire chaque demande retire une phrase ; tout le reste en ajoute une, à écrire avant de confirmer.
    match (ours, new.on() && (switched || arrivals)) {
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
    let current = async { ai_drafts(&mut *state.pool.acquire().await?).await };
    let (old, version) = match current.await {
        Ok(current) => current,
        Err(error) => return internal(&error),
    };
    // Une fonction absente du formulaire garde son choix.
    let uses = AiUse::ALL.into_iter().try_fold(old.uses(), |uses, of| {
        let text = field(query.as_bytes(), of.setting());
        let model = if text.is_empty() {
            Some(uses.get(of))
        } else {
            text.parse().ok().and_then(UseModel::from_number).filter(|model| of.accepts(*model))
        };
        model.map(|model| uses.with(of, model)).ok_or(of.setting())
    });
    let refuse = async |notice, texts| {
        let answer = (StatusCode::UNPROCESSABLE_ENTITY, Some(notice));
        let typed = Typed { on, uses: uses.unwrap_or(old.uses()), texts };
        show(&state, &headers, &principal, answer, Some(typed)).await
    };
    let uses = match uses {
        Ok(uses) => uses,
        Err(name) => return refuse(Notice::Wrong(name), typed).await,
    };
    let new = match numbers(FIELDS, &typed).and_then(|values| AiDrafts::new(on, values)) {
        Ok(new) => new.with_uses(uses),
        Err(SettingError::OutOfRange(name) | SettingError::FirstAfterResolution(name)) => {
            return refuse(Notice::Wrong(name), typed).await;
        }
        Err(error) => return internal(&error),
    };
    if on && state.ai.is_none() && state.voice.is_none() {
        return refuse(Notice::NoModel, typed).await;
    }
    if let Some(least) = new.calls_wanted() {
        return refuse(Notice::TooFew(least), typed).await;
    }
    // Un service déjà choisi n'empêche pas de changer le reste, ni d'éteindre l'IA.
    let place = async {
        if new.outside() && !old.outside() && !ready(&state).await? {
            return Ok(None);
        }
        let saved = store::ai_service::load(&mut *state.pool.acquire().await?).await?;
        Ok::<_, BotStoreError>(Some(saved.map(|saved| service_name(&saved.address))))
    };
    let service = match place.await {
        Ok(Some(service)) => service,
        Ok(None) => return refuse(Notice::NotReady, typed).await,
        Err(error) => return internal(&error),
    };
    let notes = match notes(&state, old, new).await {
        Ok(notes) => notes,
        Err(error) => return internal(&error),
    };
    if old == new {
        return show(&state, &headers, &principal, (StatusCode::OK, Some(Notice::Unchanged)), None).await;
    }
    let ours = state.ai.as_ref().map(|model| model.place.clone()).unwrap_or_default();
    let place = service.clone().filter(|_| new.outside()).map_or(ours, AiPlace::Outside);
    with_nav(&state, &headers, &principal, "/admin/ai", |tr, csrf_token, nav| {
        let state = |set: AiDrafts| tr.msg(if set.on() { "hub-on" } else { "hub-off" });
        let days = |set: AiDrafts| {
            let ([_, field], [_, days]) = (FIELDS, set.values());
            spoken(&tr, field, days)
        };
        let model = |set: AiDrafts, of| model_name(&tr, set.uses().get(of), service.as_deref());
        let uses = [
            ("setting-ai_use_drafts", AiUse::Drafts),
            ("setting-ai_use_translate", AiUse::Translate),
            ("setting-ai_use_summary", AiUse::Summary),
            ("setting-ai_use_orders", AiUse::Orders),
            ("setting-ai_use_voice", AiUse::Voice),
            ("setting-ai_use_tags", AiUse::Tags),
        ];
        let uses = uses.map(|(label, of)| (label, model(old, of), model(new, of)));
        let effects = [
            ("setting-ai_on", state(old), state(new)),
            ("setting-ai_calls_a_day", old.calls().to_string(), new.calls().to_string()),
            ("setting-ai_fresh_days", days(old), days(new)),
        ];
        let effects = uses.into_iter().chain(effects).filter(|(_, before, after)| before != after).collect();
        let values = FIELDS.iter().map(|field| field.name).zip(new.values());
        let values = values.chain(AiUse::ALL.map(|of| (of.setting(), new.uses().get(of).number()))).collect();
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
    /// Le choix de chaque fonction, sous le nom de son réglage.
    #[serde(flatten)]
    uses: HashMap<String, u32>,
}

impl AiRequest {
    /// `None` : une valeur hors bornes, ou une fonction sans choix.
    fn settings(&self) -> Option<AiDrafts> {
        let on = matches!(self.ai_on, 0 | 1).then_some(self.ai_on == 1)?;
        let uses = AiUse::ALL.into_iter().try_fold(AiUses::default(), |uses, of| {
            Some(
                uses.with(of, UseModel::from_number(*self.uses.get(of.setting())?).filter(|model| of.accepts(*model))?),
            )
        })?;
        Some(AiDrafts::new(on, [self.ai_calls_a_day, self.ai_fresh_days]).ok()?.with_uses(uses))
    }
}

pub(crate) async fn save(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Json(req): Json<AiRequest>,
) -> Response {
    let Ok(cap) = can_change_sensitive_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(token) = presented(&headers, ReauthPurpose::SensitiveSettings) else { return refused(&state, &headers) };
    let Some(new) = req
        .settings()
        .filter(|new| new.calls_wanted().is_none() && (!new.on() || state.ai.is_some() || state.voice.is_some()))
    else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    if new.outside() {
        let allowed = async {
            let (old, _) = ai_drafts(&mut *state.pool.acquire().await?).await?;
            Ok::<_, RepoError>(old.outside() || ready(&state).await.map_err(|_| RepoError::Corrupt)?)
        };
        match allowed.await {
            Ok(true) => {}
            Ok(false) => return StatusCode::UNPROCESSABLE_ENTITY.into_response(),
            Err(error) => return internal(&error),
        }
    }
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
