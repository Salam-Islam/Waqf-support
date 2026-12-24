//! Formulaire de contact public (P3-T1d, SPEC F-WIDGET-4, 4b et 6), appelé par le widget depuis les sites admis : un défi de
//! preuve de travail (`GET /w/v1/challenge`), puis la demande (`POST /w/v1/conversations`). Éteint sans réglage : 404.
//!
//! Le corps : le JSON de la demande, puis, si elle annonce des fichiers (`files`), un retour à la ligne et leurs contenus bout à
//! bout (P3-T3d) ; en JavaScript, `new Blob([JSON.stringify(demande), "\n", ...fichiers])`. Ni `multipart`, ni base64 : la
//! preuve est vérifiée avant de recevoir un fichier.
//!
//! Ni cookie ni session. Ordre : origine, débit de l'IP et du réseau, corps, champ piège et preuve, fichiers annoncés, place
//! restante cette heure, boîte en service, fichiers, puis la transaction ; seule une demande créée prend une place (`Desk::count`). **Aucune réponse ne dépend de ce que nous savons d'une adresse**, et aucune limite
//! n'est propre à une adresse : un tiers pourrait la remplir pour faire taire son titulaire (seul l'accusé en a une). Ni l'adresse, ni son empreinte, ni un motif lié à elle ne va au journal.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Json;
use axum::body::{Body, BodyDataStream};
use axum::extract::connect_info::ConnectInfo;
use axum::extract::{Extension, State};
use axum::http::header::{
    ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN, ACCESS_CONTROL_MAX_AGE,
    ORIGIN, VARY,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::audit::IpHash;
use domain::contact_files::{AnnouncedFiles, ContactFile, FilesError};
use domain::contact_form::{
    AdmittedRequest, ContactMessageError, DisposableDomains, IdempotencyKey, Refusal, Submission,
};
use domain::ports::{BlobError, SecretRng};
use domain::proof_of_work::{Difficulty, issue};
use domain::{EmailAddress, Timestamp, limits};
use serde::Deserialize;
use serde_json::json;
use store::contact_form::Creation;
use store::conversation::RepoError;

use crate::client_ip::{client_ip, ip_hash, ip_prefix_hash};
use crate::contact_challenge::ChallengeKey;
use crate::contact_files::{Uploads, contents, drain, first_line};
use crate::os_rng::OsSecretRng;
use crate::rate_limit::{RateLimiter, Verdict};
use crate::settings::{PublicOrigin, Settings};
use crate::{AppState, no_store};

pub(crate) type Peer = Option<Extension<ConnectInfo<SocketAddr>>>;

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
    /// Page de suivi (P3-T3b).
    tracking: Gate,
    admitted: RateLimiter<IpHash>,
    global: RateLimiter<()>,
    uploads: Uploads,
}

impl Desk {
    pub(crate) fn new(form: ContactForm, settings: &Settings) -> Option<Self> {
        Some(Self {
            form,
            key: ChallengeKey::derive(&settings.ip_hash_key)?,
            challenges: Gate::new(limits::WIDGET_RATE_CHALLENGES_PER_IP, limits::WIDGET_RATE_CHALLENGES_PER_NETWORK),
            submissions: Gate::new(limits::WIDGET_RATE_PER_IP, limits::WIDGET_RATE_PER_NETWORK),
            tracking: Gate::new(limits::TRACKING_RATE_PER_IP, limits::TRACKING_RATE_PER_NETWORK),
            admitted: RateLimiter::new(limits::WIDGET_RATE_ADMITTED_WINDOW, limits::WIDGET_RATE_ADMITTED_PER_NETWORK),
            global: RateLimiter::new(limits::WIDGET_RATE_ADMITTED_WINDOW, limits::WIDGET_RATE_GLOBAL),
            uploads: Uploads::new(),
        })
    }

    /// L'adresse de la boîte du formulaire, où écrire en cas de souci.
    pub(crate) fn contact(&self) -> &str {
        self.form.ack_from.as_str()
    }

    /// Compte une requête de la page de suivi.
    pub(crate) fn tracking(&self, state: &AppState, headers: &HeaderMap, peer: Peer) -> Result<(), No> {
        self.tracking.pass(state, headers, peer).map(|_| ())
    }

    /// Reste-t-il de la place cette heure, en tout et pour ce réseau ? Ne compte rien.
    fn has_room(&self, network: &IpHash, now: Timestamp) -> bool {
        if self.global.is_full(&(), now) {
            tracing::warn!("formulaire de contact : limite globale atteinte, demandes refusées");
            return false;
        }
        !self.admitted.is_full(network, now)
    }

