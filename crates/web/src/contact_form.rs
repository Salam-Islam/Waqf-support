//! Formulaire de contact public (P3-T1d, SPEC F-WIDGET-4, 4b et 6), appelé par le widget depuis les sites admis : un défi de
//! preuve de travail (`GET /w/v1/challenge`), puis la demande (`POST /w/v1/conversations`). Éteint sans réglage : 404.
//!
//! Ni cookie ni session. Ordre : origine, débit de l'IP et du réseau, corps, champ piège et preuve, puis la seule transaction ;
//! elle consomme la preuve **avant** que la demande compte pour son réseau, pour tous et pour son adresse (`Desk::admit`). **Aucune réponse ne dépend de ce que nous savons d'une adresse** : au-delà de sa
//! limite, la demande est acceptée sans effet. Ni l'adresse, ni son empreinte, ni un motif lié à elle ne va au journal.

use std::net::SocketAddr;

use axum::Json;
use axum::body::{Body, to_bytes};
use axum::extract::connect_info::ConnectInfo;
use axum::extract::{Extension, State};
use axum::http::header::{
    ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN, ACCESS_CONTROL_MAX_AGE,
    ORIGIN, VARY,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::audit::IpHash;
use domain::contact_form::{ContactMessageError, DisposableDomains, IdempotencyKey, Refusal, Submission};
use domain::ports::SecretRng;
use domain::proof_of_work::{Difficulty, issue};
use domain::{EmailAddress, Timestamp, limits};
use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use serde_json::json;
use sha2::Sha256;
use store::contact_form::{Creation, Effect};

use crate::client_ip::{client_ip, ip_hash, ip_prefix_hash};
use crate::contact_challenge::ChallengeKey;
use crate::os_rng::OsSecretRng;
use crate::rate_limit::{RateLimiter, Verdict};
use crate::settings::{IpHashKey, PublicOrigin, Settings};
use crate::{AppState, no_store};

type Peer = Option<Extension<ConnectInfo<SocketAddr>>>;

const IDEMPOTENCY_KEY: &str = "idempotency-key";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ContactFormError {
    /// Rang dans la liste, à partir de 1.
    #[error("widget_origins : origine n° {0} invalide (https://hôte, sans chemin)")]
    Origin(usize),
    #[error("widget_origins : trop d'origines")]
    TooManyOrigins,
}

/// Réglages du formulaire allumé. Il exige une boîte qui accuse réception : sans accusé, le visiteur n'aurait ni preuve que
/// sa demande est arrivée, ni lien de suivi.
#[derive(Debug, Clone)]
pub struct ContactForm {
    origins: Vec<PublicOrigin>,
    disposable: DisposableDomains,
    difficulty: Difficulty,
    ack_from: EmailAddress,
}

impl ContactForm {
    pub fn new(
        origins: Vec<PublicOrigin>,
        disposable: DisposableDomains,
        difficulty: Difficulty,
        ack_from: EmailAddress,
    ) -> Self {
        Self { origins, disposable, difficulty, ack_from }
    }

    /// Lit la liste `widget_origins`.
    pub fn origins(origins: &[String]) -> Result<Vec<PublicOrigin>, ContactFormError> {
        if origins.len() > limits::WIDGET_ORIGINS_MAX {
            return Err(ContactFormError::TooManyOrigins);
        }
        let parse = |(i, origin): (usize, &String)| {
            PublicOrigin::parse(origin).map_err(|_| ContactFormError::Origin(i.saturating_add(1)))
        };
        origins.iter().enumerate().map(parse).collect()
    }
}

/// Le formulaire allumé et ses compteurs. Aucune IP ni adresse en clair : des empreintes à clé, en mémoire.
pub(crate) struct Desk {
    form: ContactForm,
    key: ChallengeKey,
    challenges: Gate,
    submissions: Gate,
    admitted: RateLimiter<IpHash>,
    addresses: RateLimiter<[u8; 32]>,
    global: RateLimiter<()>,
}

impl Desk {
    pub(crate) fn new(form: ContactForm, settings: &Settings) -> Option<Self> {
        Some(Self {
            form,
            key: ChallengeKey::derive(&settings.ip_hash_key)?,
            challenges: Gate::new(limits::WIDGET_RATE_CHALLENGES_PER_IP, limits::WIDGET_RATE_CHALLENGES_PER_NETWORK),
            submissions: Gate::new(limits::WIDGET_RATE_PER_IP, limits::WIDGET_RATE_PER_NETWORK),
            admitted: RateLimiter::new(limits::WIDGET_RATE_ADMITTED_WINDOW, limits::WIDGET_RATE_ADMITTED_PER_NETWORK),
            addresses: RateLimiter::new(limits::WIDGET_RATE_ADMITTED_WINDOW, limits::WIDGET_RATE_PER_ADDRESS),
            global: RateLimiter::new(limits::WIDGET_RATE_ADMITTED_WINDOW, limits::WIDGET_RATE_GLOBAL),
        })
    }

    /// Compte une demande à la preuve neuve, et rend son effet. L'adresse vient en dernier : ce qui est refusé ne compte pas
    /// contre elle.
    fn admit(&self, network: IpHash, address: [u8; 32], now: Timestamp) -> Effect {
        if self.admitted.hit(network, now) == Verdict::Limited {
            return Effect::Refuse;
        }
        if self.global.hit((), now) == Verdict::Limited {
            tracing::warn!("formulaire de contact : limite globale atteinte, demandes refusées");
            return Effect::Refuse;
        }
        match self.addresses.hit(address, now) {
            Verdict::Allowed => Effect::Open,
            Verdict::Limited => Effect::Silent,
        }
    }
}

/// Limites par IP et par réseau d'une route. Le réseau ne compte que ce que l'IP pouvait encore faire.
struct Gate {
    ips: RateLimiter<IpHash>,
    networks: RateLimiter<IpHash>,
}

impl Gate {
    fn new(per_ip: u32, per_network: u32) -> Self {
        let window = limits::WIDGET_RATE_WINDOW;
        Self { ips: RateLimiter::new(window, per_ip), networks: RateLimiter::new(window, per_network) }
    }

    /// Rend l'empreinte du réseau.
    fn pass(&self, state: &AppState, headers: &HeaderMap, peer: Peer) -> Result<IpHash, No> {
        let peer = peer.map(|Extension(ConnectInfo(addr))| addr);
        let (key, now) = (&state.settings.ip_hash_key, state.clock.now());
        let ip = client_ip(&state.settings.client_ip, headers, peer).ok_or(No::Refused)?;
        let (ip, network) = ip_hash(key, ip).zip(ip_prefix_hash(key, ip)).ok_or(No::Unavailable)?;
        let allowed = self.ips.hit(ip, now) == Verdict::Allowed && self.networks.hit(network, now) == Verdict::Allowed;
        if allowed { Ok(network) } else { Err(No::TooMany) }
    }
}

/// Empreinte à clé de l'adresse sans son étiquette, séparée des empreintes d'IP par un préfixe.
fn address_hash(key: &IpHashKey, address: &EmailAddress) -> Option<[u8; 32]> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).ok()?;
    mac.update(b"waqf:contact-form-address:");
    mac.update(address.untagged().as_bytes());
    Some(mac.finalize().into_bytes().into())
}

