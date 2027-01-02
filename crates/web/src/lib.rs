//! Interface web. Squelette sécurisé (P0-T7) : santé du service, en-têtes de sécurité de SECURITY §5 sur toutes les réponses,
//! journal de chaque requête sans contenu ni donnée personnelle, CSRF, langue de l'interface (Fluent), htmx servi localement.

mod access_log;
mod add_passkey;
mod address;
mod admin_ai;
mod admin_ai_sandbox;
mod admin_ai_service;
mod admin_ai_topics;
mod admin_audit;
mod admin_audit_export;
mod admin_bot_rules;
mod admin_catalogue;
mod admin_emails;
mod admin_export;
mod admin_gaps;
mod admin_home;
mod admin_links;
mod admin_mailboxes;
mod admin_organisation;
mod admin_profiles;
mod admin_public;
mod admin_role_rights;
mod admin_routing;
mod admin_rules;
mod admin_sending;
mod admin_sessions;
mod admin_settings;
mod admin_settings_file;
mod admin_tags;
mod admin_tags_edit;
mod admin_team;
mod admin_team_invite;
mod admin_team_member;
mod admin_updates;
mod ai_draft;
mod ai_tag;
mod ai_text;
mod arrivals;
mod assets;
mod attachment;
mod audit_words;
mod bot_back;
mod bot_canvas;
mod bot_cards;
mod bot_changes;
mod bot_chart;
mod bot_choices;
mod bot_discarded;
mod bot_due;
mod bot_editor;
mod bot_entries;
mod bot_entry;
mod bot_events;
mod bot_export;
mod bot_faults;
mod bot_fields;
mod bot_figures;
mod bot_fix;
mod bot_flows;
mod bot_gesture;
mod bot_history;
mod bot_import;
mod bot_layers;
mod bot_lists;
mod bot_names;
mod bot_new;
mod bot_page;
mod bot_panel;
mod bot_plan;
mod bot_presence;
mod bot_preview;
mod bot_publish;
mod bot_redact;
mod bot_reports;
mod bot_site;
mod bot_subs;
mod bot_switch;
mod bot_take_back;
mod bot_todo;
mod bot_uncovered;
mod bot_who;
mod bulletin_reply;
mod bulletins_page;
pub mod client_ip;
mod clock;
mod contact_card;
pub mod contact_challenge;
mod contact_files;
mod contact_form;
mod contact_page;
mod conversation_page;
mod csrf;
mod done;
mod draft;
mod email_preview;
mod enrolment;
mod erase_person;
mod events;
mod export_person;
mod first_setup;
mod frame;
mod help_article;
mod help_center;
mod help_collections;
mod help_feedback;
mod help_history;
mod help_images;
mod help_info;
mod help_media;
mod help_moved;
mod help_preview;
mod help_public;
mod help_search;
mod help_shelf;
mod help_sitemap;
mod help_steps;
mod help_translate;
mod history;
mod hosting;
mod i18n;
mod inbox;
mod installable;
pub mod invitation;
mod late_counts;
pub mod login;
mod login_recovery;
mod logo;
mod mailbox_test;
mod merge_person;
mod message_action;
mod missing_page;
mod note;
mod os_rng;
mod parole;
mod response_edit;
mod response_images;
mod response_insert;
mod response_list;
mod response_manage;
mod responses_page;
mod search;
mod search_articles;
mod search_bulk;
pub use admin_ai_service::{AiService, TrialFailure, TryService};
pub use os_rng::{probe_token, secret_rng, tracking_token};
pub use parole::{HearVoice, ReadOrder, WriteTold};
mod passkeys;
pub mod pending;
mod preferences;
mod presence;
mod privacy_page;
pub mod rate_limit;
mod reauth;
pub mod recovery_code;
mod renew_codes;
mod reply;
mod reply_files;
mod reports;
pub mod session;
mod settings;
mod tag_proposals;
mod timeline;
mod tracking_page;
mod triage;
mod version;

use std::sync::Arc;

use askama::Template;
use axum::Router;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::header::{CACHE_CONTROL, SET_COOKIE};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::middleware::{from_fn, from_fn_with_state, map_response};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use domain::authz::Principal;
use domain::limits;
use domain::ports::{BlobStore, Clock, TaskHealth};
use domain::response::AllowedLinks;
use domain::service_settings::ServiceSettings;
use sqlx::{PgConnection, PgPool};
use store::bot::BotStoreError;
use store::bot_approval::SecondPersonPolicy;
use store::service_settings::Live;
use tower_http::limit::RequestBodyLimitLayer;
use webauthn_rs::prelude::{Url, Webauthn, WebauthnBuilder};

use crate::inbox::Nav;

pub use clock::SystemClock;
pub use contact_form::{ContactForm, ContactFormError, FormGround, PrivacyUrls};
pub use domain::public_site::HelpCenter;
pub use hosting::{Cluster, HostingError, Source};
pub use i18n::I18nError;
pub use settings::{BotSource, CsrfKey, IpHashKey, PublicOrigin, Settings, SettingsError};
pub use version::{Version, VersionError};

/// En-têtes posés sur **toutes** les réponses, valeurs exactes de SECURITY §5.
const SECURITY_HEADERS: [(&str, &str); 7] = [
    (
        "content-security-policy",
        "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-src 'self'; \
         object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'; upgrade-insecure-requests; \
         require-trusted-types-for 'script'; trusted-types htmx",
    ),
    ("strict-transport-security", "max-age=63072000; includeSubDomains; preload"),
    ("x-content-type-options", "nosniff"),
    ("referrer-policy", "strict-origin-when-cross-origin"),
    (
        "permissions-policy",
        "accelerometer=(), camera=(), geolocation=(), gyroscope=(), magnetometer=(), microphone=(), payment=(), usb=()",
    ),
    ("cross-origin-opener-policy", "same-origin"),
    ("cross-origin-resource-policy", "same-site"),
];

/// Ce que les tâches de fond et les écrans partagent : les changements de demandes, et les réglages en vigueur (P2-T8a ;
/// sans eux, ceux de `Settings`).
#[derive(Default)]
pub struct Shared {
    pub changes: store::realtime::Changes,
    pub service: Option<Live>,
}

