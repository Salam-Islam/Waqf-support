//! Service d'IA extérieur, sur la page `/admin/ai` (P6-T11e2, ADR 0031) : choisi, enregistré avec sa clé d'API, testé. Rien ici ne
//! l'allume. La clé d'API n'est demandée que sur la page de confirmation : jamais dans une adresse, jamais réaffichée.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use askama::Template;
use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::ai_service::{ApiKey, KNOWN_SERVICES, KnownService, Missing, ModelName, ServiceAddress};
use domain::authz::{Principal, can_change_sensitive_settings};
use domain::catalogue::CatalogueKind;
use serde::Deserialize;
use store::ai_service::{self, Service, ServiceKey, ServiceSaveError, Trial, TrialError, Wanted};
use store::bot::BotStoreError;
use store::bot_rules::RulesError;
use store::service_settings::SettingsReauth;
use store::sessions::ReauthPurpose;

use crate::admin_settings::{field, internal};
use crate::admin_team::day;
use crate::bot_switch::{Lock, lock};
use crate::inbox::Nav;
use crate::login::refused;
use crate::reauth::presented;
use crate::session::Signed;
use crate::{AppState, admin_ai, assets, i18n, no_store, render, with_nav};

/// « Autre » dans la liste des services.
const OTHER: &str = "other";

/// Pourquoi un essai a échoué. La réponse du service n'est jamais montrée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrialFailure {
    /// Nom absent de la liste du relais : à autoriser sur le serveur.
    NotAllowed,
    Unreachable,
    KeyRefused,
    /// Adresse ou modèle inconnus du service.
    Refused,
    TooSlow,
    /// Réponse vide, coupée ou d'un autre format.
    BadReply,
    /// Rien n'est parti d'ici.
    NotSent,
}

type Trying = Pin<Box<dyn Future<Output = Result<(), TrialFailure>> + Send>>;
/// Envoie la phrase d'essai au service.
pub type TryService = Arc<dyn Fn(Trial) -> Trying + Send + Sync>;

/// Ce qu'il faut pour enregistrer un service ; `trial` absent : pas de relais sur ce serveur, aucun essai possible.
#[derive(Clone)]
pub struct AiService {
    pub key: Arc<ServiceKey>,
    pub trial: Option<TryService>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Notice {
    WrongAddress,
    WrongModel,
    Passed,
    /// Les réglages ont changé pendant l'essai.
    Moved,
    NoRelay,
    Nothing,
    TooMany,
    KeyLost,
    Failed(TrialFailure),
}

impl Notice {
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::WrongAddress => "ai-service-wrong-address",
            Self::WrongModel => "ai-service-wrong-model",
            Self::Passed => "ai-service-passed",
            Self::Moved => "settings-conflict",
            Self::NoRelay => "ai-service-no-relay",
            Self::Nothing => "ai-service-none",
            Self::TooMany => "ai-service-too-many",
            Self::KeyLost => "ai-service-key-lost",
            Self::Failed(TrialFailure::NotAllowed) => "ai-service-not-allowed",
            Self::Failed(TrialFailure::Unreachable) => "ai-service-unreachable",
            Self::Failed(TrialFailure::KeyRefused) => "ai-service-key-refused",
            Self::Failed(TrialFailure::Refused) => "ai-service-refused",
            Self::Failed(TrialFailure::TooSlow) => "ai-service-too-slow",
            Self::Failed(TrialFailure::BadReply) => "ai-service-bad-reply",
            Self::Failed(TrialFailure::NotSent) => "ai-service-not-sent",
        }
    }

    pub(crate) const fn is_error(self) -> bool {
        !matches!(self, Self::Passed)
    }
}

/// Le service enregistré, tel que la page le montre.
pub(crate) struct Shown {
    pub(crate) name: String,
    pub(crate) model: String,
    pub(crate) key_saved: String,
    pub(crate) tested: Option<String>,
    pub(crate) contract: Option<(String, String)>,
    pub(crate) register: Option<(String, String)>,
}

/// La partie « Un autre service » de la page.
pub(crate) struct Section {
    pub(crate) notice: Option<Notice>,
    pub(crate) relay: bool,
    pub(crate) saved: Option<Shown>,
    /// Ce qui manque avant qu'une fonction s'en serve (P6-T12b).
    pub(crate) missing: Vec<Missing>,
    /// Code, nom, choisi.
    pub(crate) services: Vec<(&'static str, &'static str, bool)>,
    pub(crate) other: bool,
    pub(crate) address: String,
    pub(crate) model: String,
}

