//! Formulaire de contact public (P3-T1d, SPEC F-WIDGET-4, 4b et 6), appelé par sa page (`contact_page`, P3-T2a) et elle seule :
//! un défi de preuve de travail (`GET /w/v1/challenge`), puis la demande (`POST /w/v1/conversations`). Éteint sans réglage : 404.
//!
//! Le corps : le JSON de la demande, puis, si elle annonce des fichiers (`files`), un retour à la ligne et leurs contenus bout à
//! bout (P3-T3d) ; en JavaScript, `new Blob([JSON.stringify(demande), "\n", ...fichiers])`. Ni `multipart`, ni base64 : la
//! preuve est vérifiée avant de recevoir un fichier.
//!
//! Ni cookie ni session. Ordre : origine, débit de l'IP et du réseau, corps, champ piège et preuve, fichiers annoncés, place
//! restante cette heure, boîte en service, fichiers, puis la transaction ; seule une demande créée prend une place (`Desk::count`). **Aucune réponse ne dépend de ce que nous savons d'une adresse**, et aucune limite
//! n'est propre à une adresse : un tiers pourrait la remplir pour faire taire son titulaire (seul l'accusé en a une). Ni l'adresse, ni son empreinte, ni un motif lié à elle ne va au journal.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};

use axum::Json;
use axum::body::{Body, BodyDataStream};
use axum::extract::connect_info::ConnectInfo;
use axum::extract::{Extension, State};
use axum::http::header::ORIGIN;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::audit::IpHash;
use domain::bot::graph::joined::Joined;
use domain::contact_files::{AnnouncedFiles, ContactFile, FilesError};
use domain::contact_form::{
    AdmittedRequest, ContactMessageError, DisposableDomains, IdempotencyKey, Refusal, Submission,
};
use domain::ports::{BlobError, SecretRng};
use domain::proof_of_work::{Difficulty, issue};
use domain::public_site::{FormSettings, FormState};
use domain::{EmailAddress, Timestamp, limits};
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Value, json};
use store::bot_stats::Known;
use store::contact_form::Creation;
use store::conversation::RepoError;
use store::service_settings::{PublicSite, ServerForm};
use tokio::sync::Semaphore;
use url::Url;

use crate::client_ip::{client_ip, ip_hash, ip_prefix_hash};
use crate::contact_challenge::ChallengeKey;
use crate::contact_files::{Uploads, contents, drain, first_line};
use crate::contact_page::{home_policy, policy};
use crate::os_rng::OsSecretRng;
use crate::rate_limit::{RateLimiter, Verdict};
use crate::settings::{PublicOrigin, Settings};
use crate::{AppState, no_store, privacy_page};

pub(crate) type Peer = Option<Extension<ConnectInfo<SocketAddr>>>;

pub(crate) const IDEMPOTENCY_KEY: &str = "idempotency-key";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ContactFormError {
    /// Rang dans la liste, à partir de 1.
    #[error("widget_origins : origine n° {0} invalide (https://hôte, sans chemin)")]
    Origin(usize),
    #[error("widget_origins : trop d'origines")]
    TooManyOrigins,
    #[error("widget_privacy : adresse invalide (https://hôte/chemin)")]
    Privacy,
}

/// Adresses web de la politique de confidentialité, montrée sous le formulaire (F-WIDGET-3) : `https`, sans identifiants.
/// Une langue sans adresse mène à la page en français.
#[derive(Debug, Clone)]
pub struct PrivacyUrls {
    fr: Url,
    ar: Option<Url>,
    en: Option<Url>,
}

impl PrivacyUrls {
    pub fn parse(fr: &str, ar: Option<&str>, en: Option<&str>) -> Result<Self, ContactFormError> {
        let read = |input: &str| {
            let url = Url::parse(input).map_err(|_| ContactFormError::Privacy)?;
            let bare = url.scheme() == "https" && url.username().is_empty() && url.password().is_none();
            bare.then_some(url).ok_or(ContactFormError::Privacy)
        };
        Ok(Self { fr: read(fr)?, ar: ar.map(read).transpose()?, en: en.map(read).transpose()? })
    }