    /// Compte une demande **créée**, et elle seule : ni une preuve rejouée, ni une relance, ni une requête interrompue ne ferme
    /// donc le formulaire. Des envois simultanés peuvent dépasser la limite de quelques unités.
    fn count(&self, network: IpHash, now: Timestamp) {
        let _ = (self.admitted.hit(network, now), self.global.hit((), now));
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
        // Un réseau déjà plein ne remplit pas la table des IP.
        if self.networks.is_full(&network, now) {
            return Err(No::TooMany);
        }
        let allowed = self.ips.hit(ip, now) == Verdict::Allowed && self.networks.hit(network, now) == Verdict::Allowed;
        if allowed { Ok(network) } else { Err(No::TooMany) }
    }
}

/// Pourquoi une demande n'est pas acceptée : un code pour le widget, un texte pour la personne. Rien de ce qui a été reçu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum No {
    /// Refus sans explication : champ piège, requête mal formée, IP inconnue.
    Refused,
    /// Preuve de travail fausse, échue ou déjà utilisée : demander un nouveau défi.
    Challenge,
    Email,
    DisposableEmail,
    MessageEmpty,
    MessageTooLong,
    /// Trop de fichiers, ou trop lourds.
    FilesLimit,
    /// Fichier vide ou de format refusé.
    File,
    KeyReused,
    TooMany,
    /// Plus de place pour des fichiers ; la même demande sans fichier passerait.
    FilesBusy,
    Unavailable,
    /// Comme `Unavailable`, après un délai dépassé : la suite de l'envoi n'est plus attendue.
    Late,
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
            Self::FilesLimit => (StatusCode::UNPROCESSABLE_ENTITY, "files_limit", "contact-form-files-limit"),
            Self::File => (StatusCode::UNPROCESSABLE_ENTITY, "file", "contact-form-file"),
            Self::KeyReused => (StatusCode::CONFLICT, "key_reused", "contact-form-key-reused"),
            Self::TooMany => (StatusCode::TOO_MANY_REQUESTS, "too_many", "contact-form-too-many"),
            Self::FilesBusy => (StatusCode::TOO_MANY_REQUESTS, "files_busy", "contact-form-files-busy"),
            Self::Unavailable | Self::Late => {
                (StatusCode::SERVICE_UNAVAILABLE, "unavailable", "contact-form-unavailable")
            }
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