/// Pourquoi une demande n'est pas acceptée : un code pour le widget, un texte pour la personne. Rien de ce qui a été reçu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum No {
    /// Refus sans explication : champ piège, requête mal formée, IP inconnue.
    Refused,
    /// Preuve de travail fausse, échue ou déjà utilisée : demander un nouveau défi.
    Challenge,
    Email,
    DisposableEmail,
    MessageEmpty,
    MessageTooLong,
    KeyReused,
    TooMany,
    Unavailable,
}

impl No {
    /// Statut, code du JSON, et message traduit.
    fn parts(self) -> (StatusCode, &'static str, &'static str) {
        match self {
            Self::Refused => (StatusCode::BAD_REQUEST, "refused", "contact-form-refused"),
            Self::Challenge => (StatusCode::BAD_REQUEST, "challenge", "contact-form-challenge"),
            Self::Email => (StatusCode::UNPROCESSABLE_ENTITY, "email", "contact-form-email"),
            Self::DisposableEmail => {
                (StatusCode::UNPROCESSABLE_ENTITY, "email_disposable", "contact-form-email-disposable")
            }
            Self::MessageEmpty => (StatusCode::UNPROCESSABLE_ENTITY, "message_empty", "contact-form-message-empty"),
            Self::MessageTooLong => {
                (StatusCode::UNPROCESSABLE_ENTITY, "message_too_long", "contact-form-message-too-long")
            }
            Self::KeyReused => (StatusCode::CONFLICT, "key_reused", "contact-form-key-reused"),
            Self::TooMany => (StatusCode::TOO_MANY_REQUESTS, "too_many", "contact-form-too-many"),
            Self::Unavailable => (StatusCode::SERVICE_UNAVAILABLE, "unavailable", "contact-form-unavailable"),
        }
    }
}