    fn of(&self, lang: &str) -> &str {
        let own = match lang {
            "ar" => self.ar.as_ref(),
            "en" => self.en.as_ref(),
            _ => None,
        };
        own.unwrap_or(&self.fr).as_str()
    }
}

/// Réglages du formulaire allumé. Il exige une boîte qui accuse réception : sans accusé, le visiteur n'aurait ni preuve que
/// sa demande est arrivée, ni lien de suivi.
#[derive(Debug, Clone)]
pub struct ContactForm {
    origins: Vec<PublicOrigin>,
    disposable: DisposableDomains,
    difficulty: Difficulty,
    ack_from: EmailAddress,
    /// `None` : la politique que l'outil publie lui-même (`privacy_page`, P2-T34).
    privacy: Option<PrivacyUrls>,
}

impl ContactForm {
    pub fn new(
        origins: Vec<PublicOrigin>,
        disposable: DisposableDomains,
        difficulty: Difficulty,
        ack_from: EmailAddress,
        privacy: Option<PrivacyUrls>,
    ) -> Self {
        Self { origins, disposable, difficulty, ack_from, privacy }
    }

    /// Lit la liste `widget_origins` : les sites qui peuvent montrer la page du formulaire dans un cadre.
    pub fn origins(origins: &[String]) -> Result<Vec<PublicOrigin>, ContactFormError> {
        if origins.len() > limits::WIDGET_ORIGINS_MAX {
            return Err(ContactFormError::TooManyOrigins);
        }
        // Elles vont dans une CSP (`contact_page::policy`) : `Url` admet dans un hôte un joker et des séparateurs.
        let plain = |origin: &PublicOrigin| {
            origin.as_str().bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'/'))
        };
        let parse = |(i, origin): (usize, &String)| {
            let read = PublicOrigin::parse(origin).ok().filter(plain);
            read.ok_or(ContactFormError::Origin(i.saturating_add(1)))
        };
        origins.iter().enumerate().map(parse).collect()
    }
}

/// Ce que le serveur fixe pour un formulaire ouvert à l'écran (P2-T37a).
#[derive(Debug, Clone)]
pub struct FormGround {
    pub difficulty: Difficulty,
    /// `None` : la politique que l'outil publie lui-même.
    pub privacy: Option<PrivacyUrls>,
    /// Le serveur envoie les accusés de réception ; sinon, le formulaire reste fermé.
    pub acks: bool,
}

/// Le formulaire, ouvert ou fermé : ce qui est enregistré à l'écran, sinon la configuration du serveur.
pub(crate) struct Door {
    server: Option<Arc<Desk>>,
    ground: Option<FormGround>,
    counters: Arc<Counters>,
    /// Le formulaire de la dernière version lue.
    kept: Mutex<(i64, Option<Arc<Desk>>)>,
}

impl Door {
    pub(crate) fn new(server: Option<ContactForm>, ground: Option<FormGround>, settings: &Settings) -> Option<Self> {
        let counters = Arc::new(Counters::new(settings)?);
        let of_server =
            |form: &ContactForm| FormGround { difficulty: form.difficulty, privacy: form.privacy.clone(), acks: true };
        let ground = ground.or_else(|| server.as_ref().map(of_server));
        let server = match server {
            Some(form) => Some(Arc::new(Desk::new(form, Arc::clone(&counters))?)),
            None => None,
        };
        Some(Self { server, ground, counters, kept: Mutex::default() })
    }

    /// Le formulaire ouvert.
    pub(crate) fn desk(&self, site: &PublicSite) -> Option<Arc<Desk>> {
        if site.unread {
            return None;
        }
        let Some(form) = &site.form else { return self.server.clone() };
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if kept.0 != site.form_version {
            *kept = (site.form_version, self.build(form));
        }
        kept.1.clone()
    }