#[derive(Clone)]
struct AppState {
    settings: Arc<Settings>,
    i18n: Arc<i18n::I18n>,
    pool: PgPool,
    clock: Arc<dyn Clock + Send + Sync>,
    tasks: Option<Arc<dyn TaskHealth + Send + Sync>>,
    webauthn: Arc<Webauthn>,
    pending: Arc<pending::Pending<store::invitations::TokenHash, enrolment::Enrolment>>,
    login: Arc<login::LoginContext>,
    adding: Arc<pending::Pending<domain::AgentId, webauthn_rs::prelude::PasskeyRegistration>>,
    /// Ré-authentifications en cours, rangées sous l'empreinte de la session qui les a demandées.
    reauth: Arc<pending::Pending<[u8; 32], reauth::ReauthState>>,
    /// Aperçus d'email demandés, en attente de leur iframe (P1-T19c2).
    previews: Arc<pending::Pending<email_preview::Key, String>>,
    /// Changements de demandes diffusés aux flux `/events` (P1-T8c), et ces flux comptés par agent.
    changes: store::realtime::Changes,
    /// Réglages en vigueur (P2-T8a) : délais, objectifs, annulation d'une réponse.
    service: Live,
    streams: Arc<events::Streams>,
    /// Compteurs des retards, un calcul pour tous les écrans qui l'attendent (P2-T56c).
    late: Arc<late_counts::Shared>,
    /// Stockage des pièces jointes (P1-T7c1) : sans lui, aucune copie n'est servie.
    blobs: Option<Arc<dyn BlobStore + Send + Sync>>,
    /// Un antivirus contrôle les pièces jointes (P1-T7c2) : sans lui, aucun original n'est servi.
    antivirus: Installed,
    /// Envois de fichiers joints en cours (P1-T7d1), au plus `REPLY_FILE_UPLOADS_MAX`.
    uploads: Arc<tokio::sync::Semaphore>,
    /// Export des données d'une personne en cours (P2-T8b6), au plus `CONTACT_EXPORT_SCREENS_AT_ONCE`.
    person_exports: Arc<tokio::sync::Semaphore>,
    list_exports: Arc<tokio::sync::Semaphore>,
    /// Export du journal d'audit en cours (P2-T24), au plus `AUDIT_EXPORTS_AT_ONCE` ; et ces exports, comptés par compte.
    audit_slot: Arc<tokio::sync::Semaphore>,
    /// Exports du bot en cours (P5-T3g), au plus `BOT_EXPORTS_AT_ONCE`.
    bot_exports: Arc<tokio::sync::Semaphore>,
    audit_exports: Arc<rate_limit::RateLimiter<domain::AgentId>>,
    /// Aperçus d'articles en cours (P4-T1f), au plus `ARTICLE_PREVIEWS_MAX`.
    kb_previews: Arc<tokio::sync::Semaphore>,
    /// Aperçus du bot en cours (P5-T5b), au plus `BOT_PREVIEWS_MAX`.
    bot_previews: Arc<tokio::sync::Semaphore>,
    /// Essais de boîtes mail en cours (P2-T38b), au plus `MAILBOX_TESTS_MAX`.
    mailbox_tests: Arc<tokio::sync::Semaphore>,
    /// Essais de chaque boîte, comptés.
    mailbox_tries: Arc<rate_limit::RateLimiter<domain::ids::MailboxId>>,
    /// Base lue au rôle `app_ro`, pour les chiffres de l'équipe (P2-T6b) ; sans elle, ils disent qu'ils ne sont pas servis.
    reports: Option<PgPool>,
    /// Exports CSV de ces chiffres, comptés par compte.
    exports: Arc<rate_limit::RateLimiter<domain::AgentId>>,
    /// Centre d'aide public (P4-T2a) : réglage, limites par IP, rendus gardés.
    help: Arc<help_media::Help>,
    /// Formulaire de contact public (P3-T1d) ; éteint, ses adresses répondent 404 (`AppState::desk`).
    door: Arc<contact_form::Door>,
    /// Bot public (P5-T4) ; sans lui, son adresse mène au formulaire.
    bot: Arc<bot_page::Door>,
    /// Quand la mise en ligne du bot demande l'accord d'une deuxième personne (P5-T6e).
    bot_second: SecondPersonPolicy,
    /// Copies complètes à écrire (P2-T13d), une à la fois ; sans elle, le service n'a pas de dossier où les mettre.
    copies: Option<tokio::sync::mpsc::Sender<store::full_copies::Order>>,
    /// Le modèle d'IA configuré (P6-T5b2) ; l'allumer reste un réglage.
    ai: Option<AiModel>,
    ai_service: Option<AiService>,
    ai_orders: Option<ReadOrder>,
    ai_told: Option<WriteTold>,
    voice: Option<HearVoice>,
    version: Version,
    /// Dossier des secrets du serveur, pour dire si le mot de passe d'une boîte y est (P2-T38c).
    mail_secrets: Option<Arc<std::path::Path>>,
    /// Installée dans un cluster (P2-T53d) : commandes et choix y sont autres.
    cluster: Option<Arc<Cluster>>,
    source: Arc<Source>,
}

impl AppState {
    /// Les liens permis dans les réponses et le bot (P2-T37c) : ceux de l'écran, sinon ceux du serveur.
    async fn links(&self, conn: &mut PgConnection) -> Result<AllowedLinks, BotStoreError> {
        store::links::in_force(conn, &self.settings.allowed_links).await
    }

    /// L'état du centre d'aide : celui de l'écran, sinon celui du serveur.
    fn help_center(&self) -> HelpCenter {
        let site = self.service.site();
        if site.unread { HelpCenter::Off } else { site.help.unwrap_or(self.help.server) }
    }

    /// Le bot que le public trouve : celui que le serveur impose, sinon celui de l'écran.
    fn bot(&self) -> Option<&bot_page::Source> {
        self.bot.source(&self.service.site())
    }

    /// Le formulaire de contact, s'il est ouvert. Sans accusés de réception, personne ne saurait que sa demande est arrivée :
    /// il est fermé.
    fn desk(&self) -> Option<Arc<contact_form::Desk>> {
        if self.can_open_form() { self.door.desk(&self.service.site()) } else { None }
    }

    fn can_open_form(&self) -> bool {
        self.door.can_open() && (self.service.ground().is_none() || self.service.outgoing().acks())
    }
}

/// Compte les fiches qui ne tiennent pas dans le sommaire du modèle d'IA configuré.
pub type LeftOut = Arc<dyn Fn(&[domain::source::Source]) -> usize + Send + Sync>;

/// Où tourne le modèle qui propose les réponses : l'écran et la politique de confidentialité le disent (P6-T11d). La traduction et le
/// résumé lisent un message : ils restent toujours chez nous (ADR 0026).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum AiPlace {
    /// Nos serveurs : celui de l'application, ou un serveur dédié de l'organisation.
    #[default]
    Ours,
    /// Un service extérieur, par son nom : il reçoit la fiche à choix fermés, jamais le message.
    Outside(String),
}

impl AiPlace {
    /// Le lieu en vigueur : le service choisi à l'écran (P6-T12b), sinon celui du modèle configuré, sinon nos serveurs, où rien ne part.
    async fn now(ai: Option<&AiModel>, conn: &mut sqlx::PgConnection) -> Result<Self, store::conversation::RepoError> {
        Ok(match (ai, store::ai_service::writer(conn).await?) {
            (None, _) => Self::Ours,
            (Some(_), Some(address)) => Self::Outside(admin_ai_service::name(&address)),
            (Some(model), None) => model.place.clone(),
        })
    }

    /// La phrase `key`, ou `key-outside` avec le nom du service.
    fn say(&self, tr: &i18n::Tr<'_>, key: &str) -> String {
        match self {
            Self::Ours => tr.msg(key),
            // Isolé (FSI, PDI) : un nom latin garde sa ponctuation à sa place dans une phrase arabe.
            Self::Outside(name) => {
                tr.with(&format!("{key}-outside"), format!("\u{2068}{}\u{2069}", domain::inbox::neutralize_bidi(name)))
            }
        }
    }
}

/// Le modèle des réponses proposées.
#[derive(Clone)]
pub struct AiModel {
    pub left_out: LeftOut,
    pub place: AiPlace,
}

impl AiModel {
    pub fn new(place: AiPlace, left_out: impl Fn(&[domain::source::Source]) -> usize + Send + Sync + 'static) -> Self {
        Self { left_out: Arc::new(left_out), place }
    }
}

/// Un service facultatif de la pile, présent ou non.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Installed {
    Yes,
    #[default]
    No,
}

/// Ce que l'application sert en plus ; par défaut, rien de tout cela.
#[derive(Default)]
pub struct Options {
    /// Copies reconstruites des pièces jointes (P1-T7c1).
    pub blobs: Option<Arc<dyn BlobStore + Send + Sync>>,
    /// Antivirus des pièces jointes (P1-T7c2), absent sauf réglage.
    pub antivirus: Installed,
    /// Base lue au rôle `app_ro`, pour les chiffres de l'équipe (P2-T6b).
    pub reports: Option<PgPool>,
    /// Centre d'aide public (P4-T2a), éteint sauf réglage.
    pub help: HelpCenter,
    /// Formulaire de contact public (P3-T1d), éteint sauf réglage.
    pub contact_form: Option<ContactForm>,
    /// Ce qu'il faut pour l'ouvrir à l'écran (P2-T37a) ; absent, celui de `contact_form`.
    pub form_ground: Option<FormGround>,
    /// Bot public (P5-T4), éteint sauf réglage ; il n'est servi qu'avec le formulaire.
    /// `None` : l'écran « Site public » décide, éteint au départ (P2-T37d).
    pub bot: Option<BotSource>,
    /// Accord d'une deuxième personne avant de mettre le bot en ligne (P5-T6e) ; jamais sauf réglage (P5-T17c).
    pub bot_second: SecondPersonPolicy,
    /// File de la tâche qui écrit les copies complètes (P2-T13d).
    pub copies: Option<tokio::sync::mpsc::Sender<store::full_copies::Order>>,
    /// Le modèle d'IA configuré (P6-T5b2) ; l'allumer reste un réglage.
    pub ai: Option<AiModel>,
    /// Enregistrer un service d'IA extérieur, et l'essayer (P6-T11e2).
    pub ai_service: Option<AiService>,
    /// Phrases de « Demander » que le modèle lit (P1-T25b) ; l'IA éteinte, il ne lit rien.
    pub ai_orders: Option<ReadOrder>,
    /// Écrit une réponse dictée dans « Demander » (P1-T25c) ; même modèle, même budget.
    pub ai_told: Option<WriteTold>,
    /// Met par écrit un ordre dit à voix haute (P1-T25d) ; son modèle est à part, l'IA éteinte il n'écoute rien.
    pub voice: Option<HearVoice>,
    /// Version en service (P2-T51).
    pub version: Version,
    /// Dossier des secrets du serveur (P2-T38c) ; sans lui, aucune boîte n'entre en service depuis l'écran.
    pub mail_secrets: Option<std::path::PathBuf>,
    /// Le cluster où l'application est installée (P2-T53d) ; absent : une simple machine.
    pub cluster: Option<Cluster>,
    /// Le dépôt d'où viennent les versions (P2-T53e).
    pub source: Source,
}