impl From<Refusal> for No {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::Trap => Self::Refused,
            Refusal::Proof(_) => Self::Challenge,
            Refusal::Email(_) => Self::Email,
            Refusal::DisposableDomain => Self::DisposableEmail,
            Refusal::Message(ContactMessageError::Empty) => Self::MessageEmpty,
            Refusal::Message(ContactMessageError::TooLong) => Self::MessageTooLong,
        }
    }
}

/// Origine d'une requête.
enum Site<'a> {
    /// Un site admis, ou le nôtre : lui seul peut lire la réponse.
    Allowed(&'a HeaderValue),
    /// Aucune : jamais le cas d'un envoi par un navigateur.
    Unstated,
    Foreign,
}

fn site<'a>(state: &AppState, desk: &Desk, headers: &'a HeaderMap) -> Site<'a> {
    let Some(origin) = headers.get(ORIGIN) else { return Site::Unstated };
    let own = std::iter::once(&state.settings.public_origin);
    if own.chain(&desk.form.origins).any(|known| origin == known.as_str()) {
        Site::Allowed(origin)
    } else {
        Site::Foreign
    }
}

/// Réponse jamais gardée, lisible par le seul site qui a appelé (CORS, SECURITY §8 ; jamais `Allow-Credentials`).
fn answer(site: &Site<'_>, response: impl IntoResponse) -> Response {
    let mut response = no_store(response.into_response());
    let headers = response.headers_mut();
    headers.insert(VARY, HeaderValue::from_static("Origin"));
    if let Site::Allowed(origin) = site {
        headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, (*origin).clone());
    }
    response
}

/// Le texte, dans la langue demandée par le widget (`Accept-Language`), et l'adresse où écrire en cas de souci.
fn text(state: &AppState, desk: &Desk, headers: &HeaderMap, id: &str) -> String {
    state.i18n.negotiate_browser(headers).with(id, desk.form.ack_from.as_str().to_owned())
}

fn finish(state: &AppState, desk: &Desk, headers: &HeaderMap, site: &Site<'_>, done: Result<Response, No>) -> Response {
    match done {
        Ok(response) => answer(site, response),
        Err(no) => {
            let (status, code, id) = no.parts();
            answer(site, (status, Json(json!({ "error": code, "message": text(state, desk, headers, id) }))))
        }
    }
}

/// Question préalable du navigateur (CORS) d'un autre site.
pub(crate) async fn preflight(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Some(desk) = &state.contact_form else { return StatusCode::NOT_FOUND.into_response() };
    let site = site(&state, desk, &headers);
    if !matches!(site, Site::Allowed(_)) {
        return answer(&site, StatusCode::FORBIDDEN);
    }
    let allowed = [
        (ACCESS_CONTROL_ALLOW_METHODS, "GET, POST"),
        (ACCESS_CONTROL_ALLOW_HEADERS, "content-type, idempotency-key"),
        (ACCESS_CONTROL_MAX_AGE, "600"),
    ];
    answer(&site, (StatusCode::NO_CONTENT, allowed))
}