impl Section {
    /// Le formulaire est ouvert quand on y revient corriger, ou quand une condition y reste à cocher.
    pub(crate) fn unfolded(&self) -> bool {
        self.notice.is_some_and(Notice::is_error)
            || self.saved.as_ref().is_some_and(|saved| saved.contract.is_none() || saved.register.is_none())
    }
}

/// Saisie refusée : service, adresse, modèle.
pub(crate) struct Draft {
    service: String,
    address: String,
    model: String,
}

pub(crate) async fn section(
    state: &AppState,
    notice: Option<Notice>,
    draft: Option<Draft>,
) -> Result<Option<Section>, BotStoreError> {
    let Some(desk) = &state.ai_service else { return Ok(None) };
    let saved = match ai_service::load(&mut *state.pool.acquire().await?).await {
        Ok(saved) => saved,
        // La page doit pouvoir éteindre l'IA du serveur, même si cette ligne est illisible.
        Err(BotStoreError::Corrupt) => {
            tracing::error!("service d'IA enregistré illisible : partie de la page retirée");
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let missing = missing(state, saved.as_ref()).await?;
    let draft = draft.unwrap_or_else(|| Draft {
        service: saved.as_ref().map_or("", |s| KnownService::of(&s.address).map_or(OTHER, |k| k.code)).to_owned(),
        address: saved.as_ref().map(|s| s.address.to_string()).unwrap_or_default(),
        model: saved.as_ref().map(|s| s.model.as_str().to_owned()).unwrap_or_default(),
    });
    let other = draft.service == OTHER;
    Ok(Some(Section {
        notice,
        relay: desk.trial.is_some(),
        saved: saved.as_ref().map(shown),
        missing,
        services: KNOWN_SERVICES.iter().map(|known| (known.code, known.name, known.code == draft.service)).collect(),
        address: if other { draft.address } else { String::new() },
        other,
        model: draft.model,
    }))
}

/// Les conditions de l'ADR 0031 §4 qui ne sont pas réunies. La tâche les relit avant chaque envoi.
async fn missing(state: &AppState, saved: Option<&Service>) -> Result<Vec<Missing>, BotStoreError> {
    let items = store::catalogue::list(&mut *state.pool.acquire().await?).await.map_err(|error| {
        tracing::error!(%error, "catalogue illisible");
        BotStoreError::Corrupt
    })?;
    // Le code « other » a son propre sens dans la fiche, et un code de la fiche commence par une lettre.
    let topic = |item: &store::catalogue::CatalogueItem| {
        let code = item.code.as_str();
        item.kind == CatalogueKind::Theme
            && !item.retired
            && code != "other"
            && !code.starts_with(|c: char| c.is_ascii_digit())
    };
    Ok(Missing::among(|condition| match condition {
        Missing::Service => saved.is_some(),
        Missing::Relay => state.ai_service.as_ref().is_some_and(|desk| desk.trial.is_some()),
        Missing::Test => saved.is_some_and(|saved| saved.tested_at.is_some()),
        Missing::Contract => saved.is_some_and(|saved| saved.contract.is_some()),
        Missing::Register => saved.is_some_and(|saved| saved.register.is_some()),
        Missing::Topics => items.iter().any(topic),
    }))
}

/// Le service enregistré peut écrire les réponses.
pub(crate) async fn ready(state: &AppState) -> Result<bool, BotStoreError> {
    let saved = ai_service::load(&mut *state.pool.acquire().await?).await?;
    Ok(missing(state, saved.as_ref()).await?.is_empty())
}

pub(crate) const fn missing_key(missing: Missing) -> &'static str {
    match missing {
        Missing::Service => "ai-missing-service",
        Missing::Relay => "ai-missing-relay",
        Missing::Test => "ai-missing-test",
        Missing::Contract => "ai-missing-contract",
        Missing::Register => "ai-missing-register",
        Missing::Topics => "ai-missing-topics",
    }
}

fn shown(service: &Service) -> Shown {
    let declared = |d: &ai_service::Declared| (day(d.at), d.by.clone());
    Shown {
        name: name(&service.address),
        model: service.model.as_str().to_owned(),
        key_saved: day(service.key_saved_at),
        tested: service.tested_at.map(day),
        contract: service.contract.as_ref().map(declared),
        register: service.register.as_ref().map(declared),
    }
}

/// Le nom d'un service connu, sinon son adresse.
pub(crate) fn name(address: &ServiceAddress) -> String {
    KnownService::of(address).map_or_else(|| address.to_string(), |known| known.name.to_owned())
}

#[derive(Template)]
#[template(path = "admin_ai_service_confirm.html")]
struct ConfirmPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    /// Libellé, avant, après ; seulement ce qui change.
    effects: Vec<(&'static str, String, String)>,
    /// Le service à enregistrer ; absent : l'oublier.
    wanted: Option<Confirmed>,
    version: String,
    /// Compte changé il y a peu (G6) : rien à enregistrer pour l'instant.
    lock: Option<Lock>,
}

struct Confirmed {
    address: String,
    /// Destinataire de la clé, montré à côté du champ.
    host: String,
    model: String,
    contract: bool,
    register: bool,
    /// Nouveau service ou nouvelle adresse : la clé est obligatoire.
    key_needed: bool,
}

/// L'adresse d'un service connu, sinon celle qui est tapée.
fn typed_address(draft: &Draft) -> Option<ServiceAddress> {
    let known = KNOWN_SERVICES.iter().find(|known| known.code == draft.service);
    let text = match known {
        Some(known) => known.address(),
        None if draft.service == OTHER => draft.address.clone(),
        None => return None,
    };
    ServiceAddress::parse(&text).ok()
}

/// Page de confirmation : avant, après, puis la clé d'accès et la clé d'API. Rien n'est encore enregistré.
pub(crate) async fn confirm(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    if can_change_sensitive_settings(&principal).is_err() || state.ai_service.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let query = query.unwrap_or_default();
    let read = |name| field(query.as_bytes(), name).trim().to_owned();
    let loaded = async {
        let lock = lock(&state, principal.agent()).await?;
        Ok::<_, BotStoreError>((ai_service::load(&mut *state.pool.acquire().await?).await?, lock))
    };
    let (old, lock) = match loaded.await {
        Ok(read) => read,
        Err(error) => return internal(&error),
    };
    let wanted = if read("forget") == "1" {
        if old.is_none() {
            return answer(&state, &headers, &principal, Notice::Nothing, None).await;
        }
        None
    } else {
        let draft = Draft { service: read("service"), address: read("address"), model: read("model") };
        let Some(address) = typed_address(&draft) else {
            return answer(&state, &headers, &principal, Notice::WrongAddress, Some(draft)).await;
        };
        let Ok(model) = ModelName::parse(&draft.model) else {
            return answer(&state, &headers, &principal, Notice::WrongModel, Some(draft)).await;
        };
        let same = old.as_ref().is_some_and(|old| old.address == address);
        let (contract, register) = (same && read("contract") == "1", same && read("register") == "1");
        let (host, model) = (address.host().to_owned(), model.as_str().to_owned());
        Some(Confirmed { address: address.to_string(), host, model, contract, register, key_needed: !same })
    };
    let version = old.as_ref().map(|old| old.revision.clone()).unwrap_or_default();
    with_nav(&state, &headers, &principal, "/admin/ai", |tr, csrf_token, nav| {
        let effects = effects(&tr, old.as_ref(), wanted.as_ref());
        let (purpose, lock) = ("sensitive_settings", lock.filter(|_| wanted.is_some()));
        render(&ConfirmPage { nav, csrf_token, purpose, effects, wanted, version, lock, tr })
    })
    .await
}

fn effects(tr: &i18n::Tr<'_>, old: Option<&Service>, new: Option<&Confirmed>) -> Vec<(&'static str, String, String)> {
    let none = || tr.msg("ai-service-nothing");
    let done = |done: bool| tr.msg(if done { "ai-service-yes" } else { "ai-service-no" });
    let mut effects = vec![
        (
            "ai-service-address",
            old.map_or_else(none, |s| s.address.to_string()),
            new.map_or_else(none, |s| s.address.clone()),
        ),
        (
            "ai-service-model",
            old.map_or_else(none, |s| s.model.as_str().to_owned()),
            new.map_or_else(none, |s| s.model.clone()),
        ),
        ("ai-service-contract", done(old.is_some_and(|s| s.contract.is_some())), done(new.is_some_and(|s| s.contract))),
        ("ai-service-register", done(old.is_some_and(|s| s.register.is_some())), done(new.is_some_and(|s| s.register))),
    ];
    effects.retain(|(_, before, after)| before != after);
    effects
}

async fn answer(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    notice: Notice,
    draft: Option<Draft>,
) -> Response {
    // Un essai manqué est une réponse, pas une requête refusée : la page est remplacée comme pour un essai réussi.
    let wrong = matches!(notice, Notice::WrongAddress | Notice::WrongModel);
    let status = if wrong { StatusCode::UNPROCESSABLE_ENTITY } else { StatusCode::OK };
    admin_ai::with_service(state, headers, principal, status, (notice, draft)).await
}

/// Ce que le script envoie, la clé d'accès touchée. Pas de `Debug` : la clé d'API y est.
#[derive(Deserialize)]
pub(crate) struct ServiceRequest {
    version: String,
    #[serde(default)]
    forget: String,
    #[serde(default)]
    address: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    key: String,
    #[serde(default)]
    contract: String,
    #[serde(default)]
    register: String,
}

impl ServiceRequest {
    /// `Err` : vrai si c'est la clé d'API qui ne va pas.
    fn wanted(&self) -> Result<Wanted, bool> {
        let key = match self.key.trim() {
            "" => None,
            key => Some(ApiKey::parse(key).map_err(|_| true)?),
        };
        Ok(Wanted {
            address: ServiceAddress::parse(&self.address).map_err(|_| false)?,
            model: ModelName::parse(&self.model).map_err(|_| false)?,
            key,
            contract: self.contract == "1",
            register: self.register == "1",
        })
    }
}

pub(crate) async fn save(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Json(req): Json<ServiceRequest>,
) -> Response {
    let (Ok(cap), Some(desk)) = (can_change_sensitive_settings(&principal), &state.ai_service) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(token) = presented(&headers, ReauthPurpose::SensitiveSettings) else { return refused(&state, &headers) };
    let reauth = SettingsReauth { session: &session, token: &token };
    let now = state.clock.now();
    let wanted = match (req.forget == "1").then_some(None).map_or_else(|| req.wanted().map(Some), Ok) {
        Ok(wanted) => wanted,
        Err(key) => return unusable(key),
    };
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        match &wanted {
            Some(wanted) => ai_service::save(&mut conn, &cap, reauth, (&desk.key, wanted), &req.version, now).await,
            None => Ok(ai_service::forget(&mut conn, &cap, reauth, &req.version, now).await?),
        }
    };
    match saved.await {
        Ok(_) => no_store(StatusCode::NO_CONTENT.into_response()),
        Err(ServiceSaveError::KeyNeeded) => unusable(true),
        Err(ServiceSaveError::Rules(RulesError::Stale)) => StatusCode::CONFLICT.into_response(),
        Err(ServiceSaveError::Rules(RulesError::Locked)) => {
            (StatusCode::CONFLICT, [("X-Waqf-Refused", "locked")]).into_response()
        }
        Err(ServiceSaveError::Rules(RulesError::Reauth)) => refused(&state, &headers),
        Err(error) => internal(&error),
    }
}