impl From<FilesError> for No {
    fn from(error: FilesError) -> Self {
        match error {
            FilesError::Limit => Self::FilesLimit,
            FilesError::Refused => Self::File,
            FilesError::Mismatch => Self::Refused,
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
    /// Fichiers dont les contenus suivent, dans cet ordre.
    #[serde(default)]
    files: Vec<Announced>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Announced {
    name: String,
    size: usize,
}

/// Une demande dont la preuve est vérifiée et que le formulaire peut prendre ; ses fichiers restent à lire.
struct Ready {
    request: AdmittedRequest,
    key: IdempotencyKey,
    files: AnnouncedFiles,
    /// Instant où la preuve a été jugée : un long envoi ne la périme pas.
    at: Timestamp,
    /// Début des fichiers, reçu avec la demande.
    start: Vec<u8>,
}

/// Une panne ne s'explique pas à la personne : elle va au journal, sans rien de la demande.
fn failed(error: impl std::fmt::Display) -> No {
    tracing::error!(%error, "formulaire de contact : demande non enregistrée");
    No::Unavailable
}

#[derive(Debug, thiserror::Error)]
enum SaveError {
    #[error(transparent)]
    Store(#[from] RepoError),
    #[error(transparent)]
    Blob(#[from] BlobError),
}

/// Borne une étape à `WIDGET_REQUEST_TIMEOUT` ; au-delà, elle est abandonnée et sa transaction annulée.
async fn in_time<T>(step: impl Future<Output = Result<T, No>>) -> Result<T, No> {
    tokio::time::timeout(limits::WIDGET_REQUEST_TIMEOUT, step).await.unwrap_or(Err(No::Late))
}

/// Envoi d'une demande. 202 et le même texte dans tous les cas acceptés : ni jeton, ni identifiant, ni numéro (AC-WIDGET-5).
pub(crate) async fn submit(State(state): State<AppState>, peer: Peer, headers: HeaderMap, body: Body) -> Response {
    let Some(desk) = &state.contact_form else { return StatusCode::NOT_FOUND.into_response() };
    let site = site(&state, desk, &headers);
    if !matches!(site, Site::Allowed(_)) {
        return answer(&site, StatusCode::FORBIDDEN);
    }
    let mut parts = body.into_data_stream();
    let done = match desk.submissions.pass(&state, &headers, peer) {
        Ok(network) => receive(&state, desk, &headers, network, &mut parts).await,
        Err(no) => Err(no),
    };
    if done.as_ref().is_err_and(|no| *no != No::Late) {
        drain(&mut parts).await;
    }
    let done = done.map(|()| {
        let message = text(&state, desk, &headers, "contact-form-received");
        (StatusCode::ACCEPTED, Json(json!({ "status": "received", "message": message }))).into_response()
    });
    finish(&state, desk, &headers, &site, done)
}

async fn receive(
    state: &AppState,
    desk: &Desk,
    headers: &HeaderMap,
    network: IpHash,
    parts: &mut BodyDataStream,
) -> Result<(), No> {
    let ready = in_time(admit(state, desk, headers, &network, parts)).await?;
    // Gardée jusqu'à la fin : au plus `WIDGET_UPLOADS_MAX` envois en mémoire.
    let mut _slot = None;
    let mut files = Vec::new();
    let total = ready.files.total();
    if !ready.files.is_empty() {
        _slot = Some(desk.uploads.enter(&network, state.clock.now()).ok_or(No::FilesBusy)?);
        let sent = contents(parts, ready.start, total).await?;
        files = ready.files.read(&sent)?;
    }
    let created = || {
        let now = state.clock.now();
        desk.count(network, now);
        desk.uploads.count(&network, total, now);
    };
    in_time(save(state, desk, &ready.request, files.into(), &ready.key, ready.at, created)).await
}

/// Lit la demande et la juge, avant tout fichier. Avec des fichiers, le défi doit aussi être frais et jamais utilisé, sauf relance :
/// sinon une preuve déjà servie ouvrirait encore des envois.
async fn admit(
    state: &AppState,
    desk: &Desk,
    headers: &HeaderMap,
    network: &IpHash,
    parts: &mut BodyDataStream,
) -> Result<Ready, No> {
    let (json, start) = first_line(parts).await?;
    let sent: Sent = serde_json::from_slice(&json).map_err(|_| No::Refused)?;
    let key = headers.get(IDEMPOTENCY_KEY).and_then(|v| v.to_str().ok()).ok_or(No::Refused)?;
    let key = IdempotencyKey::parse(key).map_err(|_| No::Refused)?;
    let Sent { email, message, locale, website: trap, challenge, solution, files } = sent;
    let submission = Submission { email, message, locale, trap, challenge, solution };
    let request = submission.admit(&desk.form.disposable, &desk.key)?;
    let files = AnnouncedFiles::parse(files.into_iter().map(|Announced { name, size }| (name, size)).collect())?;
    if files.is_empty() && !start.is_empty() {
        return Err(No::Refused);
    }
    if !files.is_empty() && state.blobs.is_none() {
        return Err(failed("fichiers joints sans stockage"));
    }
    let at = state.clock.now();
    if !desk.has_room(network, at) {
        return Err(No::TooMany);
    }
    // Boîte coupée ou en marche parallèle : ni accusé, ni lien de suivi ne partirait. Même refus pour toute adresse.
    if !store::mailboxes::is_live(&state.pool, &desk.form.ack_from).await.map_err(failed)? {
        return Err(failed("la boîte de form_ack_from n'est pas en service"));
    }
    if !files.is_empty()
        && !store::contact_form::may_send_files(&state.pool, request.proof(), &key, at).await.map_err(failed)?
    {
        return Err(No::Challenge);
    }
    Ok(Ready { request, key, files, at, start })
}

/// Enregistre la demande. `count` : appelé dès qu'elle est créée, avant tout autre travail qu'une coupure du client abandonnerait.
async fn save(
    state: &AppState,
    desk: &Desk,
    request: &AdmittedRequest,
    files: Arc<[ContactFile]>,
    key: &IdempotencyKey,
    now: Timestamp,
    count: impl FnOnce(),
) -> Result<(), No> {
    let (blobs, contents) = (state.blobs.clone(), Arc::clone(&files));
    let put = async || {
        let blobs = blobs.ok_or(BlobError::Unavailable)?;
        let put_all = move || {
            contents.iter().try_for_each(|file| {
                let same = blobs.put(file.content())? == store::blobs::sha256(file.content());
                if same { Ok(()) } else { Err(BlobError::Corrupted) }
            })
        };
        Ok::<_, SaveError>(tokio::task::spawn_blocking(put_all).await.unwrap_or(Err(BlobError::Unavailable))?)
    };
    let created =
        store::contact_form::create(&state.pool, request, &files, key, Some(&desk.form.ack_from), now, put).await;
    match created.map_err(failed)? {
        Creation::Created { ack_dropped, .. } => {
            count();
            if ack_dropped {
                tracing::error!("formulaire de contact : accusé abandonné, plus aucune heure libre");
            }
            if let Err(error) = store::contact_form::purge(&state.pool, now).await {
                tracing::warn!(%error, "formulaire de contact : défis échus non oubliés");
            }
            Ok(())
        }
        Creation::Replayed { .. } => Ok(()),
        Creation::KeyReused => Err(No::KeyReused),
        Creation::ProofSpent | Creation::ProofExpired => Err(No::Challenge),
    }
}