    fn build(&self, form: &FormSettings) -> Option<Arc<Desk>> {
        let FormState::Open(ack_from) = &form.state else { return None };
        let Some(ground) = self.ground.clone().filter(|ground| ground.acks) else {
            tracing::error!(
                "formulaire de contact ouvert à l'écran, fermé ici : accusés de réception éteints au serveur"
            );
            return None;
        };
        let origins = ContactForm::origins(&form.sites).ok();
        let read = origins.zip(DisposableDomains::parse(&form.disposable).ok()).and_then(|(origins, disposable)| {
            let form = ContactForm::new(origins, disposable, ground.difficulty, ack_from.clone(), ground.privacy);
            Desk::new(form, Arc::clone(&self.counters))
        });
        if read.is_none() {
            tracing::error!("formulaire de contact illisible en base : fermé");
        }
        read.map(Arc::new)
    }

    /// Le serveur envoie-t-il les accusés de réception ?
    pub(crate) fn can_open(&self) -> bool {
        self.ground.as_ref().is_some_and(|ground| ground.acks)
    }

    /// Le formulaire du serveur, comme point de départ de l'écran.
    pub(crate) fn server(&self) -> ServerForm {
        let form = match &self.server {
            Some(desk) => FormSettings {
                state: FormState::Open(desk.form.ack_from.clone()),
                sites: desk.form.origins.iter().map(|origin| origin.as_str().to_owned()).collect(),
                disposable: desk.form.disposable.to_sorted(),
            },
            None => FormSettings { state: FormState::Closed(None), sites: Vec::new(), disposable: Vec::new() },
        };
        ServerForm { form, our_policy: self.ground.as_ref().is_none_or(|ground| ground.privacy.is_none()) }
    }
}

/// Le formulaire allumé.
pub(crate) struct Desk {
    form: ContactForm,
    /// CSP de la page du formulaire (P3-T2a).
    frame_policy: HeaderValue,
    /// CSP de l'accueil du cadre (P3-T5).
    home_policy: HeaderValue,
    counters: Arc<Counters>,
}

/// Les compteurs du formulaire : un réglage changé ne les remet pas à zéro. Aucune IP ni adresse en clair : des empreintes à
/// clé, en mémoire.
pub(crate) struct Counters {
    key: ChallengeKey,
    challenges: Gate,
    requests: Quota,
    /// Envois vers une liste sans demande (P5-T16b), comptés à part : une vague d'idées ne ferme jamais le formulaire.
    entries: Quota,
    /// Chiffres du bot (P5-T8a) : leurs envois, et ce que chaque version peut compter.
    counts: Gate,
    counted: Arc<Known>,
    counters: Arc<Semaphore>,
    /// Page de suivi (P3-T3b).
    tracking: Gate,
    uploads: Uploads,
}

/// Les limites d'un envoi public : essais par IP et par réseau, puis envois gardés par réseau et en tout.
pub(crate) struct Quota {
    what: &'static str,
    tries: Gate,
    admitted: RateLimiter<IpHash>,
    global: RateLimiter<()>,
}

impl Quota {
    fn new(what: &'static str) -> Self {
        Self {
            what,
            tries: Gate::new(limits::WIDGET_RATE_PER_IP, limits::WIDGET_RATE_PER_NETWORK),
            admitted: RateLimiter::new(limits::WIDGET_RATE_ADMITTED_WINDOW, limits::WIDGET_RATE_ADMITTED_PER_NETWORK),
            global: RateLimiter::new(limits::WIDGET_RATE_ADMITTED_WINDOW, limits::WIDGET_RATE_GLOBAL),
        }
    }