/// La page dit que c'est la clé d'API, sans la perdre.
fn unusable(key: bool) -> Response {
    let mut res = StatusCode::UNPROCESSABLE_ENTITY.into_response();
    if key {
        res.headers_mut().insert("X-Waqf-Refused", axum::http::HeaderValue::from_static("key"));
    }
    res
}

/// Essaie le service enregistré : une phrase inventée part, rien d'autre.
pub(crate) async fn test(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
) -> Response {
    let (Ok(cap), Some(desk)) = (can_change_sensitive_settings(&principal), &state.ai_service) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let notice = match &desk.trial {
        None => Notice::NoRelay,
        Some(trial) => {
            let started = async {
                let mut conn = state.pool.acquire().await.map_err(BotStoreError::from)?;
                ai_service::start_trial(&mut conn, &cap, &desk.key, state.clock.now()).await
            };
            match started.await {
                Ok(service) => match tried(&state, trial, service).await {
                    Ok(notice) => notice,
                    Err(error) => return internal(&error),
                },
                Err(TrialError::None) => Notice::Nothing,
                Err(TrialError::TooMany) => Notice::TooMany,
                Err(TrialError::KeyLost) => Notice::KeyLost,
                Err(TrialError::Store(error)) => return internal(&error),
            }
        }
    };
    answer(&state, &headers, &principal, notice, None).await
}

/// L'appel, sans tenir de connexion à la base, puis son résultat.
async fn tried(state: &AppState, trial: &TryService, service: Trial) -> Result<Notice, BotStoreError> {
    let revision = service.revision.clone();
    let result = trial(service).await;
    let mut conn = state.pool.acquire().await?;
    if !ai_service::end_trial(&mut conn, &revision, result.is_ok(), state.clock.now()).await? {
        return Ok(Notice::Moved);
    }
    Ok(result.map_or_else(Notice::Failed, |()| Notice::Passed))
}