/// Nouveau défi. Notre propre page l'appelle sans en-tête `Origin` : admise. Un autre site peut aussi le taire
/// (image, lien) : son navigateur le dit alors par `Sec-Fetch-Site`, et la visite ne compte pas contre la personne.
pub(crate) async fn challenge(State(state): State<AppState>, peer: Peer, headers: HeaderMap) -> Response {
    let Some(desk) = &state.contact_form else { return StatusCode::NOT_FOUND.into_response() };
    let site = site(&state, desk, &headers);
    let elsewhere = headers.get("sec-fetch-site").is_some_and(|from| from != "same-origin");
    if matches!(site, Site::Foreign) || (matches!(site, Site::Unstated) && elsewhere) {
        return answer(&site, StatusCode::FORBIDDEN);
    }
    let done = desk.challenges.pass(&state, &headers, peer).and_then(|_| {
        let mut nonce = [0; 16];
        OsSecretRng.fill_secret(&mut nonce).map_err(|_| No::Unavailable)?;
        let difficulty = desk.form.difficulty;
        let challenge = issue(nonce, difficulty, state.clock.now(), &desk.key).map_err(|_| No::Unavailable)?;
        Ok(Json(json!({ "challenge": challenge, "bits": difficulty.bits() })).into_response())
    });
    finish(&state, desk, &headers, &site, done)
}

/// Corps d'une demande. Pas de `Debug` : contient l'adresse et le message.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sent {
    email: String,
    message: String,
    #[serde(default)]
    locale: Option<String>,
    /// Champ caché du formulaire : vide chez une vraie personne.
    #[serde(default)]
    website: String,
    challenge: String,
    solution: String,
}

/// Envoi d'une demande. 202 et le même texte dans tous les cas acceptés : ni jeton, ni identifiant, ni numéro (AC-WIDGET-5).
pub(crate) async fn submit(State(state): State<AppState>, peer: Peer, headers: HeaderMap, body: Body) -> Response {
    let Some(desk) = &state.contact_form else { return StatusCode::NOT_FOUND.into_response() };
    let site = site(&state, desk, &headers);
    if !matches!(site, Site::Allowed(_)) {
        return answer(&site, StatusCode::FORBIDDEN);
    }
    let done = match desk.submissions.pass(&state, &headers, peer) {
        Ok(network) => {
            tokio::time::timeout(limits::WIDGET_REQUEST_TIMEOUT, receive(&state, desk, &headers, network, body))
                .await
                .unwrap_or(Err(No::Unavailable))
        }
        Err(no) => Err(no),
    };
    let done = done.map(|()| {
        let message = text(&state, desk, &headers, "contact-form-received");
        (StatusCode::ACCEPTED, Json(json!({ "status": "received", "message": message }))).into_response()
    });
    finish(&state, desk, &headers, &site, done)
}

async fn receive(state: &AppState, desk: &Desk, headers: &HeaderMap, network: IpHash, body: Body) -> Result<(), No> {
    let body = to_bytes(body, limits::WIDGET_BODY_MAX_BYTES).await.map_err(|_| No::MessageTooLong)?;
    let sent: Sent = serde_json::from_slice(&body).map_err(|_| No::Refused)?;
    let key = headers.get(IDEMPOTENCY_KEY).and_then(|v| v.to_str().ok()).ok_or(No::Refused)?;
    let key = IdempotencyKey::parse(key).map_err(|_| No::Refused)?;
    let Sent { email, message, locale, website: trap, challenge, solution } = sent;
    let submission = Submission { email, message, locale, trap, challenge, solution };
    let request = submission.admit(&desk.form.disposable, &desk.key)?;

    let now = state.clock.now();
    let address = address_hash(&state.settings.ip_hash_key, request.email()).ok_or(No::Unavailable)?;
    let decide = || desk.admit(network, address, now);
    let created =
        store::contact_form::create(&state.pool, &request, &key, Some(&desk.form.ack_from), decide, now).await;
    let created = created.map_err(|error| {
        tracing::error!(%error, "formulaire de contact : demande non enregistrée");
        No::Unavailable
    })?;
    match created {
        Creation::Created { .. } | Creation::Silenced => {
            if let Err(error) = store::contact_form::purge(&state.pool, now).await {
                tracing::warn!(%error, "formulaire de contact : défis échus non oubliés");
            }
            Ok(())
        }
        Creation::Replayed { .. } => Ok(()),
        Creation::Refused => Err(No::TooMany),
        Creation::KeyReused => Err(No::KeyReused),
        Creation::ProofSpent | Creation::ProofExpired => Err(No::Challenge),
    }
}