    /// Compte un essai ; rend l'empreinte du réseau.
    pub(crate) fn pass(&self, state: &AppState, headers: &HeaderMap, peer: Peer) -> Result<IpHash, No> {
        self.tries.pass(state, headers, peer)
    }

    /// Reste-t-il de la place cette heure, en tout et pour ce réseau ? Ne compte rien.
    pub(crate) fn has_room(&self, network: &IpHash, now: Timestamp) -> bool {
        if self.global.is_full(&(), now) {
            tracing::warn!("{} : limite globale atteinte, envois refusés", self.what);
            return false;
        }
        !self.admitted.is_full(network, now)
    }

    /// Compte un envoi **créé**, et lui seul : ni une preuve rejouée, ni une relance, ni une requête interrompue ne ferme
    /// donc le formulaire. Des envois simultanés peuvent dépasser la limite de quelques unités.
    pub(crate) fn count(&self, network: IpHash, now: Timestamp) {
        let _ = (self.admitted.hit(network, now), self.global.hit((), now));
    }
}

impl Counters {
    fn new(settings: &Settings) -> Option<Self> {
        Some(Self {
            key: ChallengeKey::derive(&settings.ip_hash_key)?,
            challenges: Gate::new(limits::WIDGET_RATE_CHALLENGES_PER_IP, limits::WIDGET_RATE_CHALLENGES_PER_NETWORK),
            requests: Quota::new("formulaire de contact"),
            entries: Quota::new("listes sans demande"),
            counts: Gate::new(limits::BOT_EVENTS_PER_IP, limits::BOT_EVENTS_PER_NETWORK),
            counted: Arc::default(),
            counters: Arc::new(Semaphore::new(limits::BOT_COUNTS_AT_ONCE)),
            tracking: Gate::new(limits::TRACKING_RATE_PER_IP, limits::TRACKING_RATE_PER_NETWORK),
            uploads: Uploads::new(),
        })
    }
}

impl Desk {
    fn new(form: ContactForm, counters: Arc<Counters>) -> Option<Self> {
        Some(Self {
            frame_policy: policy(form.origins.iter().map(PublicOrigin::as_str))?,
            home_policy: home_policy(form.origins.iter().map(PublicOrigin::as_str))?,
            form,
            counters,
        })
    }

    pub(crate) fn entries(&self) -> &Quota {
        &self.counters.entries
    }

    /// Ce que chaque version du bot peut compter (P5-T8a).
    pub(crate) fn counted(&self) -> Arc<Known> {
        Arc::clone(&self.counters.counted)
    }

    /// Les places des envois de chiffres.
    pub(crate) fn counting_places(&self) -> &Arc<Semaphore> {
        &self.counters.counters
    }

    /// L'adresse de la boîte du formulaire, où écrire en cas de souci.
    pub(crate) fn contact(&self) -> &str {
        self.form.ack_from.as_str()
    }

    /// La boîte du formulaire : elle accuse réception et envoie les réponses.
    pub(crate) fn mailbox(&self) -> &EmailAddress {
        &self.form.ack_from
    }

    pub(crate) fn privacy(&self, lang: &str) -> String {
        self.form.privacy.as_ref().map_or_else(|| privacy_page::address(lang), |urls| urls.of(lang).to_owned())
    }

    pub(crate) fn frame_policy(&self) -> HeaderValue {
        self.frame_policy.clone()
    }

    pub(crate) fn home_policy(&self) -> HeaderValue {
        self.home_policy.clone()
    }

    /// Compte une requête de la page de suivi.
    pub(crate) fn tracking(&self, state: &AppState, headers: &HeaderMap, peer: Peer) -> Result<(), No> {
        self.counters.tracking.pass(state, headers, peer).map(|_| ())
    }

    /// Compte un envoi des chiffres du bot.
    pub(crate) fn counting(&self, state: &AppState, headers: &HeaderMap, peer: Peer) -> Result<(), No> {
        self.counters.counts.pass(state, headers, peer).map(|_| ())
    }