#[derive(Debug, thiserror::Error)]
pub enum RouterError {
    #[error(transparent)]
    I18n(#[from] I18nError),
    #[error("configuration WebAuthn refusée pour cette origine publique")]
    Webauthn,
    #[error("csrf_key_previous doit différer de csrf_key")]
    CsrfKeyReused,
    #[error("clé des défis du formulaire de contact refusée")]
    ContactForm,
    #[error("bot d'exemple illisible")]
    ExampleBot,
}

/// Partie WebAuthn (ADR 0008) : l'identifiant de la partie de confiance est le nom d'hôte de l'origine publique. Le nom
/// affiché est remplacé par celui de l'organisation à chaque enrôlement.
fn webauthn(origin: &PublicOrigin) -> Result<(Webauthn, String), RouterError> {
    let url = Url::parse(origin.as_str()).map_err(|_| RouterError::Webauthn)?;
    let rp_id = url.host_str().ok_or(RouterError::Webauthn)?.to_owned();
    let builder = WebauthnBuilder::new(&rp_id, &url).map_err(|_| RouterError::Webauthn)?;
    let webauthn = builder.rp_name("Waqf Support").build().map_err(|_| RouterError::Webauthn)?;
    Ok((webauthn, rp_id))
}

/// L'application web seule, sans tâche de fond à surveiller (tests, outils) : la sonde `/tasksz` n'a rien à signaler.
/// Les flux `/events` restent muets : rien ne leur diffuse de changement.
pub fn router(settings: Settings, pool: PgPool, clock: Arc<dyn Clock + Send + Sync>) -> Result<Router, RouterError> {
    build(settings, pool, clock, None, Shared::default(), Options::default())
}

/// L'application web seule, avec la base lue au rôle `app_ro` (tests des chiffres de l'équipe, P2-T6b).
pub fn router_with_reports(
    settings: Settings,
    pool: PgPool,
    clock: Arc<dyn Clock + Send + Sync>,
    reports: PgPool,
) -> Result<Router, RouterError> {
    let options = Options { reports: Some(reports), ..Options::default() };
    build(settings, pool, clock, None, Shared::default(), options)
}

/// L'application web seule, avec ces options (tests).
pub fn router_with_options(
    settings: Settings,
    pool: PgPool,
    clock: Arc<dyn Clock + Send + Sync>,
    options: Options,
) -> Result<Router, RouterError> {
    build(settings, pool, clock, None, Shared::default(), options)
}

/// L'application web seule, avec le stockage des pièces jointes (tests de P1-T7c1).
pub fn router_with_blobs(
    settings: Settings,
    pool: PgPool,
    clock: Arc<dyn Clock + Send + Sync>,
    blobs: Option<Arc<dyn BlobStore + Send + Sync>>,
) -> Result<Router, RouterError> {
    build(settings, pool, clock, None, Shared::default(), Options { blobs, ..Options::default() })
}

/// L'application web seule, avec le centre d'aide public dans l'état donné (tests de P4-T2a).
pub fn router_with_help(
    settings: Settings,
    pool: PgPool,
    clock: Arc<dyn Clock + Send + Sync>,
    help: HelpCenter,
) -> Result<Router, RouterError> {
    build(settings, pool, clock, None, Shared::default(), Options { help, ..Options::default() })
}

/// L'application web seule, avec la file des copies complètes (tests de P2-T13d).
pub fn router_with_copies(
    settings: Settings,
    pool: PgPool,
    clock: Arc<dyn Clock + Send + Sync>,
    copies: tokio::sync::mpsc::Sender<store::full_copies::Order>,
) -> Result<Router, RouterError> {
    build(settings, pool, clock, None, Shared::default(), Options { copies: Some(copies), ..Options::default() })
}

/// L'application web seule, avec le formulaire de contact allumé (tests de P3-T1d).
pub fn router_with_contact_form(
    settings: Settings,
    pool: PgPool,
    clock: Arc<dyn Clock + Send + Sync>,
    contact_form: ContactForm,
) -> Result<Router, RouterError> {
    let options = Options { contact_form: Some(contact_form), ..Options::default() };
    build(settings, pool, clock, None, Shared::default(), options)
}

/// L'application web seule, avec le formulaire de contact et le bot public (tests de P5-T4).
pub fn router_with_bot(
    settings: Settings,
    pool: PgPool,
    clock: Arc<dyn Clock + Send + Sync>,
    contact_form: Option<ContactForm>,
    (bot, reports): (BotSource, Option<PgPool>),
) -> Result<Router, RouterError> {
    let options = Options { contact_form, bot: Some(bot), reports, ..Options::default() };
    build(settings, pool, clock, None, Shared::default(), options)
}

/// L'application web seule, avec ce réglage de la deuxième personne et la base lue au rôle `app_ro` (tests de P5-T6).
pub fn router_with_second_person(
    settings: Settings,
    pool: PgPool,
    clock: Arc<dyn Clock + Send + Sync>,
    bot_second: SecondPersonPolicy,
    reports: Option<PgPool>,
) -> Result<Router, RouterError> {
    build(settings, pool, clock, None, Shared::default(), Options { bot_second, reports, ..Options::default() })
}

/// L'application web seule, dont les flux `/events` reçoivent ce qui est publié dans `changes` (tests du temps réel).
pub fn router_with_changes(
    settings: Settings,
    pool: PgPool,
    clock: Arc<dyn Clock + Send + Sync>,
    changes: store::realtime::Changes,
) -> Result<Router, RouterError> {
    build(settings, pool, clock, None, Shared { changes, service: None }, Options::default())
}

/// L'application web et la santé des tâches de fond du processus, lue par la sonde interne `/tasksz` (P1-T18b) ;
/// `shared.changes` est alimenté par le relais de la base (`store::realtime::relay`, P1-T8c).
pub fn router_with_tasks(
    settings: Settings,
    pool: PgPool,
    clock: Arc<dyn Clock + Send + Sync>,
    tasks: Arc<dyn TaskHealth + Send + Sync>,
    shared: Shared,
    options: Options,
) -> Result<Router, RouterError> {
    build(settings, pool, clock, Some(tasks), shared, options)
}

/// Construit l'application web complète. Échoue si une traduction est illisible ou si l'origine ne convient pas à WebAuthn.
fn build(
    settings: Settings,
    pool: PgPool,
    clock: Arc<dyn Clock + Send + Sync>,
    tasks: Option<Arc<dyn TaskHealth + Send + Sync>>,
    shared: Shared,
    options: Options,
) -> Result<Router, RouterError> {
    if settings.csrf_key_previous.as_ref().is_some_and(|previous| previous.as_bytes() == settings.csrf_key.as_bytes()) {
        return Err(RouterError::CsrfKeyReused);
    }
    let (webauthn, rp_id) = webauthn(&settings.public_origin)?;
    let login = Arc::new(login::LoginContext::new(&settings.ip_hash_key, rp_id).ok_or(RouterError::Webauthn)?);
    let service = shared.service.unwrap_or_else(|| {
        Live::new(ServiceSettings { sla: settings.sla, cancel: settings.reply_cancel, ..ServiceSettings::default() })
    });
    let door = contact_form::Door::new(options.contact_form, options.form_ground, &settings);
    let door = Arc::new(door.ok_or(RouterError::ContactForm)?);
    let bot = Arc::new(bot_page::Door::new(options.bot, options.reports.is_some()).ok_or(RouterError::ExampleBot)?);
    let state = AppState {
        settings: Arc::new(settings),
        i18n: Arc::new(i18n::I18n::load()?.named_by(service.clone())),
        pool,
        clock,
        tasks,
        webauthn: Arc::new(webauthn),
        pending: Arc::new(pending::Pending::new(limits::ENROLMENT_VALIDITY, limits::ENROLMENT_PENDING_MAX)),
        login,
        adding: Arc::new(pending::Pending::new(limits::ENROLMENT_VALIDITY, limits::ENROLMENT_PENDING_MAX)),
        reauth: Arc::new(pending::Pending::new(limits::LOGIN_CHALLENGE_VALIDITY, limits::LOGIN_PENDING_MAX)),
        previews: Arc::new(pending::Pending::new(limits::PREVIEW_VALIDITY, limits::PREVIEW_PENDING_MAX)),
        changes: shared.changes,
        service,
        streams: Arc::new(events::Streams::default()),
        late: Arc::default(),
        blobs: options.blobs,
        antivirus: options.antivirus,
        uploads: Arc::new(tokio::sync::Semaphore::new(limits::REPLY_FILE_UPLOADS_MAX)),
        person_exports: Arc::new(tokio::sync::Semaphore::new(limits::CONTACT_EXPORT_SCREENS_AT_ONCE)),
        list_exports: Arc::new(tokio::sync::Semaphore::new(limits::BOT_LIST_EXPORTS_AT_ONCE)),
        audit_slot: Arc::new(tokio::sync::Semaphore::new(limits::AUDIT_EXPORTS_AT_ONCE)),
        bot_exports: Arc::new(tokio::sync::Semaphore::new(limits::BOT_EXPORTS_AT_ONCE)),
        audit_exports: Arc::new(rate_limit::RateLimiter::audit_export()),
        reports: options.reports,
        help: Arc::new(help_media::Help::new(options.help)),
        door,
        bot,
        bot_second: options.bot_second,
        ai: options.ai,
        ai_service: options.ai_service,
        ai_orders: options.ai_orders,
        ai_told: options.ai_told,
        voice: options.voice,
        version: options.version,
        mail_secrets: options.mail_secrets.map(Arc::from),
        cluster: options.cluster.map(Arc::new),
        source: Arc::new(options.source),
        copies: options.copies,
        kb_previews: Arc::new(tokio::sync::Semaphore::new(limits::ARTICLE_PREVIEWS_MAX)),
        bot_previews: Arc::new(tokio::sync::Semaphore::new(limits::BOT_PREVIEWS_MAX)),
        mailbox_tests: Arc::new(tokio::sync::Semaphore::new(limits::MAILBOX_TESTS_MAX)),
        mailbox_tries: Arc::new(rate_limit::RateLimiter::mailbox_tests()),
        exports: Arc::new(rate_limit::RateLimiter::report_export()),
    };
    let moved = from_fn_with_state(state.clone(), help_moved::or_moved);
    Ok(Router::new()
        .route("/", get(index))
        .route("/events", get(events::stream))
        .route("/arrivals", get(arrivals::recent))
        .route("/ping", post(ping))
        .route("/invitation/{token}", get(enrolment::page))
        .route(
            "/invitation/{token}/options",
            post(enrolment::options).layer(DefaultBodyLimit::max(limits::AUTH_BODY_MAX_BYTES)),
        )
        .route(
            "/invitation/{token}/passkey",
            post(enrolment::passkey).layer(DefaultBodyLimit::max(limits::AUTH_BODY_MAX_BYTES)),
        )
        .route("/login", get(login::page))
        .route("/login/options", post(login::options).layer(DefaultBodyLimit::max(limits::AUTH_BODY_MAX_BYTES)))
        .route("/login/finish", post(login::finish).layer(DefaultBodyLimit::max(limits::AUTH_BODY_MAX_BYTES)))
        .route(
            "/login/recovery",
            post(login_recovery::recover).layer(DefaultBodyLimit::max(limits::AUTH_BODY_MAX_BYTES)),
        )
        .route("/logout", post(session::logout))
        .route("/sessions/others", post(session::logout_others))
        .route(
            "/preferences/language",
            post(preferences::language).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)),
        )
        .route(
            "/preferences/availability",
            post(preferences::availability).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)),
        )
        .route(
            "/preferences/notices",
            post(preferences::notices).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)),
        )
        .route(
            "/preferences/schedule",
            post(preferences::schedule).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)),
        )
        .route("/passkeys/new", get(add_passkey::page))
        .route(
            "/passkeys/new/options",
            post(add_passkey::options).layer(DefaultBodyLimit::max(limits::AUTH_BODY_MAX_BYTES)),
        )
        .route(
            "/passkeys/new/passkey",
            post(add_passkey::passkey).layer(DefaultBodyLimit::max(limits::AUTH_BODY_MAX_BYTES)),
        )
        .route("/reauth/options", post(reauth::options).layer(DefaultBodyLimit::max(limits::AUTH_BODY_MAX_BYTES)))
        .route("/reauth", post(reauth::finish).layer(DefaultBodyLimit::max(limits::AUTH_BODY_MAX_BYTES)))
        .route("/inbox", get(inbox::page))
        .route("/search", get(search::page))
        .route("/search/bulk", post(search_bulk::post).layer(DefaultBodyLimit::max(limits::BULK_FORM_MAX_BYTES)))
        .route("/parole", post(parole::understand).layer(DefaultBodyLimit::max(limits::PAROLE_FORM_MAX_BYTES)))
        .route("/parole/ia", post(parole::read_by_model).layer(DefaultBodyLimit::max(limits::PAROLE_FORM_MAX_BYTES)))
        .route("/parole/voix", post(parole::hear).layer(DefaultBodyLimit::max(limits::VOICE_CLIP_MAX_BYTES)))
        .route("/parole/ecrire", post(parole::write_told).layer(DefaultBodyLimit::max(limits::PAROLE_FORM_MAX_BYTES)))
        .route("/c/{number}", get(conversation_page::page))
        .route("/c/{number}/history", get(history::page))
        .route(
            "/c/{number}/erase",
            post(erase_person::erase).layer(DefaultBodyLimit::max(limits::AUTH_BODY_MAX_BYTES)).get(erase_person::page),
        )
        .route(
            "/c/{number}/export",
            post(export_person::export)
                .layer(DefaultBodyLimit::max(limits::AUTH_BODY_MAX_BYTES))
                .get(export_person::page),
        )
        .route(
            "/c/{number}/contact",
            post(contact_card::save)
                .layer(DefaultBodyLimit::max(limits::CONTACT_CARD_FORM_MAX_BYTES))
                .get(contact_card::page),
        )
        .route(
            "/c/{number}/merge",
            post(merge_person::post)
                .layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES))
                .get(merge_person::page),
        )
        .route("/c/{number}/reply", post(reply::post).layer(DefaultBodyLimit::max(limits::REPLY_FORM_MAX_BYTES)))
        .route("/c/{number}/draft", post(draft::save).layer(DefaultBodyLimit::max(limits::REPLY_FORM_MAX_BYTES)))
        .route(
            "/c/{number}/m/{message}/translate",
            post(ai_text::translate).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)),
        )
        .route(
            "/c/{number}/summary",
            post(ai_text::summarize).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)),
        )
        .route(
            "/c/{number}/translate",
            post(ai_text::translate_reply).layer(DefaultBodyLimit::max(limits::REPLY_FORM_MAX_BYTES)),
        )
        .route("/c/{number}/ai-draft", post(ai_draft::ask).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)))
        .route("/c/{number}/files", get(reply_files::list))
        // Le bouton « Retirer » est dans le formulaire de réponse : htmx envoie aussi son texte, jamais lu (corps borné
        // à `HTTP_BODY_MAX_BYTES` par la couche commune).
        .route("/c/{number}/files/{id}/remove", post(reply_files::remove))
        .route(
            "/c/{number}/resend",
            post(message_action::resend).layer(DefaultBodyLimit::max(limits::RESEND_FORM_MAX_BYTES)),
        )
        .route(
            "/c/{number}/cancel",
            post(message_action::cancel).layer(DefaultBodyLimit::max(limits::RESEND_FORM_MAX_BYTES)),
        )
        .route("/c/{number}/note", post(note::post).layer(DefaultBodyLimit::max(limits::NOTE_FORM_MAX_BYTES)))
        .route("/c/{number}/assign", post(triage::assign).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)))
        .route(
            "/c/{number}/address/retry",
            post(address::retry).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)),
        )
        .route(
            "/c/{number}/status",
            post(triage::set_status).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)),
        )
        .route(
            "/c/{number}/priority",
            post(triage::set_priority).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)),
        )
        .route(
            "/c/{number}/language",
            post(triage::set_language).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)),
        )
        .route(
            "/c/{number}/product",
            post(triage::set_product).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)),
        )
        .route("/c/{number}/theme", post(triage::set_theme).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)))
        .route("/c/{number}/tag", post(triage::tag).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)))
        .route(
            "/c/{number}/tag/dismiss",
            post(ai_tag::dismiss).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)),
        )
        .route("/c/{number}/untag", post(triage::untag).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)))
        .route("/c/{number}/presence", post(presence::beat).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)))
        .route("/c/{number}/previous", get(conversation_page::previous::exchange))
        .route("/c/{number}/m/{message}/html", get(frame::html))
        .route("/c/{number}/a/{id}", get(attachment::copy))
        .route("/c/{number}/a/{id}/thumb", get(attachment::preview))
        .route("/c/{number}/a/{id}/original", get(attachment::original))
        .route(
            "/c/{number}/preview",
            get(email_preview::frame)
                .post(email_preview::post)
                .layer(DefaultBodyLimit::max(limits::REPLY_FORM_MAX_BYTES)),
        )
        .route("/reports", get(reports::page))
        .route("/reports/csv", get(reports::export))
        .route("/admin/audit", get(admin_audit::page))
        .route(
            "/admin/audit/export",
            post(admin_audit_export::export)
                .layer(DefaultBodyLimit::max(limits::AUTH_BODY_MAX_BYTES))
                .get(admin_audit_export::page),
        )
        .route("/admin/emails", get(admin_emails::page))
        .route("/admin/gaps", get(admin_gaps::page))
        .route(
            "/admin/export",
            post(admin_export::start).layer(DefaultBodyLimit::max(limits::AUTH_BODY_MAX_BYTES)).get(admin_export::page),
        )
        .route(
            "/admin/export/remove",
            post(admin_export::remove).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)),
        )
        .route("/admin/team", get(admin_team::page))
        .route(
            "/admin/team/invite/revoke",
            post(admin_team_invite::revoke).layer(DefaultBodyLimit::max(limits::TEAM_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/team/invite",
            get(admin_team_invite::page)
                .post(admin_team_invite::invite)
                .layer(DefaultBodyLimit::max(limits::TEAM_FORM_MAX_BYTES)),
        )
        .route("/admin/team/{id}", get(admin_team_member::page))
        .route(
            "/admin/team/{id}/role",
            post(admin_team_member::set_role).layer(DefaultBodyLimit::max(limits::TEAM_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/team/{id}/access",
            post(admin_team_member::set_access).layer(DefaultBodyLimit::max(limits::TEAM_FORM_MAX_BYTES)),
        )
        .route("/admin/team/{id}/sessions", post(admin_team_member::close_sessions))
        .route(
            "/admin/team/{id}/extras",
            post(admin_team_member::set_extras).layer(DefaultBodyLimit::max(limits::TEAM_FORM_MAX_BYTES)),
        )
        .route(
            "/responses",
            get(responses_page::page)
                .post(responses_page::create)
                .layer(DefaultBodyLimit::max(limits::RESPONSE_FORM_MAX_BYTES)),
        )
        .route(
            "/responses/settings",
            post(responses_page::settings).layer(DefaultBodyLimit::max(limits::RESPONSE_FORM_MAX_BYTES)),
        )
        .route("/responses/new", get(responses_page::new))
        .route("/c/{number}/responses", get(response_insert::list))
        .route("/c/{number}/responses/{id}", get(response_insert::insert))
        .route(
            "/c/{number}/responses/{id}/inserted",
            post(response_insert::inserted).layer(DefaultBodyLimit::max(limits::RESPONSE_INSERTED_FORM_MAX_BYTES)),
        )
        .route("/c/{number}/responses/{id}/images/{image}", post(response_images::join))
        .route("/responses/{id}", get(response_edit::page))
        .route("/responses/{id}/images/{image}", get(response_images::show))
        .route(
            "/responses/{id}/revise",
            post(response_edit::revise).layer(DefaultBodyLimit::max(limits::RESPONSE_FORM_MAX_BYTES)),
        )
        .route(
            "/responses/{id}/origin",
            post(response_edit::origin).layer(DefaultBodyLimit::max(limits::RESPONSE_FORM_MAX_BYTES)),
        )
        .route(
            "/responses/{id}/passage",
            post(response_edit::passage).layer(DefaultBodyLimit::max(limits::RESPONSE_FORM_MAX_BYTES)),
        )
        .route(
            "/responses/{id}/manage",
            post(response_manage::manage).layer(DefaultBodyLimit::max(limits::RESPONSE_FORM_MAX_BYTES)),
        )
        .route(
            "/bot",
            get(bot_editor::page).post(bot_gesture::gesture).layer(DefaultBodyLimit::max(limits::BOT_EDIT_MAX_BYTES)),
        )
        .route("/bot/presence", post(bot_presence::beat).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)))
        .route("/bot/flows", get(bot_flows::page))
        .route(
            "/bot/flows/{gesture}",
            post(bot_flows::gesture).layer(DefaultBodyLimit::max(limits::BOT_FLOW_FORM_MAX_BYTES)),
        )
        .route(
            "/bot/lists",
            get(bot_lists::page).post(bot_lists::create).layer(DefaultBodyLimit::max(limits::TAG_FORM_MAX_BYTES)),
        )
        .route("/bot/lists/export", get(bot_lists::export_page).post(bot_lists::export))
        .route(
            "/bot/lists/{id}/{gesture}",
            post(bot_lists::gesture).layer(DefaultBodyLimit::max(limits::TAG_FORM_MAX_BYTES)),
        )
        .route("/bot/lists/entries/{id}", get(bot_entries::page))
        .route(
            "/bot/lists/entries/{id}/{gesture}",
            post(bot_entries::gesture).layer(DefaultBodyLimit::max(limits::NOTE_FORM_MAX_BYTES)),
        )
        .route("/bot/preview", get(bot_preview::page))
        .route("/bot/site", get(bot_site::page))
        .route("/bot/choices", get(bot_choices::page))
        .route("/bot/figures", get(bot_figures::page))
        .route("/bot/figures/csv", get(bot_figures::export))
        .route("/bot/uncovered", get(bot_uncovered::page))
        .route("/bot/history", get(bot_history::list))
        .route("/bot/history/{number}", get(bot_history::version))
        .route("/bot/history/{number}/back", get(bot_back::page))
        .route("/bot/history/{number}/export", get(bot_export::version))
        .route("/bot/history/{number}/redact", get(bot_redact::page))
        .route(
            "/bot/export",
            get(bot_export::pending)
                .post(bot_export::export)
                .layer(DefaultBodyLimit::max(limits::BOT_GESTURE_MAX_BYTES)),
        )
        .route("/bot/redact", post(bot_redact::redact).layer(DefaultBodyLimit::max(limits::BOT_GESTURE_MAX_BYTES)))
        .route("/bot/stop", post(bot_switch::stop).layer(DefaultBodyLimit::max(limits::BOT_GESTURE_MAX_BYTES)))
        .route(
            "/bot/resume",
            get(bot_switch::page).post(bot_switch::resume).layer(DefaultBodyLimit::max(limits::BOT_GESTURE_MAX_BYTES)),
        )
        .route(
            "/bot/report",
            get(bot_reports::form)
                .post(bot_reports::send)
                .layer(DefaultBodyLimit::max(limits::BOT_REPORT_FORM_MAX_BYTES)),
        )
        .route("/bot/review", get(bot_publish::page))
        .route("/bot/publish", post(bot_publish::publish).layer(DefaultBodyLimit::max(limits::BOT_PUBLISH_MAX_BYTES)))
        .route(
            "/bot/changes/{part}",
            post(bot_take_back::take).layer(DefaultBodyLimit::max(limits::BOT_GESTURE_MAX_BYTES)),
        )
        .route("/bot/fix/{element}", get(bot_fix::page))
        .route("/bot/fix", post(bot_fix::put).layer(DefaultBodyLimit::max(limits::BOT_PUBLISH_MAX_BYTES)))
        .route("/bot/confirm", post(bot_discarded::confirm).layer(DefaultBodyLimit::max(limits::BOT_GESTURE_MAX_BYTES)))
        .route(
            "/bot/discarded/{id}",
            get(bot_discarded::page)
                .post(bot_discarded::undo)
                .layer(DefaultBodyLimit::max(limits::BOT_GESTURE_MAX_BYTES)),
        )
        .route("/bot/rollback", post(bot_back::rollback).layer(DefaultBodyLimit::max(limits::BOT_PUBLISH_MAX_BYTES)))
        .route("/bot/approve", post(bot_publish::approve).layer(DefaultBodyLimit::max(limits::BOT_GESTURE_MAX_BYTES)))
        .route("/bot/todo", get(bot_todo::todo))
        .route("/bot/todo/review", post(bot_todo::reviewed).layer(DefaultBodyLimit::max(limits::BOT_GESTURE_MAX_BYTES)))
        .route(
            "/bot/reports/{id}",
            post(bot_todo::settle).layer(DefaultBodyLimit::max(limits::BOT_REPORT_FORM_MAX_BYTES)),
        )
        .route("/kb", get(help_center::page))
        .route(
            "/kb/bulletins",
            get(bulletins_page::page)
                .post(bulletins_page::create)
                .layer(DefaultBodyLimit::max(limits::BULLETIN_FORM_MAX_BYTES)),
        )
        .route(
            "/kb/bulletins/{id}",
            get(bulletins_page::one)
                .post(bulletins_page::correct)
                .layer(DefaultBodyLimit::max(limits::BULLETIN_FORM_MAX_BYTES)),
        )
        .route(
            "/kb/bulletins/{id}/reply",
            get(bulletin_reply::page)
                .post(bulletin_reply::post)
                .layer(DefaultBodyLimit::max(limits::BULLETIN_REPLY_FORM_MAX_BYTES)),
        )
        .route(
            "/kb/bulletins/{id}/{step}",
            post(bulletins_page::step).layer(DefaultBodyLimit::max(limits::COLLECTION_FORM_MAX_BYTES)),
        )
        .route(
            "/kb/new",
            get(help_article::new)
                .post(help_article::create)
                .layer(DefaultBodyLimit::max(limits::ARTICLE_FORM_MAX_BYTES)),
        )
        .route(
            "/kb/collections",
            get(help_collections::page)
                .post(help_collections::create)
                .layer(DefaultBodyLimit::max(limits::COLLECTION_FORM_MAX_BYTES)),
        )
        .route(
            "/kb/collections/{id}/titles",
            post(help_collections::rename).layer(DefaultBodyLimit::max(limits::COLLECTION_TITLES_FORM_MAX_BYTES)),
        )
        .route(
            "/kb/collections/{id}/move/{way}",
            post(help_collections::shift).layer(DefaultBodyLimit::max(limits::COLLECTION_FORM_MAX_BYTES)),
        )
        .route("/kb/{id}/history", get(help_history::list))
        .route("/kb/{id}/history/{number}", get(help_history::compare))
        .route("/kb/images/{id}", get(help_images::progress))
        .route("/kb/preview", post(help_preview::preview).layer(DefaultBodyLimit::max(limits::ARTICLE_FORM_MAX_BYTES)))
        .route(
            "/kb/{id}",
            get(help_article::page)
                .post(help_article::revise)
                .layer(DefaultBodyLimit::max(limits::ARTICLE_FORM_MAX_BYTES)),
        )
        .route(
            "/kb/{id}/info",
            post(help_info::describe).layer(DefaultBodyLimit::max(limits::ARTICLE_INFO_FORM_MAX_BYTES)),
        )
        .route(
            "/kb/{id}/place",
            post(help_info::relocate).layer(DefaultBodyLimit::max(limits::ARTICLE_INFO_FORM_MAX_BYTES)),
        )
        .route(
            "/kb/{id}/translate",
            get(help_translate::new)
                .post(help_translate::create)
                .layer(DefaultBodyLimit::max(limits::ARTICLE_FORM_MAX_BYTES)),
        )
        .route(
            "/kb/{id}/step/{step}",
            post(help_steps::step).layer(DefaultBodyLimit::max(limits::ARTICLE_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/tags",
            get(admin_tags::page).post(admin_tags::create).layer(DefaultBodyLimit::max(limits::TAG_FORM_MAX_BYTES)),
        )
        .route(
            "/tags/propose",
            get(tag_proposals::page)
                .post(tag_proposals::propose)
                .layer(DefaultBodyLimit::max(limits::TAG_FORM_MAX_BYTES)),
        )
        .route(
            "/tags/propose/{id}/withdraw",
            post(tag_proposals::withdraw).layer(DefaultBodyLimit::max(limits::TAG_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/tags/proposals/{id}/accept",
            post(tag_proposals::accept).layer(DefaultBodyLimit::max(limits::TAG_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/tags/proposals/{id}/refuse",
            post(tag_proposals::refuse).layer(DefaultBodyLimit::max(limits::TAG_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/tags/{id}",
            get(admin_tags_edit::page)
                .post(admin_tags_edit::save)
                .layer(DefaultBodyLimit::max(limits::TAG_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/tags/{id}/merge",
            post(admin_tags_edit::merge).layer(DefaultBodyLimit::max(limits::TAG_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/tags/{id}/archive",
            post(admin_tags::archive).layer(DefaultBodyLimit::max(limits::TAG_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/tags/{id}/restore",
            post(admin_tags::restore).layer(DefaultBodyLimit::max(limits::TAG_FORM_MAX_BYTES)),
        )
        .route("/admin", get(admin_home::page))
        .route(
            "/admin/settings",
            get(admin_settings::page)
                .post(admin_settings::save)
                .layer(DefaultBodyLimit::max(limits::SETTINGS_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/catalogue",
            get(admin_catalogue::page)
                .post(admin_catalogue::add)
                .layer(DefaultBodyLimit::max(limits::TAG_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/catalogue/{id}",
            post(admin_catalogue::save).layer(DefaultBodyLimit::max(limits::TAG_FORM_MAX_BYTES)),
        )
        .route("/admin/catalogue/{id}/retire", post(admin_catalogue::retire))
        .route("/admin/catalogue/{id}/restore", post(admin_catalogue::restore))
        .route(
            "/admin/organisation",
            get(admin_organisation::page)
                .post(admin_organisation::save)
                .layer(DefaultBodyLimit::max(limits::ORGANISATION_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/organisation/tool-name",
            post(admin_organisation::save_name).layer(DefaultBodyLimit::max(limits::TOOL_NAME_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/organisation/accent",
            post(admin_organisation::save_accent_colour).layer(DefaultBodyLimit::max(limits::TOOL_NAME_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/organisation/logo",
            post(logo::save).layer(DefaultBodyLimit::max(limits::TOOL_NAME_FORM_MAX_BYTES)),
        )
        .route("/admin/organisation/logo/{id}", get(logo::candidate))
        .route(
            "/admin/organisation/languages",
            post(admin_organisation::save_spoken).layer(DefaultBodyLimit::max(limits::TOOL_NAME_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/organisation/time-zone",
            post(admin_organisation::save_zone).layer(DefaultBodyLimit::max(limits::TOOL_NAME_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/organisation/team-hours",
            post(admin_organisation::save_hours).layer(DefaultBodyLimit::max(limits::SETTINGS_FORM_MAX_BYTES)),
        )
        .route("/admin/public", get(admin_public::page))
        .route("/admin/public/help", post(admin_public::save_help))
        .route("/admin/public/bot", post(admin_public::save_bot))
        .route(
            "/admin/public/form",
            post(admin_public::save_form).layer(DefaultBodyLimit::max(limits::PUBLIC_FORM_MAX_BYTES)),
        )
        .route("/admin/ai", get(admin_ai::page))
        .route(
            "/admin/ai/confirm",
            get(admin_ai::confirm).post(admin_ai::save).layer(DefaultBodyLimit::max(limits::SETTINGS_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/ai/service/confirm",
            get(admin_ai_service::confirm)
                .post(admin_ai_service::save)
                .layer(DefaultBodyLimit::max(limits::AI_SERVICE_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/ai/sandbox",
            get(admin_ai_sandbox::page)
                .post(admin_ai_sandbox::ask)
                .layer(DefaultBodyLimit::max(limits::AI_SANDBOX_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/ai/topics",
            get(admin_ai_topics::page)
                .post(admin_ai_topics::save)
                .layer(DefaultBodyLimit::max(limits::AI_TOPICS_FORM_MAX_BYTES)),
        )
        .route("/admin/ai/service/test", post(admin_ai_service::test))
        .route("/admin/links", get(admin_links::page))
        .route(
            "/admin/links/confirm",
            post(admin_links::save)
                .layer(DefaultBodyLimit::max(limits::LINKS_FORM_MAX_BYTES))
                .get(admin_links::confirm),
        )
        .route("/admin/role-rights", get(admin_role_rights::page))
        .route(
            "/admin/role-rights/confirm",
            get(admin_role_rights::confirm)
                .post(admin_role_rights::save)
                .layer(DefaultBodyLimit::max(limits::SETTINGS_FORM_MAX_BYTES)),
        )
        .route("/admin/mailboxes", get(admin_mailboxes::page))
        .route("/admin/mailboxes/edit", get(admin_mailboxes::edit))
        .route(
            "/admin/mailboxes/test",
            post(mailbox_test::run).layer(DefaultBodyLimit::max(limits::MAILBOX_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/mailboxes/confirm",
            get(admin_mailboxes::confirm)
                .post(admin_mailboxes::save)
                .layer(DefaultBodyLimit::max(limits::MAILBOX_FORM_MAX_BYTES)),
        )
        .route("/admin/sessions", get(admin_sessions::page))
        .route(
            "/admin/sessions/confirm",
            get(admin_sessions::confirm)
                .post(admin_sessions::save)
                .layer(DefaultBodyLimit::max(limits::SETTINGS_FORM_MAX_BYTES)),
        )
        .route("/admin/updates", get(admin_updates::page))
        .route(
            "/admin/updates/confirm",
            get(admin_updates::confirm)
                .post(admin_updates::save)
                .layer(DefaultBodyLimit::max(limits::SETTINGS_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/start",
            get(first_setup::page).post(first_setup::save).layer(DefaultBodyLimit::max(limits::TRIAGE_FORM_MAX_BYTES)),
        )
        .route("/admin/profiles", get(admin_profiles::page))
        .route(
            "/admin/profiles/confirm",
            get(admin_profiles::confirm)
                .post(admin_profiles::save)
                .layer(DefaultBodyLimit::max(limits::SETTINGS_FORM_MAX_BYTES)),
        )
        .route("/admin/settings-file", get(admin_settings_file::page))
        .route("/admin/settings-file/download", get(admin_settings_file::download))
        .route(
            "/admin/settings-file/review",
            post(admin_settings_file::review).layer(DefaultBodyLimit::max(limits::SETTINGS_FILE_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/settings-file/confirm",
            post(admin_settings_file::save).layer(DefaultBodyLimit::max(limits::SETTINGS_FILE_FORM_MAX_BYTES)),
        )
        .route("/admin/sending", get(admin_sending::page).post(admin_sending::save))
        .route("/admin/settings/signature", post(admin_settings::save_signature))
        .route("/admin/settings/routing", post(admin_settings::save_routing))
        .route("/admin/settings/follow-ups", post(admin_settings::save_follow_ups))
        .route("/admin/settings/reminders", post(admin_settings::save_reminders))
        .route("/admin/settings/pauses", post(admin_settings::save_pauses))
        .route("/admin/settings/bot-review", post(admin_settings::save_bot_review))
        .route("/admin/settings/images", post(admin_settings::save_images))
        .route("/admin/routing", get(admin_routing::page))
        .route("/admin/routing/rules/new", get(admin_rules::new_page))
        .route(
            "/admin/routing/rules",
            post(admin_rules::create).layer(DefaultBodyLimit::max(limits::ROUTING_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/routing/rules/{id}",
            get(admin_rules::edit_page)
                .post(admin_rules::update)
                .layer(DefaultBodyLimit::max(limits::ROUTING_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/routing/rules/{id}/{gesture}",
            post(admin_rules::gesture).layer(DefaultBodyLimit::max(limits::ROUTING_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/routing/teams",
            post(admin_routing::create_team).layer(DefaultBodyLimit::max(limits::ROUTING_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/routing/teams/{id}",
            post(admin_routing::update_team).layer(DefaultBodyLimit::max(limits::ROUTING_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/routing/teams/{id}/retire",
            post(admin_routing::retire_team).layer(DefaultBodyLimit::max(limits::ROUTING_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/settings/lasting",
            get(admin_settings::confirm)
                .post(admin_settings::save_lasting)
                .layer(DefaultBodyLimit::max(limits::SETTINGS_FORM_MAX_BYTES)),
        )
        .route(
            "/admin/settings/bot",
            get(admin_bot_rules::confirm)
                .post(admin_bot_rules::save)
                .layer(DefaultBodyLimit::max(limits::SETTINGS_FORM_MAX_BYTES)),
        )
        .route("/admin/settings/bot/cancel", post(admin_bot_rules::cancel))
        .route("/passkeys", get(passkeys::page))
        .route("/passkeys/remove", post(passkeys::remove))
        .route("/recovery-codes", get(renew_codes::page).post(renew_codes::renew))
        .route("/static/{file}", get(assets::serve))
        // L'outil installé sur un téléphone (P2-T12c). `/sw.js` est à la racine : un service worker n'agit que sous sa propre adresse.
        .route("/manifest.webmanifest", get(installable::manifest))
        .route("/offline", get(installable::offline))
        .route("/sw.js", get(installable::service_worker))
        // Centre d'aide public (P4-T2a). Une adresse écrite en toutes lettres ci-dessus passe toujours avant `{lang}`.
        .route("/media/{id}", get(help_media::image))
        .route("/logo/{version}", get(logo::public))
        .route("/robots.txt", get(help_sitemap::robots))
        .route("/sitemap.xml", get(help_sitemap::sitemap))
        .route("/{lang}", get(help_shelf::home).layer(moved.clone()))
        // `domain::article::SEARCH_SLUG` : aucune collection ne prend cette adresse.
        .route("/{lang}/search", get(help_search::page))
        .route("/{lang}/{collection}", get(help_shelf::collection).layer(moved.clone()))
        .route("/{lang}/{collection}/{slug}", get(help_public::article).layer(moved))
        // Politique de confidentialité (P2-T34), même centre d'aide éteint : 404 tant que l'association n'est pas renseignée.
        .route("/privacy/{lang}", get(privacy_page::page))
        .route("/healthz", get(|| async { "ok" }))
        // Prêt à servir : la base répond avec le bon rôle. IMAP et le disque s'ajouteront avec ces composants (P1-T1).
        .route("/readyz", get(readyz))
        // Boucles de fond : aucune n'est muette (P1-T18b). Sonde à part : `deploy.sh` juge une livraison sur `/readyz`,
        // qui ne doit pas rougir pour une boîte mail lente.
        .route("/tasksz", get(tasksz))
        .fallback(help_moved::unknown)
        // Corps borné à `HTTP_BODY_MAX_BYTES` pour tout ce qui est au-dessus ; seuls l'envoi d'un fichier joint à une
        // réponse (P1-T7d1), d'une image d'article (P4-T1f3b), du logo (P2-T35b), d'une capture (P1-T21f6) et d'un bot (P5-T3f), déclarés juste après, ont leur propre borne.
        .layer(RequestBodyLimitLayer::new(limits::HTTP_BODY_MAX_BYTES))
        .route(
            "/c/{number}/files/new",
            post(reply_files::upload).layer(RequestBodyLimitLayer::new(limits::REPLY_FILE_MAX_BYTES)),
        )
        .route(
            "/kb/images",
            post(help_images::upload).layer(RequestBodyLimitLayer::new(limits::ARTICLE_IMAGE_MAX_BYTES)),
        )
        .route(
            "/admin/organisation/logo/new",
            post(logo::upload).layer(RequestBodyLimitLayer::new(limits::LOGO_FILE_MAX_BYTES)),
        )
        .route(
            "/responses/{id}/images/new",
            post(response_images::upload).layer(RequestBodyLimitLayer::new(limits::ARTICLE_IMAGE_MAX_BYTES)),
        )
        .route(
            "/bot/import",
            get(bot_import::page)
                .post(bot_import::import)
                .layer(RequestBodyLimitLayer::new(limits::BOT_FILE_MAX_BYTES)),
        )
        // `Router::layer` ne protège que ce qui est déclaré au-dessus : toute route (et tout `merge` ou `nest`) doit être
        // ajoutée avant cette ligne. Vérifié par `ac_p0_t7_csrf_covers_every_route`.
        .layer(from_fn_with_state(state.clone(), csrf::guard))
        // Avis sur un article (P4-T2c), hors CSRF : ni cookie ni session n'y sont lus, et la page de l'article, gardée en
        // cache, ne porte aucun jeton. `help_feedback` exige la même origine et borne le corps.
        .route(
            "/{lang}/{collection}/{slug}/avis",
            get(help_feedback::thanks)
                .post(help_feedback::send)
                .layer(DefaultBodyLimit::max(limits::ARTICLE_FEEDBACK_FORM_MAX_BYTES)),
        )
        // Formulaire de contact public (P3-T1d), sa page (P3-T2a) et page de suivi (P3-T3b), hors CSRF : ni cookie ni session n'y
        // sont lus, donc rien à usurper ; chacune vérifie l'origine et borne le corps. 404 sans réglage.
        .route("/w/v1/home", get(contact_page::home))
        .route("/demo", get(contact_page::demo))
        .route("/w/v1/form", get(contact_page::page))
        .route("/w/v1/bot", get(bot_page::page))
        .route("/w/v1/bot/events", post(bot_events::count))
        .route("/w/v1/button.js", get(contact_page::button))
        .route("/w/v1/challenge", get(contact_form::challenge))
        .route("/w/v1/conversations", post(contact_form::submit))
        .route("/w/v1/entries", post(bot_entry::submit))
        .route("/w/v1/track/{token}", get(tracking_page::page).post(tracking_page::act))
        // Adresse inconnue ou droit refusé (P1-T22j, k) : une page au lieu d'un écran blanc.
        .layer(from_fn_with_state(state.clone(), missing_page::layer))
        // Une ligne de journal par requête, de champs fixes (P2-T19) : gabarit de route, jamais l'URL réelle.
        .layer(from_fn(access_log::layer))
        .layer(map_response(security_headers))
        .with_state(state))
}

/// 503 et les noms des tâches de fond muettes (jamais autre chose : des noms fixes du code), sinon `ok`.
async fn tasksz(State(state): State<AppState>) -> Response {
    let stalled = state.tasks.as_ref().map_or_else(Vec::new, |tasks| tasks.stalled(state.clock.now()));
    if stalled.is_empty() {
        return "ok".into_response();
    }
    tracing::warn!(tasks = ?stalled, "sonde des tâches de fond : boucles muettes ou canari à voir");
    (StatusCode::SERVICE_UNAVAILABLE, stalled.join(",")).into_response()
}

/// 503 si la base ne répond pas dans `DB_ACQUIRE_TIMEOUT` ou si le rôle connecté est superutilisateur ou propriétaire.
/// Seul le motif est journalisé, jamais l'erreur brute (elle peut porter une adresse ou un nom d'hôte).
async fn readyz(State(state): State<AppState>) -> Response {
    let checked = match state.pool.acquire().await {
        Ok(mut conn) => store::setup::check_app_role(&mut conn).await.map_err(|e| e.to_string()),
        Err(_) => Err("base injoignable".to_owned()),
    };
    match checked {
        Ok(()) => "ready".into_response(),
        Err(reason) => {
            tracing::warn!(%reason, "pas prêt");
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }
}

/// Page qui porte le bouton « Parler » (P1-T25d) : elle seule, et jamais un cadre d'un autre site, peut demander le micro.
#[derive(Clone, Copy)]
struct Microphone;

/// Ouvre le micro à la page si sa navigation porte « Parler » (`speaks`).
pub(crate) fn speaking(speaks: bool, mut res: Response) -> Response {
    if speaks {
        res.extensions_mut().insert(Microphone);
    }
    res
}

const MICROPHONE_POLICY: &str =
    "accelerometer=(), camera=(), geolocation=(), gyroscope=(), magnetometer=(), microphone=(self), payment=(), usb=()";

async fn security_headers(mut res: Response) -> Response {
    // L'iframe d'un email (P1-T6c) et la page du formulaire (P3-T2a) gardent leur CSP et leur politique de Referer ; le reste s'applique.
    let own = res.extensions().get::<frame::OwnPolicy>().is_some();
    for (name, value) in SECURITY_HEADERS {
        if !(own && matches!(name, "content-security-policy" | "referrer-policy")) {
            res.headers_mut().insert(HeaderName::from_static(name), HeaderValue::from_static(value));
        }
    }
    if res.extensions().get::<Microphone>().is_some() {
        let open = HeaderValue::from_static(MICROPHONE_POLICY);
        res.headers_mut().insert("permissions-policy", open);
    }
    // Le script du bouton (P3-T2b) est le seul fichier qu'un autre site peut charger sans CORS ; `/static/`, public, l'admet avec (`assets`).
    if res.extensions().get::<contact_page::ForOtherSites>().is_some() {
        res.headers_mut().insert("cross-origin-resource-policy", HeaderValue::from_static("cross-origin"));
    }
    res
}

#[derive(Template)]
#[template(path = "index.html")]
struct IndexPage<'a> {
    tr: i18n::Tr<'a>,
    csrf_token: String,
}

#[derive(Template)]
#[template(path = "ping.html")]
struct PingFragment<'a> {
    tr: i18n::Tr<'a>,
}

pub(crate) fn render(page: &impl Template) -> Response {
    match page.render() {
        Ok(html) => Html(html).into_response(),
        Err(error) => {
            tracing::error!(%error, "rendu de gabarit impossible");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// Réponse jamais gardée dans un cache partagé.
pub(crate) fn no_store(mut res: Response) -> Response {
    res.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

/// Page qui porte un jeton CSRF (et parfois un cookie neuf) : rendue avec la langue du visiteur, en `no-store`.
pub(crate) fn with_csrf(
    state: &AppState,
    headers: &HeaderMap,
    page: impl FnOnce(i18n::Tr<'_>, String) -> Response,
) -> Response {
    let tr = state.i18n.negotiate(headers);
    let Some(csrf) = csrf::issue(&state.settings.csrf_key, headers, &mut os_rng::OsSecretRng) else {
        tracing::error!("aléa secret indisponible : jeton CSRF non créé");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let mut res = no_store(page(tr, csrf.token));
    if let Some(cookie) = csrf.set_cookie.and_then(|c| HeaderValue::from_str(&c).ok()) {
        res.headers_mut().insert(SET_COOKIE, cookie);
    }
    res
}

/// La même, avec la navigation commune (`page.html`) : une page `here` hors des demandes.
pub(crate) async fn with_nav(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    here: &'static str,
    page: impl FnOnce(i18n::Tr<'_>, String, Nav) -> Response,
) -> Response {
    match Nav::load(state, principal, here).await {
        Ok(nav) => speaking(nav.speaks, with_csrf(state, headers, |tr, csrf_token| page(tr, csrf_token, nav))),
        Err(code) => code.into_response(),
    }
}

/// Accueil d'un visiteur ; un agent connecté va droit à ses demandes.
async fn index(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match session::signed_in(&state, &headers, store::sessions::Activity::Agent).await {
        Ok(Some(_)) => return no_store(Redirect::to("/inbox").into_response()),
        Ok(None) => {}
        Err(error) => {
            tracing::error!(%error, "accueil : session illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    }
    with_csrf(&state, &headers, |tr, csrf_token| render(&IndexPage { tr, csrf_token }))
}

/// Échange htmx minimal du squelette (vérifié par le test E2E sous CSP), à remplacer par le premier vrai formulaire.
async fn ping(State(state): State<AppState>, headers: HeaderMap) -> Response {
    render(&PingFragment { tr: state.i18n.negotiate(&headers) })
}