    pub(crate) fn key(&self) -> &ChallengeKey {
        &self.counters.key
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

/// Pourquoi une demande n'est pas acceptée : un code pour la page, un texte pour la personne. Rien de ce qui a été reçu.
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
    /// Envoi vers une liste que le bot n'offre plus, ou pas ainsi.
    Unlisted,
    /// La liste ne peut plus rien recevoir : réessayer n'y changerait rien.
    ListFull,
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
            Self::Unlisted => (StatusCode::CONFLICT, "unlisted", "bot-list-changed"),
            Self::ListFull => (StatusCode::CONFLICT, "list_full", "bot-list-full"),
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

/// Le texte, dans la langue de la page (`Accept-Language`), et l'adresse où écrire en cas de souci.
fn text(state: &AppState, desk: &Desk, headers: &HeaderMap, id: &str) -> String {
    state.i18n.negotiate_browser(headers).with(id, desk.form.ack_from.as_str().to_owned())
}

pub(crate) fn finish(state: &AppState, desk: &Desk, headers: &HeaderMap, done: Result<Response, No>) -> Response {
    no_store(done.unwrap_or_else(|no| {
        let (status, code, id) = no.parts();
        (status, Json(json!({ "error": code, "message": text(state, desk, headers, id) }))).into_response()
    }))
}

pub(crate) fn forbidden() -> Response {
    no_store(StatusCode::FORBIDDEN.into_response())
}

/// Nouveau défi, pour notre page seulement : elle l'appelle sans en-tête `Origin`. Un autre site peut aussi le taire
/// (image, lien) : son navigateur le dit alors par `Sec-Fetch-Site`, et la visite ne compte pas contre la personne.
pub(crate) async fn challenge(State(state): State<AppState>, peer: Peer, headers: HeaderMap) -> Response {
    let Some(desk) = state.desk() else { return StatusCode::NOT_FOUND.into_response() };
    let foreign = headers.get(ORIGIN).is_some_and(|from| from != state.settings.public_origin.as_str());
    if foreign || headers.get("sec-fetch-site").is_some_and(|from| from != "same-origin") {
        return forbidden();
    }
    let done = desk.counters.challenges.pass(&state, &headers, peer).and_then(|_| {
        let mut nonce = [0; 16];
        OsSecretRng.fill_secret(&mut nonce).map_err(|_| No::Unavailable)?;
        let difficulty = desk.form.difficulty;
        let challenge = issue(nonce, difficulty, state.clock.now(), desk.key()).map_err(|_| No::Unavailable)?;
        Ok(Json(json!({ "challenge": challenge, "bits": difficulty.bits() })).into_response())
    });
    finish(&state, &desk, &headers, done)
}

/// Corps d'une demande. Pas de `Debug` : contient l'adresse et le message.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sent {
    email: String,
    message: String,
    #[serde(default)]
    locale: Option<String>,
    /// Code du catalogue (P3-T3c2), absent si la personne n'a rien choisi.
    #[serde(default)]
    product: Option<String>,
    /// Parcours du bot suivi avant d'écrire (P5-T4c2), absent si la personne n'en vient pas.
    #[serde(default)]
    from: Option<String>,
    /// Lus à part, par `joined` : mal écrits, même en JSON, ils ne font pas refuser la demande.
    #[serde(default, rename = "path")]
    _path: IgnoredAny,
    #[serde(default, rename = "answers")]
    _answers: IgnoredAny,
    /// Champ caché du formulaire : vide chez une vraie personne.
    #[serde(default)]
    website: String,
    challenge: String,
    solution: String,
    /// Fichiers dont les contenus suivent, dans cet ordre.
    #[serde(default)]
    files: Vec<Announced>,
}

/// Sorties prises dans le parcours et réponses du visiteur (P5-T15), de toute forme.
#[derive(Deserialize)]
struct Journey {
    #[serde(default)]
    path: Value,
    #[serde(default)]
    answers: Value,
}

/// Une réponse au bot : numéro de la question, et saisie.
#[derive(Deserialize)]
struct Answered {
    question: u32,
    value: String,
}

pub(crate) fn joined(json: &[u8]) -> Joined {
    // `IgnoredAny` saute ce que `Value` refuse (demi-caractère, nombre immense, imbrication) : une réponse perdue, pas la demande.
    let Ok(Journey { path, answers }) = serde_json::from_slice(json) else { return Joined::parse(None, [None]) };
    let answers = match answers {
        Value::Null => Vec::new(),
        Value::Array(answers) => answers,
        other => vec![other],
    };
    let read = |answer| serde_json::from_value(answer).ok().map(|Answered { question, value }| (question, value));
    Joined::parse(path.as_str(), answers.into_iter().map(read))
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

/// Une panne ne s'explique pas à la personne : elle va au journal, sans rien de l'envoi.
pub(crate) fn failed(error: impl std::fmt::Display) -> No {
    tracing::error!(%error, "envoi public non enregistré");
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
pub(crate) async fn in_time<T>(step: impl Future<Output = Result<T, No>>) -> Result<T, No> {
    tokio::time::timeout(limits::WIDGET_REQUEST_TIMEOUT, step).await.unwrap_or(Err(No::Late))
}

/// Lit le reste d'un envoi refusé, pour que sa réponse arrive ; sauf après un délai dépassé, où plus rien n'est attendu.
pub(crate) async fn spent(parts: &mut BodyDataStream, done: &Result<(), No>) {
    if done.as_ref().is_err_and(|no| *no != No::Late) {
        drain(parts).await;
    }
}

/// Envoi d'une demande. 202 et le même texte dans tous les cas acceptés : ni jeton, ni identifiant, ni numéro (AC-WIDGET-5).
pub(crate) async fn submit(State(state): State<AppState>, peer: Peer, headers: HeaderMap, body: Body) -> Response {
    let Some(desk) = state.desk() else { return StatusCode::NOT_FOUND.into_response() };
    if headers.get(ORIGIN).is_none_or(|from| from != state.settings.public_origin.as_str()) {
        return forbidden();
    }
    let mut parts = body.into_data_stream();
    let done = match desk.counters.requests.pass(&state, &headers, peer) {
        Ok(network) => receive(&state, &desk, &headers, network, &mut parts).await,
        Err(no) => Err(no),
    };
    spent(&mut parts, &done).await;
    let done = done.map(|()| {
        let message = text(&state, &desk, &headers, "contact-form-received");
        (StatusCode::ACCEPTED, Json(json!({ "status": "received", "message": message }))).into_response()
    });
    finish(&state, &desk, &headers, done)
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
        _slot = Some(desk.counters.uploads.enter(&network, state.clock.now()).ok_or(No::FilesBusy)?);
        let sent = contents(parts, ready.start, total).await?;
        files = ready.files.read(&sent)?;
    }
    let created = || {
        let now = state.clock.now();
        desk.counters.requests.count(network, now);
        desk.counters.uploads.count(&network, total, now);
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
    let Sent { email, message, locale, product, from, website: trap, challenge, solution, files, .. } = sent;
    let joined = joined(&json);
    let submission = Submission { email, message, locale, product, from, joined, trap, challenge, solution };
    let request = submission.admit(&desk.form.disposable, desk.key())?;
    let files = AnnouncedFiles::parse(files.into_iter().map(|Announced { name, size }| (name, size)).collect())?;
    if files.is_empty() && !start.is_empty() {
        return Err(No::Refused);
    }
    if !files.is_empty() && state.blobs.is_none() {
        return Err(failed("fichiers joints sans stockage"));
    }
    let at = state.clock.now();
    if !desk.counters.requests.has_room(network, at) {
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
