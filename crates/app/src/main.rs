//! Binaire unique de Waqf Support : lit la configuration, démarre les journaux JSON puis le serveur web.
//!
//! Usage : `app [chemin/config.toml]` (par défaut `config.toml`) démarre le service ;
//! `app bootstrap-admin --email <adresse> [chemin/config.toml]` invite le premier compte, propriétaire (P0-T8c, P5-T14b2) ;
//! `app owner-add|owner-remove --email <adresse> [chemin/config.toml]` nomme ou retire un propriétaire (G9, P5-T14b2) ;
//! `app agent-reset --email <adresse> [chemin/config.toml]` ferme tous les accès d'un compte et affiche un lien d'une heure ;
//! `app mailbox-send-mode --address <adresse> parallel [--force]|live [chemin/config.toml]` coupe ou rallume l'envoi des réponses
//! d'une boîte (marche parallèle, P2-T10a) ;
//! `app import-all --from <dossier> [chemin/config.toml]` remet un export complet dans une base neuve (P2-T13c) ;
//! `app images-retry [chemin/config.toml]` remet en attente les images que le service `render`, en panne, n'a pas copiées ;
//! `app migrate [--bootstrap <superutilisateur>] [chemin/config.toml]` joue les migrations (P0-T9b, ARCHITECTE §8).
//! `app update-due [chemin/config.toml]` et `app update-seen none|<version> ordinary|security alone|by-hand [chemin/config.toml]`
//! servent à la minuterie des mises à jour du serveur (P2-T52b) : est-ce l'heure, et que faire de la version trouvée.
//! Ce fichier ne contient jamais de secret (ARCHITECTURE §10) :
//! les secrets viennent d'un fichier d'identifiants systemd (`$CREDENTIALS_DIRECTORY/<nom>`), sinon (développement) de la
//! variable `WAQF_<NOM>`.

use std::future::{Future, IntoFuture};
use std::io::{BufRead, Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use domain::mailbox::SendMode;
use domain::outgoing::{Ground, Lock, Outgoing, Sending};
use domain::proof_of_work::Difficulty;
use domain::retention::{RetentionMode, RetentionPolicy};
use domain::service_settings::ServiceSettings;
use domain::sla::AutoClose;
use domain::updates::{Content, Install, Release, Step, Waiting as Update};
use domain::{ContactId, ConversationPrefix, EmailAddress, Locale, Timestamp, limits};
use jobs::heartbeat::{Beat, Heartbeats};
use jobs::pass_log::Task;
use jobs::supervise::Exit;
use serde::Deserialize;
use sqlx::Connection;
use sqlx::postgres::{PgConnectOptions, PgConnection, PgPoolOptions};
use store::ack::AutoAcks;
use store::bot_approval::SecondPersonPolicy;
use store::contact_export::{Bounds, Target, Who};
use store::mailboxes::{MailboxConfig, MailboxError};
use store::send_mode::Waiting;
use store::service_settings::Live;
use store::setup::SetupError;
use tracing::Level;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Adresses de la politique de confidentialité, une par langue (P3-T2).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WidgetPrivacy {
    fr: String,
    ar: Option<String>,
    en: Option<String>,
}

/// Réglages non secrets. Un champ inconnu est une erreur (faute de frappe repérée au démarrage).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    listen: SocketAddr,
    /// Origine publique du service (`https://support.example.org`), comparée à l'en-tête `Origin`.
    public_origin: String,
    /// IP du client : `proxy` (en-tête écrit par Caddy) ou `peer` (socket, origine locale seulement). Sans défaut.
    client_ip: String,
    /// Base PostgreSQL, sans mot de passe dans l'URL (secret `db_password`, facultatif : authentification locale sinon).
    database_url: String,
    /// `error`, `warn`, `info` ou `debug`.
    log_level: String,
    /// Préfixe des numéros de conversation : 1 à 5 lettres majuscules ASCII (`WS` pour Waqf Support, ADR 0014).
    conversation_prefix: String,
    /// Dossier du brut des emails (P1-T2) : exigé dès qu'une boîte est activée.
    blob_dir: Option<PathBuf>,
    /// Dossier d'échange avec le service `render` (copie reconstruite des images, P1-T7b2) : sans lui, les images restent
    /// sans copie (aucun aperçu), rien n'est jamais affiché en original.
    #[serde(default)]
    render_dir: Option<PathBuf>,
    /// Socket Unix de l'antivirus (P1-T7c2), option de la pile (`compose.antivirus.yaml`) : sans lui, l'original d'une pièce
    /// jointe reste fermé. Exige `blob_dir`.
    #[serde(default)]
    clamd_socket: Option<PathBuf>,
    /// Envoi des réponses des agents (P1-T9b) : absent, l'écran décide (P2-T37b), éteint au départ. `true` : allumé au départ ;
    /// exige `$CREDENTIALS_DIRECTORY` et le secret `reply_key`. `false` : verrou, l'écran ne peut pas l'allumer.
    #[serde(default)]
    send_replies: Option<bool>,
    /// Email canari (P2-T17) : éteint au départ, puis réglé à l'écran (P2-T37b). Chaque boîte activée s'envoie une sonde par heure ; exige
    /// `$CREDENTIALS_DIRECTORY` (mot de passe d'envoi de la boîte).
    #[serde(default)]
    canary: bool,
    /// Auto-clôture des demandes résolues depuis 720 h (P2-T4b) : éteinte par défaut, car une demande fermée ne se
    /// rouvre jamais (OPERATIONS dit comment compter celles qu'un premier passage fermerait). L'auto-résolution à 168 h,
    /// elle, tourne toujours.
    #[serde(default)]
    auto_close: bool,
    /// Accusé de réception automatique d'une nouvelle demande (P1-T16a, EMAIL §4.2) : éteint par défaut, car l'allumer
    /// écrit à de vraies personnes. Exige `send_replies = true`. Puis réglé à l'écran (P2-T37b).
    #[serde(default)]
    auto_ack: bool,
    /// Adresse de la boîte qui accuse réception des demandes du formulaire de contact (P3-T1c), avec leur lien de suivi.
    /// Absente : aucun accusé pour elles. Exige `auto_ack` et une boîte activée.
    #[serde(default)]
    form_ack_from: Option<String>,
    /// Formulaire de contact public (P3-T1d) : éteint par défaut, ses adresses répondent 404. Exige `form_ack_from`.
    #[serde(default)]
    widget_enabled: bool,
    /// Sites qui peuvent montrer sa page dans un cadre, en plus du nôtre (P3-T2a) : `https://hôte`, 20 au plus.
    #[serde(default)]
    widget_origins: Vec<String>,
    /// Politique de confidentialité, liée sous le formulaire (P3-T2) : `{ fr = "https://…", ar = "…", en = "…" }`. Exigée pour
    /// l'allumer ; une langue absente mène à la page en français.
    #[serde(default)]
    widget_privacy: Option<WidgetPrivacy>,
    /// Domaines d'adresses jetables refusés, avec leurs sous-domaines.
    #[serde(default)]
    widget_disposable_domains: Vec<String>,
    /// Bits de la preuve de travail, de 8 à 24. Absent : 16.
    #[serde(default)]
    widget_pow_bits: Option<u32>,
    /// Empreinte de l'audit hors serveur (P2-T18) : adresse qui reçoit chaque jour le numéro et l'empreinte de la
    /// dernière ligne du journal d'audit. Absente : rien ne part. Exige `$CREDENTIALS_DIRECTORY` (mot de passe d'envoi
    /// de la boîte) ; le journal se lit avec le rôle `app_ro` (secret `db_ro_password`).
    #[serde(default)]
    audit_anchor_to: Option<String>,
    /// Liens permis dans les réponses de la bibliothèque (P1-T12c) : `hôte/début-de-chemin`, 50 au plus. Absent : aucun
    /// lien ne s'enregistre.
    #[serde(default)]
    allowed_links: Vec<String>,
    /// Centre d'aide public (P4-T2a) : `off` (absent : pareil), `preview` (visible, sans moteur de recherche) ou `public`.
    #[serde(default)]
    help_center: Option<String>,
    /// Bot public (P5-T4). Absent : l'écran « Site public » décide (P2-T37d). `off` ou `example` (bot d'exemple du dépôt) : fixé ici, l'écran n'y peut rien. `live` : version en ligne jusqu'au premier choix à l'écran. Sans effet sans formulaire ouvert.
    #[serde(default)]
    bot_source: Option<String>,
    /// Accord d'une deuxième personne avant de mettre le bot en ligne (P5-T6e) : `risky` (absent : pareil), `always`, `risky_agents` ou `never`. Ne vaut que jusqu'au premier réglage fait à l'écran (P5-T17).
    #[serde(default)]
    bot_second_person: Option<String>,
    /// Délai d'annulation d'une réponse, en secondes (P1-T9c5) : de 0 (aucune annulation) à 30. Absent : 10.
    #[serde(default)]
    reply_cancel_secs: Option<u64>,
    /// Auto-résolution (P2-T4c) : heures en attente du client, de 24 à 8 760. Absent : 168.
    #[serde(default)]
    auto_resolve_hours: Option<u32>,
    /// Auto-clôture (si `auto_close = true`) : heures après la résolution, de 168 à 8 760. Absent : 720.
    #[serde(default)]
    auto_close_hours: Option<u32>,
    /// Objectifs SLA par priorité (F-SLA-1, tables `[sla.low]`, `[sla.normal]`, `[sla.high]`, `[sla.urgent]`). Une
    /// priorité absente garde 24 h pour la première réponse et 72 h pour la résolution.
    #[serde(default)]
    sla: SlaConfig,
    /// Durées de conservation (P2-T8b4). Absente : rien n'est jamais supprimé (OPERATIONS : essai, allumage, arrêt).
    #[serde(default)]
    retention: Option<RetentionConfig>,
    /// Modèle local des brouillons de l'IA (P6-T5b2b). Absente : aucun modèle, aucun brouillon. Présente, le propriétaire
    /// l'allume encore dans l'application (éteint au départ).
    #[serde(default)]
    ai: Option<AiConfig>,
    /// Modèle local qui met par écrit un ordre dit à voix haute (P1-T25d, ADR 0021). Absente : pas de bouton « Parler », micro interdit.
    #[serde(default)]
    voice: Option<AiConfig>,
    /// Relais vers les services d'IA extérieurs (P6-T11, ADR 0031), `http://nom:port`. Absent : aucun n'est joignable, même pour un test.
    #[serde(default)]
    ai_relay: Option<String>,
    /// Le cluster où tourne l'application (P2-T53d), écrit par le chart : `{ namespace = "…", secret = "…" }`. Change les commandes
    /// montrées à l'écran ; absent, celles d'une simple machine.
    #[serde(default)]
    cluster: Option<ClusterConfig>,
    /// Fichier où la vérification quotidienne d'un cluster dépose la liste des versions (P2-T53e). Absent : `app update-seen` seulement.
    #[serde(default)]
    updates_file: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClusterConfig {
    namespace: String,
    secret: String,
}

/// Les tables `[ai]` et `[voice]` : sur cette machine ou dans la pile seulement, sans clé (un modèle externe : P6-T9c2).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AiConfig {
    /// `http://hôte:port/v1`, format compatible OpenAI.
    url: String,
    model: String,
}

/// La table `[retention]` : `mode` obligatoire (`count` : compter sans supprimer, `delete`), et au moins une durée.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RetentionConfig {
    mode: String,
    /// Brut des emails : jours depuis la réception, de 45 à 3 650. Absent : gardé sans limite.
    raw_days: Option<u32>,
    /// Fichiers envoyés avec nos réponses : jours depuis la clôture de la demande, de 90 à 3 650. Absent : gardés.
    sent_file_days: Option<u32>,
}

/// Les tables `[sla.<priorité>]` de la configuration.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SlaConfig {
    low: Option<SlaHours>,
    normal: Option<SlaHours>,
    high: Option<SlaHours>,
    urgent: Option<SlaHours>,
}

/// Un objectif : les deux durées, en heures, de 1 à 8 760 ; la première réponse ne vient pas après la résolution.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SlaHours {
    first_response_hours: u32,
    resolution_hours: u32,
}

/// Le réglage `auto_ack` de la configuration. Sans `send_replies`, aucun accusé ne partirait : refusé. Sous le verrou
/// `send_replies = false` (arrêt d'urgence), il est seulement éteint : une seule ligne change, et l'outil démarre.
fn auto_acks(config: &Config) -> Result<AutoAcks> {
    if config.send_replies == Some(false) {
        return Ok(AutoAcks::Off);
    }
    anyhow::ensure!(config.send_replies == Some(true) || !config.auto_ack, "auto_ack exige send_replies = true");
    Ok(if config.auto_ack { AutoAcks::On } else { AutoAcks::Off })
}

/// Ce que le serveur dit de l'envoi (P2-T37b) : sa valeur de départ, et ce qui l'empêche.
fn mail_ground(config: &Config, credentials_dir: Option<&Path>) -> Result<Ground> {
    let sending = match (config.send_replies, auto_acks(config)?) {
        (Some(true), AutoAcks::On) => Sending::RepliesAndAcks,
        (Some(true), AutoAcks::Off) => Sending::Replies,
        _ => Sending::Off,
    };
    let lock = match credentials_dir {
        None => Some(Lock::Secrets),
        Some(_) if config.send_replies == Some(false) => Some(Lock::Server),
        Some(dir) => reply_keys(&[], Some(dir))?.is_none().then_some(Lock::ReplyKey),
    };
    if config.send_replies == Some(true) {
        match lock {
            Some(Lock::Secrets) => anyhow::bail!("send_replies : $CREDENTIALS_DIRECTORY (secrets systemd) exigé"),
            Some(_) => anyhow::bail!("send_replies : secret « reply_key » exigé"),
            None => {}
        }
    }
    anyhow::ensure!(
        !config.canary || lock != Some(Lock::Secrets),
        "canary : $CREDENTIALS_DIRECTORY (secrets systemd) exigé"
    );
    let origin = web::PublicOrigin::parse(&config.public_origin)?.as_str().to_owned();
    Ok(Ground { start: Outgoing { sending, canary: config.canary }, lock, origin })
}

/// Le réglage `form_ack_from` : la boîte des accusés du formulaire. Sans `auto_ack`, personne ne les enverrait : refusé.
fn form_ack_from(config: &Config) -> Result<Option<EmailAddress>> {
    let Some(address) = &config.form_ack_from else { return Ok(None) };
    anyhow::ensure!(config.auto_ack || config.send_replies == Some(false), "form_ack_from exige auto_ack = true");
    Ok(Some(EmailAddress::parse(address).map_err(|_| anyhow::anyhow!("form_ack_from : adresse refusée"))?))
}

/// Ce que le serveur fixe pour un formulaire ouvert à l'écran (P2-T37a).
fn form_ground(config: &Config) -> Result<web::FormGround> {
    let difficulty = config.widget_pow_bits.map_or(Some(Difficulty::default()), Difficulty::parse);
    let difficulty = difficulty.context("widget_pow_bits : de 8 à 24")?;
    let privacy = config.widget_privacy.as_ref();
    let privacy = privacy.map(|p| web::PrivacyUrls::parse(&p.fr, p.ar.as_deref(), p.en.as_deref())).transpose()?;
    Ok(web::FormGround { difficulty, privacy })
}

/// Les réglages `widget_*`. Une liste ou une difficulté mal écrite se voit au démarrage, formulaire éteint compris.
fn contact_form(config: &Config) -> Result<Option<web::ContactForm>> {
    let disposable = domain::contact_form::DisposableDomains::parse(&config.widget_disposable_domains)
        .context("widget_disposable_domains")?;
    let difficulty = config.widget_pow_bits.map_or(Some(Difficulty::default()), Difficulty::parse);
    let difficulty = difficulty.context("widget_pow_bits : de 8 à 24")?;
    let origins = web::ContactForm::origins(&config.widget_origins)?;
    let privacy = config.widget_privacy.as_ref();
    let privacy = privacy.map(|p| web::PrivacyUrls::parse(&p.fr, p.ar.as_deref(), p.en.as_deref())).transpose()?;
    let from = form_ack_from(config)?;
    if !config.widget_enabled {
        return Ok(None);
    }
    let from = from.context("widget_enabled exige form_ack_from")?;
    Ok(Some(web::ContactForm::new(origins, disposable, difficulty, from, privacy)))
}

/// La boîte de `form_ack_from` est l'une des boîtes activées ; sinon aucun accusé ne partirait, sans que rien le dise.
fn check_form_ack_from(from: Option<&EmailAddress>, mailboxes: &[MailboxConfig]) -> Result<()> {
    let known = |from: &EmailAddress| mailboxes.iter().any(|m| m.login.eq_ignore_ascii_case(from.as_str()));
    anyhow::ensure!(from.is_none_or(known), "form_ack_from : aucune boîte activée à cette adresse");
    Ok(())
}

/// Dit au démarrage si le public voit le centre d'aide ; `public` se remarque même avec un journal réduit.
fn log_help_center(mode: web::HelpCenter) {
    match mode {
        web::HelpCenter::Off => tracing::info!(help_center = "off", "centre d'aide public éteint"),
        web::HelpCenter::Preview => {
            tracing::info!(help_center = "preview", "centre d'aide visible, interdit aux moteurs de recherche");
        }
        web::HelpCenter::Public => tracing::warn!(help_center = "public", "centre d'aide en ligne pour tous"),
    }
}

/// Le réglage `help_center` de la configuration.
fn help_center(config: &Config) -> Result<web::HelpCenter> {
    let Some(value) = config.help_center.as_deref() else { return Ok(web::HelpCenter::default()) };
    web::HelpCenter::parse(value).context("help_center doit valoir \"off\", \"preview\" ou \"public\"")
}

/// Le réglage `bot_source` de la configuration.
fn bot_source(config: &Config) -> Result<Option<web::BotSource>> {
    Ok(config.bot_source.as_deref().map(web::BotSource::parse).transpose()?)
}

/// Le rappel écrit au journal à chaque démarrage quand la règle des deux personnes est levée.
fn weakened(policy: SecondPersonPolicy) -> Option<&'static str> {
    (policy == SecondPersonPolicy::Never).then_some(
        "bot_second_person = \"never\" : une seule personne suffit pour mettre en ligne un changement à risque du bot, \
         tant qu'un propriétaire n'a rien réglé à l'écran",
    )
}

/// Le réglage `bot_second_person` de la configuration.
fn bot_second_person(config: &Config) -> Result<SecondPersonPolicy> {
    let Some(value) = config.bot_second_person.as_deref() else { return Ok(SecondPersonPolicy::default()) };
    SecondPersonPolicy::parse(value).context("bot_second_person : \"risky\", \"always\", \"risky_agents\" ou \"never\"")
}

/// La version en ligne ne se montre qu'après comparaison avec le journal d'audit, lu au rôle `app_ro`.
fn check_bot_reader(bot: Option<web::BotSource>, reader: bool) -> Result<()> {
    anyhow::ensure!(
        bot != Some(web::BotSource::Live) || reader,
        "bot_source = \"live\" exige le secret db_ro_password"
    );
    Ok(())
}

/// Le réglage `auto_close` de la configuration.
fn auto_close(config: &Config) -> AutoClose {
    if config.auto_close { AutoClose::On } else { AutoClose::Off }
}

/// Les réglages `auto_resolve_hours` et `auto_close_hours` (P2-T4c).
fn auto_delays(config: &Config) -> Result<domain::sla::AutoDelays> {
    let defaults = domain::sla::AutoDelays::default();
    let hours = |delay: std::time::Duration| u32::try_from(delay.as_secs() / 3600).unwrap_or(u32::MAX);
    let resolve = config.auto_resolve_hours.unwrap_or(hours(defaults.resolve_after()));
    let close = config.auto_close_hours.unwrap_or(hours(defaults.close_after()));
    domain::sla::AutoDelays::from_hours(resolve, close)
        .context("auto_resolve_hours : de 24 à 8 760 ; auto_close_hours : de 168 à 8 760")
}

/// Les objectifs `[sla.<priorité>]` (F-SLA-1, P2-T4c).
fn sla_policy(config: &Config) -> Result<domain::sla::SlaPolicy> {
    use domain::conversation::Priority;
    let set = &config.sla;
    let given = [
        (Priority::Low, &set.low),
        (Priority::Normal, &set.normal),
        (Priority::High, &set.high),
        (Priority::Urgent, &set.urgent),
    ];
    let mut policy = domain::sla::SlaPolicy::default();
    for (priority, hours) in given {
        if let Some(hours) = hours {
            let targets = domain::sla::SlaTargets::from_hours(hours.first_response_hours, hours.resolution_hours)
                .with_context(|| {
                    format!(
                        "sla.{} : de 1 à 8 760 heures, première réponse au plus égale à la résolution",
                        priority.as_str()
                    )
                })?;
            policy = policy.with(priority, targets);
        }
    }
    Ok(policy)
}

/// Dépôt d'où vient l'image (P2-T53e), donné par la pile ou le chart. Illisible : les liens mènent au dépôt d'origine.
fn source(text: Option<&str>) -> web::Source {
    text.map(web::Source::parse)
        .transpose()
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "WAQF_SOURCE ignorée");
            None
        })
        .unwrap_or_default()
}

/// Version inscrite dans l'image (P2-T51). Illisible : l'écran dit « développement », sans empêcher de démarrer.
fn running_version(text: &str) -> web::Version {
    match web::Version::parse(text) {
        Ok(version) => {
            tracing::info!(?version, "version en service");
            version
        }
        Err(error) => {
            tracing::warn!(%error, "WAQF_VERSION ignorée");
            web::Version::Development
        }
    }
}

fn parse_config(text: &str) -> Result<(Config, Level, ConversationPrefix, web::client_ip::ClientIpSource)> {
    let config: Config = toml::from_str(text).context("configuration invalide")?;
    if let Some(address) = &config.audit_anchor_to {
        EmailAddress::parse(address).context("audit_anchor_to : adresse email invalide")?;
    }
    let level = match config.log_level.as_str() {
        "error" => Level::ERROR,
        "warn" => Level::WARN,
        "info" => Level::INFO,
        "debug" => Level::DEBUG,
        _ => anyhow::bail!("log_level doit valoir error, warn, info ou debug"),
    };
    anyhow::ensure!(!url_has_password(&config.database_url), "database_url ne doit pas contenir de mot de passe");
    let options = PgConnectOptions::from_str(&config.database_url).context("database_url invalide")?;
    // `hostaddr` (paramètre ou PGHOSTADDR) remplacerait l'hôte local par une adresse réseau : refusé.
    let socket = options.get_socket().is_some() || options.get_host().starts_with('/');
    let loopback = matches!(options.get_host(), "localhost" | "127.0.0.1" | "::1" | "[::1]")
        && !url_has_key(&config.database_url, "hostaddr")
        && std::env::var_os("PGHOSTADDR").is_none()
        && cleartext_explicit(&config.database_url);
    anyhow::ensure!(
        socket || loopback,
        "database_url : socket Unix (host=/chemin), ou machine locale avec sslmode=disable explicite (développement) ; une base distante exige TLS verify-full, non disponible"
    );
    let prefix = ConversationPrefix::parse(&config.conversation_prefix).context("conversation_prefix")?;
    let origin = web::PublicOrigin::parse(&config.public_origin)?;
    let client_ip = web::client_ip::ClientIpSource::parse(&config.client_ip, &origin)?;
    Ok((config, level, prefix, client_ip))
}

/// La table `[retention]`, si elle existe.
fn retention(config: &Config) -> Result<Option<RetentionPolicy>> {
    let Some(set) = &config.retention else { return Ok(None) };
    anyhow::ensure!(config.blob_dir.is_some(), "[retention] exige blob_dir : sans lui, la tâche ne tournerait jamais");
    let mode = RetentionMode::parse(&set.mode).context("[retention] mode : count (essai) ou delete")?;
    RetentionPolicy::from_days(mode, set.raw_days, set.sent_file_days)
        .map(Some)
        .context("[retention] au moins une durée ; raw_days : de 45 à 3 650 ; sent_file_days : de 90 à 3 650")
}

fn reply_cancel(config: &Config) -> Result<domain::reply::CancelWindow> {
    config.reply_cancel_secs.map_or(Ok(domain::reply::CancelWindow::default()), |secs| {
        domain::reply::CancelWindow::parse(secs).context("reply_cancel_secs : de 0 à 30 secondes")
    })
}

/// Socket de l'antivirus : chemin absolu, avec un `blob_dir` (sans lui, aucun fichier à contrôler). Son absence au démarrage
/// n'arrête rien : l'antivirus met une demi-minute à charger ses signatures.
fn antivirus_socket(config: &Config) -> Result<Option<PathBuf>> {
    let Some(socket) = &config.clamd_socket else { return Ok(None) };
    anyhow::ensure!(socket.is_absolute(), "clamd_socket : chemin absolu attendu");
    anyhow::ensure!(config.blob_dir.is_some(), "clamd_socket exige blob_dir : sans lui, aucun fichier n'est gardé");
    Ok(Some(socket.clone()))
}

fn allowed_links(config: &Config) -> Result<domain::response::AllowedLinks> {
    let entries: Vec<&str> = config.allowed_links.iter().map(String::as_str).collect();
    domain::response::AllowedLinks::parse(&entries).context("allowed_links : `hôte/chemin`, 50 au plus")
}

/// TCP sur la machine locale (développement, tests bout en bout) : en clair, mais seulement s'il est demandé par un seul
/// `sslmode=disable` (ou `ssl-mode`), jamais par le `prefer` implicite (relecture de sécurité de P0, B6).
fn cleartext_explicit(url: &str) -> bool {
    let query = url.split_once('?').map_or("", |(_, q)| q);
    let modes: Vec<&str> = query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .filter(|(key, _)| key.eq_ignore_ascii_case("sslmode") || key.eq_ignore_ascii_case("ssl-mode"))
        .map(|(_, value)| value)
        .collect();
    modes == ["disable"]
}

fn url_has_key(url: &str, name: &str) -> bool {
    let query = url.split_once('?').map_or("", |(_, q)| q);
    query.split('&').any(|pair| pair.split('=').next().is_some_and(|key| key.eq_ignore_ascii_case(name)))
}

/// Mot de passe dans l'URL : `utilisateur:mot_de_passe@` ou paramètre `password` (toute casse). Un nom de paramètre
/// encodé (`%`) est refusé aussi, puisqu'il pourrait cacher `password`.
fn url_has_password(url: &str) -> bool {
    let (before_query, query) = url.split_once('?').unwrap_or((url, ""));
    let authority = before_query.split_once("://").map_or(before_query, |(_, rest)| rest);
    let userinfo = authority.split('/').next().and_then(|a| a.rsplit_once('@')).map(|(u, _)| u);
    let in_query = query
        .split('&')
        .map(|pair| pair.split('=').next().unwrap_or(pair))
        .any(|key| key.eq_ignore_ascii_case("password") || key.contains('%'));
    userinfo.is_some_and(|u| u.contains(':')) || in_query
}

/// Lit un secret. Les messages d'erreur nomment le secret, jamais sa valeur.
fn secret(name: &str) -> Result<String> {
    let var = format!("WAQF_{}", name.to_ascii_uppercase());
    secret_from(name, std::env::var_os("CREDENTIALS_DIRECTORY").map(PathBuf::from), std::env::var(&var).ok())
        .with_context(|| format!("secret « {name} » : fichier $CREDENTIALS_DIRECTORY/{name} ou, hors systemd, {var}"))
}

/// Secret facultatif : absent partout, il vaut `None` (par exemple, base en authentification locale).
fn optional_secret(name: &str) -> Result<Option<String>> {
    let file = std::env::var_os("CREDENTIALS_DIRECTORY").map(|dir| PathBuf::from(dir).join(name));
    let var = format!("WAQF_{}", name.to_ascii_uppercase());
    if file.as_ref().is_some_and(|f| f.exists()) || std::env::var_os(&var).is_some() {
        return secret(name).map(Some);
    }
    Ok(None)
}

/// Options de `database_url`, avec le mot de passe lu dans le secret `password_secret` s'il existe.
fn database_options(config: &Config, password_secret: &str) -> Result<PgConnectOptions> {
    let options = PgConnectOptions::from_str(&config.database_url).context("database_url invalide")?;
    Ok(match optional_secret(password_secret)? {
        Some(password) => options.password(&password),
        None => options,
    })
}

/// Migrations : `migrator` à chaque livraison ; une seule fois, un superutilisateur pour l'amorçage (rôles, extension).
/// Même hôte et même base que `database_url`, autre rôle, mot de passe dans son propre secret.
async fn migrate(config: &Config, bootstrap_role: Option<&str>) -> Result<()> {
    let (role, password_secret) =
        bootstrap_role.map_or(("migrator", "migrator_password"), |r| (r, "superuser_password"));
    let options = database_options(config, password_secret)?.username(role);
    let mut conn = PgConnection::connect_with(&options).await.context("connexion à la base impossible")?;
    match bootstrap_role {
        Some(_) => store::setup::bootstrap(&mut conn).await?,
        None => {
            let late = store::setup::migrate(&mut conn).await?;
            if !late.is_empty() {
                tracing::warn!(migrations = ?late, "migrations jouées après de plus récentes : vérifier qu'elles ne les défont pas");
            }
        }
    }
    tracing::info!(amorcage = bootstrap_role.is_some(), "migrations jouées");
    Ok(())
}

/// Reprise des images condamnées faute de réponse de `render` (panne) : en `migrator`, seul rôle à qui la base permet
/// de revenir de `error` à `pending` (migration 0070). La tâche `copie_images` les reprend ensuite d'elle-même.
async fn images_retry(config: &Config) -> Result<u64> {
    let options = database_options(config, "migrator_password")?.username("migrator");
    let mut conn = PgConnection::connect_with(&options).await.context("connexion à la base impossible")?;
    let now = Timestamp::from_unix_micros(i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros())?)?;
    let count = store::attachments::retry_unanswered(&mut conn, now).await.context("reprise des images refusée")?;
    tracing::info!(count, "images remises en attente de copie");
    Ok(count)
}

/// La réponse à la minuterie des mises à jour, connexion comprise.
async fn update_answer(config: &Config, command: &Command) -> Result<&'static str> {
    let now = Timestamp::from_unix_micros(i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros())?)?;
    let mut conn = PgConnection::connect_with(&database_options(config, "db_password")?)
        .await
        .context("connexion à la base impossible")?;
    update_word(&mut conn, command, now).await
}

/// Ce que l'application répond (P2-T52b), en un mot. Dans le doute, une erreur : le script n'installe que sur « install ».
async fn update_word(conn: &mut PgConnection, command: &Command, now: Timestamp) -> Result<&'static str> {
    match command {
        Command::UpdateDue => Ok(if store::service_settings::updates::due(conn, now).await? { "now" } else { "later" }),
        Command::UpdateSeen(update) => {
            let step = store::service_settings::updates::record(conn, *update, now).await?;
            if let Some(update) = update {
                tracing::info!(release = %update.release, ?step, "version plus récente trouvée");
            }
            Ok(if step == Step::Install { "install" } else { "wait" })
        }
        _ => anyhow::bail!("commande sans réponse pour la minuterie"),
    }
}

/// Import d'un export complet (P2-T13c) dans la base neuve de ce serveur : les données en `migrator`, propriétaire des
/// tables, la ligne d'audit sous le rôle de l'application. La ligne rendue ne porte que des nombres.
async fn import_all(config: &Config, dir: &Path) -> Result<String> {
    let blob_dir =
        config.blob_dir.as_deref().context("blob_dir absent de la configuration : où ranger les fichiers ?")?;
    let blobs = store::blobs::FsBlobStore::open(blob_dir).context("stockage des fichiers illisible")?;
    let now = Timestamp::from_unix_micros(i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros())?)?;
    let options = database_options(config, "migrator_password")?.username("migrator");
    let mut conn = PgConnection::connect_with(&options).await.context("connexion de migrator à la base impossible")?;
    let mut app = PgConnection::connect_with(&database_options(config, "db_password")?)
        .await
        .context("connexion de l'application à la base impossible")?;
    let cap = domain::authz::CanImportEverything::for_server_command();
    let done =
        store::full_import::import(&mut conn, &mut app, &blobs, &cap, dir, now).await.context("import refusé")?;
    tracing::info!(rows = done.rows, files = done.files, missing = done.missing, held = done.held, "données importées");
    Ok(format!(
        "import terminé : {} ligne(s), {} fichier(s), {} déjà absent(s) à l'export ; {} envoi(s) en attente arrêté(s), ils \
         ne partiront pas ; boîtes en marche parallèle : aucune réponse ne part avant « mailbox-send-mode … live »",
        done.rows, done.files, done.missing, done.held
    ))
}

/// Articles d'un ancien outil (P4-T3a) : `articles.json` et `images/` dans `dir`, repris en brouillon au nom du compte
/// `email`. Rend le rapport, et s'il ne reste rien de refusé.
async fn articles_import(config: &Config, email: &str, dir: &Path) -> Result<(String, bool)> {
    let json = read_bounded(&dir.join("articles.json"), limits::HELP_IMPORT_MAX_BYTES)
        .context("articles.json absent ou illisible dans le dossier")?;
    let file = kb::help_import::read(&json).context("articles.json refusé, rien n'est repris")?;
    let (mut conn, cap, now) = content_import(config, email).await?;
    let images = dir.join("images");
    let image = |name: &domain::import_key::ImportKey| {
        read_bounded(&images.join(name.as_str()), limits::ARTICLE_IMAGE_MAX_BYTES).ok()
    };
    let (report, done) = store::help_import::import(&mut conn, &cap, &file, image, now).await;
    tracing::info!(imported = report.imported(), refused = report.refused(), "articles repris");
    Ok((report.to_string(), imported_whole(done) && report.refused() == 0))
}

/// Réponses types d'un ancien outil (P4-T3c) : `responses.json` dans `dir`, reprises « à relire », comme les articles.
async fn responses_import(config: &Config, email: &str, dir: &Path) -> Result<(String, bool)> {
    let json = read_bounded(&dir.join("responses.json"), limits::RESPONSE_IMPORT_MAX_BYTES)
        .context("responses.json absent ou illisible dans le dossier")?;
    let (mut conn, cap, now) = content_import(config, email).await?;
    let links = store::links::in_force(&mut conn, &allowed_links(config)?).await?;
    let file = kb::response_import::read(&json, &links).context("responses.json refusé, rien n'est repris")?;
    let (report, done) = store::response_import::import(&mut conn, &cap, &file, now).await;
    tracing::info!(imported = report.imported, refused = report.refused.len(), "réponses types reprises");
    Ok((report.to_string(), imported_whole(done) && report.refused.is_empty()))
}

/// La base, et la capacité d'importer au nom du compte actif `email`.
async fn content_import(
    config: &Config,
    email: &str,
) -> Result<(PgConnection, domain::authz::CanImportContent, Timestamp)> {
    let email = EmailAddress::parse(email).context("adresse email invalide")?;
    let now = Timestamp::from_unix_micros(i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros())?)?;
    let mut conn = PgConnection::connect_with(&database_options(config, "db_password")?)
        .await
        .context("connexion à la base impossible")?;
    let agent =
        store::help_import::account(&mut conn, &email).await?.context("aucun compte actif avec cette adresse")?;
    Ok((conn, domain::authz::CanImportContent::for_server_command(agent), now))
}

/// Un import est-il allé au bout ? Sinon, l'arrêt est journalisé.
fn imported_whole<E: std::fmt::Display>(done: std::result::Result<(), E>) -> bool {
    if let Err(error) = &done {
        tracing::error!(%error, "import arrêté : ce qui est déjà repris le reste, relancer reprend la suite");
    }
    done.is_ok()
}

/// Un fichier ordinaire (jamais un lien) ; un octet de plus que `max` : trop gros, à l'appelant de le refuser.
fn read_bounded(path: &Path, max: usize) -> Result<Vec<u8>> {
    anyhow::ensure!(std::fs::symlink_metadata(path)?.is_file(), "pas un fichier");
    let mut content = Vec::new();
    std::fs::File::open(path)?.take(u64::try_from(max)?.saturating_add(1)).read_to_end(&mut content)?;
    Ok(content)
}

/// Au démarrage : rôle superutilisateur ou propriétaire refusé. Base injoignable : on démarre quand même, `/readyz`
/// répond 503 tant qu'elle ne l'est pas, et le pool de l'application revérifie le rôle à chaque nouvelle connexion.
async fn check_role_at_startup(options: PgConnectOptions) -> Result<()> {
    let probe = PgPoolOptions::new().max_connections(1).acquire_timeout(limits::DB_ACQUIRE_TIMEOUT);
    let Ok(mut conn) = probe.connect_lazy_with(options).acquire().await else {
        tracing::warn!("base injoignable au démarrage");
        return Ok(());
    };
    match store::setup::check_app_role(&mut conn).await {
        Err(e @ (SetupError::AppIsSuperuser | SetupError::AppIsOwner | SetupError::AppIsPrivileged)) => {
            Err(e).context("démarrage refusé")
        }
        Err(e) => {
            tracing::warn!(%e, "rôle non vérifié au démarrage");
            Ok(())
        }
        Ok(()) => Ok(()),
    }
}

/// Boîtes activées (P1-T2) : chaque secret est contrôlé, et le dossier des emails ouvert ; sinon le démarrage est
/// refusé, en citant le nom du secret seulement. Une boîte qui échoue en silence serait pire qu'un retour en arrière.
fn check_mailboxes(
    mailboxes: &[store::mailboxes::MailboxConfig],
    credentials_dir: Option<&Path>,
    blob_dir: Option<&Path>,
) -> Result<()> {
    if mailboxes.is_empty() {
        return Ok(());
    }
    let dir = credentials_dir.context("boîte mail activée : $CREDENTIALS_DIRECTORY (secrets systemd) exigé")?;
    for mailbox in mailboxes {
        for secret in std::iter::once(&mailbox.secret_ref).chain(&mailbox.send_secret) {
            mail::SecretRef::check(secret.clone(), dir).context("boîte mail activée : secret refusé")?;
        }
    }
    reply_keys(mailboxes, Some(dir))?;
    store::blobs::FsBlobStore::open(blob_dir.context("boîte mail activée : blob_dir exigé")?).context("blob_dir")?;
    Ok(())
}

/// Clés des adresses de réponse (P1-T5c2) : un secret présent mais invalide, ou une boîte à `plus_addressing` sans
/// `reply_key`, refusent le démarrage ; sinon la clé est facultative (sans elle, le jeton de réponse est sauté).
fn reply_keys(mailboxes: &[MailboxConfig], credentials_dir: Option<&Path>) -> Result<Option<mail::reply::ReplyKeys>> {
    let keys =
        credentials_dir.map(mail::reply::ReplyKeys::load).transpose().context("clé de réponse refusée")?.flatten();
    if keys.is_none() && mailboxes.iter().any(|m| m.plus_addressing) {
        anyhow::bail!("boîte avec plus_addressing : secret « reply_key » exigé");
    }
    Ok(keys)
}

/// Seule une base injoignable reporte le contrôle (refait par la relève avant de démarrer) ; des boîtes incohérentes,
/// trop nombreuses ou en XOAUTH2 refusent le démarrage.
fn check_found(
    found: Result<Vec<MailboxConfig>, MailboxError>,
    credentials_dir: Option<&Path>,
    blob_dir: Option<&Path>,
) -> Result<()> {
    match found {
        Ok(mailboxes) => check_mailboxes(&mailboxes, credentials_dir, blob_dir),
        Err(e @ MailboxError::Database { .. }) => {
            tracing::warn!(%e, "boîtes mail non vérifiées au démarrage");
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

/// Le formulaire enregistré à l'écran (P2-T37a) est-il ouvert ? `None` : jamais enregistré, ou base muette ; celui du
/// serveur compte alors.
async fn saved_form(pool: &sqlx::PgPool) -> Option<bool> {
    let read = async { store::service_settings::public_site(&mut *pool.acquire().await?).await };
    read.await.ok()?.form.map(|form| form.state.is_open())
}

async fn check_mailboxes_at_startup(pool: &sqlx::PgPool, config: &Config) -> Result<()> {
    let (from, found) = (form_ack_from(config)?, store::mailboxes::enabled(pool).await);
    // Formulaire du serveur éteint : sa boîte peut être hors service (P2-T38c), elle n'a pas d'accusé à envoyer.
    if let Ok(mailboxes) = &found
        && config.widget_enabled
        && saved_form(pool).await.is_none()
    {
        check_form_ack_from(from.as_ref(), mailboxes).context("démarrage refusé")?;
    }
    check_found(found, credentials_dir().as_deref(), config.blob_dir.as_deref()).context("démarrage refusé")
}

/// Le formulaire allumé sans `widget_privacy` mène à la politique que l'outil publie (P2-T34) : elle doit exister. Une base
/// injoignable n'empêche pas de démarrer, comme pour les boîtes.
async fn check_privacy_at_startup(pool: &sqlx::PgPool, config: &Config) -> Result<()> {
    if config.widget_privacy.is_some() || !saved_form(pool).await.unwrap_or(config.widget_enabled) {
        return Ok(());
    }
    let read = async { store::service_settings::organisation(&mut *pool.acquire().await?).await };
    privacy_ready(read.await.map(|stored| stored.organisation.is_some()))
}

/// Association absente ou incohérente : refus. Base injoignable : avertissement, comme les autres contrôles du démarrage.
fn privacy_ready(filled: std::result::Result<bool, store::conversation::RepoError>) -> Result<()> {
    match filled {
        Ok(filled) => anyhow::ensure!(
            filled,
            "le formulaire de contact ouvert exige widget_privacy, ou la page « Association et confidentialité » remplie"
        ),
        Err(store::conversation::RepoError::Corrupt) => anyhow::bail!("association illisible en base"),
        Err(error) => tracing::warn!(%error, "politique de confidentialité non vérifiée au démarrage"),
    }
    Ok(())
}

fn credentials_dir() -> Option<PathBuf> {
    std::env::var_os("CREDENTIALS_DIRECTORY").map(PathBuf::from)
}

/// Pause d'une boucle de fond : sommeil, interrompu dès que l'arrêt est demandé. Avec un battement (P1-T18b), chaque
/// mise en attente dit aussi « je vis, et je dors tant de temps ».
#[derive(Clone)]
struct StopPause {
    stop: tokio::sync::watch::Receiver<bool>,
    beats: Heartbeats,
    beat: Option<Arc<Beat>>,
}

impl StopPause {
    /// La même pause, qui bat sous le nom `name` (une boucle de plus dans la même tâche).
    fn named(&self, name: &'static str) -> Self {
        use domain::ports::Clock;
        let beat = self.beats.beat(name, web::SystemClock.now());
        Self { stop: self.stop.clone(), beats: self.beats.clone(), beat: Some(beat) }
    }

    /// Bat : la boucle vit, et son prochain signe viendra dans `delay`.
    fn mark(&self, delay: Duration) {
        use domain::ports::Clock;
        if let Some(beat) = &self.beat {
            beat.mark(web::SystemClock.now(), delay);
        }
    }
}

impl jobs::reception::Pause for StopPause {
    fn pause(&mut self, delay: Duration) -> impl Future<Output = bool> + Send {
        self.mark(delay);
        let mut stop = self.stop.clone();
        async move {
            tokio::select! {
                () = tokio::time::sleep(delay) => {}
                _ = stop.wait_for(|stopped| *stopped) => return false,
            }
            !*stop.borrow()
        }
    }

    /// Lu entre deux éléments d'un lot : la boucle avance, elle bat. Seul un élément bloqué la rend muette.
    fn stopping(&self) -> bool {
        self.mark(Duration::ZERO);
        *self.stop.borrow()
    }
}

/// Relève des boîtes activées (P1-T1d) : IMAP en TLS implicite, certificat et nom d'hôte vérifiés par les autorités
/// du système. Le brut va dans `blob_dir` ; rien n'est relevé sans boîte activée.
async fn ingest(
    pool: sqlx::PgPool,
    blob_dir: Option<PathBuf>,
    erasure: Arc<jobs::erasure::Verdict>,
    missing: Arc<jobs::reception::Verdict>,
    mut pause: StopPause,
) -> Exit {
    let blobs = blob_dir.and_then(|dir| store::blobs::FsBlobStore::open(&dir).ok());
    // Après une restauration, les effacements se rejouent avant de relire la boîte (P2-T8b1-suite). Sans stockage, la
    // tâche `effacement` ne tourne pas, et rien n'est relevé.
    let open = match &blobs {
        Some(_) => erasure.wait(&mut pause).await,
        None => true,
    };
    if open {
        jobs::reception::ingest_all(&pool, blobs, credentials_dir().as_deref(), imap_source, &missing, pause).await
    } else {
        Exit::Stopped
    }
}

/// Source IMAP d'une boîte (relève et contrôle d'« Envoyés ») : TLS implicite, autorités du système.
fn imap_source(
    mailbox: &MailboxConfig,
    secret: mail::SecretRef,
) -> Result<mail::ImapIdleSource, domain::mailbox::SourceError> {
    let settings = mail::ImapSettings {
        host: mailbox.imap_host.clone(),
        port: mailbox.imap_port,
        user: mailbox.login.clone(),
        junk_folder: mailbox.junk_folder.clone(),
        sent_folder: mailbox.sent_folder.clone(),
    };
    Ok(mail::ImapIdleSource::new(settings, secret, mail::imap::system_tls()?))
}

/// Résultats d'envoi inconnus (P1-T9c4b) : contrôle d'« Envoyés » à chaque passage, jusqu'à l'arrêt. Le secret de la boîte
/// est relu à chaque passage ; seul un « trouvé » change l'état d'un message (jamais de renvoi automatique). Puis les copies
/// des réponses envoyées y sont déposées (P1-T9b3), pour les boîtes `sent_copy = append`. L'arrêt peut couper un dépôt :
/// repris au démarrage suivant, sans doublon.
async fn settle_unknown(
    pool: sqlx::PgPool,
    (credentials_dir, blob_dir): (PathBuf, Option<PathBuf>),
    keys: Arc<mail::reply::ReplyKeys>,
    prefix: ConversationPrefix,
    live: Live,
    mut pause: StopPause,
) -> Exit {
    use domain::ports::Clock;
    let blobs = blob_dir.map(|dir| store::blobs::FsBlobStore::open(&dir)).transpose();
    if blobs.is_err() {
        tracing::error!("stockage des fichiers joints illisible : copies des réponses non déposées dans Envoyés");
    }
    let alerts = jobs::sent_copy::Alerts::default();
    let connect = |mailbox: &MailboxConfig| {
        let secret = mail::SecretRef::check(mailbox.secret_ref.clone(), &credentials_dir)
            .map_err(|_| domain::mailbox::SourceError::SecretUnavailable)?;
        imap_source(mailbox, secret)
    };
    jobs::supervise::every(&mut pause, limits::SETTLE_POLL_INTERVAL, || async {
        // Il lit la boîte et n'écrit à personne : l'envoi éteint à l'écran ne l'arrête pas.
        if !live.serves_team() {
            return;
        }
        let work = jobs::outbox::settle_unknown(&pool, connect, web::SystemClock.now());
        let (timed, settled) = jobs::pass_log::watch(Task::SentCheck, work).await;
        match settled {
            Ok(settled) => {
                if settled.any() {
                    tracing::info!(
                        found = settled.found,
                        absent = settled.absent,
                        deferred = settled.deferred,
                        "Envoyés contrôlé"
                    );
                }
                timed.done(u64::from(settled.checked()));
            }
            Err(error) => {
                tracing::error!(%error, "contrôle d'Envoyés : base illisible");
                timed.failed(0);
            }
        }
        let Ok(blobs) = &blobs else { return };
        let copies = jobs::sent_copy::run_batch(
            &pool,
            keys.signer(),
            &prefix,
            blobs.as_ref(),
            connect,
            &alerts,
            &web::SystemClock,
        );
        let (timed, copied) = jobs::pass_log::watch(Task::SentCopy, copies).await;
        match copied {
            Ok(copied) => timed.done(copied.handled()),
            Err(error) => {
                tracing::error!(%error, "copies dans Envoyés : base illisible");
                timed.failed(0);
            }
        }
    })
    .await;
    Exit::Stopped
}

/// Un envoi en cours s'arrête quand l'outil s'arrête, ou quand l'écran ne le permet plus (P2-T37b).
fn halts(stopping: bool, allowed: bool) -> bool {
    stopping || !allowed
}

/// Envoi des réponses (P1-T9b2b) : une ligne de l'outbox à la fois, jusqu'à `OUTBOX_BATCH_MAX` par cycle, puis une pause.
/// Les annonces d'équipe (P5-T14e1b) partent dans la même boucle, avant les réponses : une alerte de
/// sécurité n'attend pas une boîte lente (leur alerte est dans `jobs::notices`).
/// Les fichiers joints (P1-T7d2) sont relus dans `blob_dir` ; sans lui, une réponse avec fichier ne part pas.
async fn send_replies(
    pool: sqlx::PgPool,
    (credentials_dir, blob_dir): (PathBuf, Option<PathBuf>),
    keys: Arc<mail::reply::ReplyKeys>,
    prefix: ConversationPrefix,
    (origin, live): (String, Live),
    verdict: Arc<jobs::outbox::Verdict>,
    mut pause: StopPause,
) -> Exit {
    use jobs::reception::Pause;
    let off = || live.outgoing().sending == Sending::Off;
    let blobs = match blob_dir.map(|dir| store::blobs::FsBlobStore::open(&dir)).transpose() {
        Ok(blobs) => blobs,
        Err(_) => {
            // Sans le chemin : il ne doit pas fuiter dans les journaux.
            tracing::error!("stockage des fichiers joints illisible : aucune réponse n'est envoyée");
            return Exit::Failed;
        }
    };
    let open = jobs::outbox::smtp_opener(&credentials_dir);
    let stop = pause.clone();
    jobs::supervise::every(&mut pause, limits::OUTBOX_POLL_INTERVAL, || async {
        if live.is_held()
            && let Err(error) = live.reload(&pool).await
        {
            tracing::error!(%error, "envoi des réponses : base illisible, rien ne part avant la lecture des réglages");
            return;
        }
        if !live.serves_team() {
            verdict.clear();
            return;
        }
        let quiet = || halts(stop.stopping(), live.serves_team());
        let notices = jobs::notices::run_batch(&pool, &origin, &prefix, &open, &web::SystemClock, quiet);
        let (timed, sent) = jobs::pass_log::watch(Task::Notices, notices).await;
        match sent {
            (handled, Ok(())) => timed.done(handled),
            (handled, Err(error)) => {
                tracing::error!(%error, "envoi des annonces d'équipe : base illisible");
                timed.failed(handled);
            }
        }
        // Relu avant chaque email : éteindre à l'écran arrête l'envoi tout de suite. Les baux échus, eux, sont toujours classés.
        let stopping = || halts(stop.stopping(), !off());
        let replies =
            jobs::outbox::run_batch(&pool, keys.signer(), &prefix, blobs.as_ref(), &open, &web::SystemClock, stopping);
        let (timed, sent) = jobs::pass_log::watch(Task::Sending, replies).await;
        match sent {
            (handled, Ok(())) => timed.done(handled),
            (handled, Err(error)) => {
                tracing::error!(%error, "envoi des réponses : base illisible");
                timed.failed(handled);
            }
        }
        // « Rien » aux personnes : les annonces partent encore, leur boîte reste surveillée (P2-T40a6).
        if let Err(error) =
            verdict.refresh(&pool, live.outgoing().sending, domain::ports::Clock::now(&web::SystemClock)).await
        {
            tracing::warn!(%error, "réponses bloquées non comptées : la surveillance garde le dernier état connu");
        }
    })
    .await;
    Exit::Stopped
}

/// Envoi des accusés de réception (P1-T16a), dans sa propre tâche : un accusé qui traîne ne retarde pas une réponse.
/// Sans effet tant qu'ils sont éteints à l'écran (P2-T37b).
async fn send_acks(
    pool: sqlx::PgPool,
    credentials_dir: PathBuf,
    keys: Arc<mail::reply::ReplyKeys>,
    prefix: ConversationPrefix,
    (origin, live): (String, Live),
    mut pause: StopPause,
) -> Exit {
    use jobs::reception::Pause;
    let open = jobs::outbox::smtp_opener(&credentials_dir);
    let stop = pause.clone();
    let links = jobs::ack::TrackingLinks { origin: &origin, tokens: &web::tracking_token };
    let deferred = jobs::ack::FloodAlert::default();
    jobs::supervise::every(&mut pause, limits::OUTBOX_POLL_INTERVAL, || async {
        if !live.outgoing().acks() {
            return;
        }
        let (signer, stopping) = (keys.signer(), || halts(stop.stopping(), live.outgoing().acks()));
        if let Err(error) =
            jobs::ack::run_batch(&pool, signer, &prefix, &links, &open, &web::SystemClock, stopping).await
        {
            tracing::error!(%error, "envoi des accusés de réception : base illisible");
        }
        let now = domain::ports::Clock::now(&web::SystemClock);
        if let Err(error) = jobs::ack::report_deferred(&pool, &deferred, now).await {
            tracing::error!(%error, "accusés de réception différés non comptés");
        }
    })
    .await;
    Exit::Stopped
}

/// Dossiers du traitement : contenus (`blob_dir`), échange avec `render` (`render_dir`), et socket de l'antivirus.
#[derive(Clone)]
struct Folders {
    blobs: Option<PathBuf>,
    render: Option<PathBuf>,
    antivirus: Option<PathBuf>,
}

/// Traitement des emails stockés (P1-T5c) : analyse, classement, rattachement et enregistrement, jusqu'à l'arrêt.
/// Sans `blob_dir`, il n'y a rien à traiter (aucune relève non plus). Les trois boucles vivent dans la même tâche : si
/// l'une meurt, la surveillance les relance ensemble.
async fn process(
    pool: sqlx::PgPool,
    folders: Folders,
    prefix: ConversationPrefix,
    live: Live,
    erasure: Arc<jobs::erasure::Verdict>,
    mut pause: StopPause,
) -> Exit {
    let Folders { blobs: blob_dir, render: render_dir, antivirus } = folders;
    let Some(dir) = blob_dir else { return Exit::Disabled };
    let Ok(blobs) = store::blobs::FsBlobStore::open(&dir) else {
        // Sans le chemin : il ne doit pas fuiter dans les journaux.
        tracing::error!("stockage des bruts illisible : aucun email stocké n'est traité");
        return Exit::Failed;
    };
    // Clés relues ici (le contrôle du démarrage peut avoir été reporté) : refusées, aucun jeton n'est lu.
    let keys = reply_keys(&[], credentials_dir().as_deref()).unwrap_or_else(|error| {
        tracing::error!(error = %format!("{error:#}"), "jetons de réponse ignorés");
        None
    });
    // Purge des pièces jointes expirées (P1-T7a), dans la même tâche : même stockage, même arrêt, son propre battement.
    let mut purge_pause = pause.named("purge_pieces_jointes");
    // Suites de l'effacement d'un contact (P2-T8b) : liste hors base dans ce dossier, rejeu, contenus à supprimer.
    let mut erasure_pause = pause.named("effacement");
    // Ses lignes sont signées par une sous-clé de `ip_hash_key` (hors de ce dossier) ; sans elle, la liste attend.
    let list_key = secret("ip_hash_key").ok().and_then(|hex| store::erasure::ListKey::derive_from_hex(&hex).ok());
    if list_key.is_none() {
        tracing::error!("liste des effacements : secret « ip_hash_key » illisible, liste ni écrite ni rejouée");
    }
    let erasures = jobs::erasure::ErasureList::in_dir(&dir, list_key);
    // Contrôle quotidien de la file des emails à traiter, face au registre (audit du 22 déc. 2026, B9).
    let mut check_pause = pause.named("controle_file");
    // Copie reconstruite des images (P1-T7b2) : seulement si le dossier d'échange du service `render` est configuré.
    let mut render_pause = render_dir.as_ref().map(|_| pause.named("copie_images"));
    let rendering = async {
        if let (Some(dir), Some(render_pause)) = (&render_dir, &mut render_pause) {
            jobs::render::run(&pool, &blobs, dir, &web::SystemClock, render_pause).await;
        }
    };
    // Antivirus (P1-T7c2) : seulement s'il est installé. Son propre battement.
    let mut antivirus_pause = antivirus.as_ref().map(|_| pause.named("antivirus"));
    let scanning = async {
        if let (Some(socket), Some(antivirus_pause)) = (&antivirus, &mut antivirus_pause) {
            jobs::antivirus::run(&pool, &blobs, socket, &web::SystemClock, antivirus_pause).await;
        }
    };
    // Durées de conservation (P2-T8b4) : ici, car la tâche `effacement` supprime les fichiers qu'elle met en file.
    let mut retention_pause = pause.named("retention");
    // Vieilles demandes rendues anonymes (P2-T8b5), si l'option est cochée : après le rejeu des effacements, et sur des réglages lus.
    let mut age_pause = pause.named("anonymisation");
    let anonymising = async {
        if known(&erasure, &live, &pool, &mut age_pause).await {
            jobs::anonymise::run(&pool, &live, &web::SystemClock, &mut age_pause).await;
        }
    };
    let flood = jobs::ack::FloodAlert::default();
    let settings = || {
        let acks = if live.outgoing().acks() { AutoAcks::On } else { AutoAcks::Off };
        jobs::processing::Settings { prefix: &prefix, keys: keys.as_ref(), acks, flood: &flood }
    };
    // Un email effacé, stocké dans une base restaurée, n'est pas traité avant le rejeu des effacements.
    let processing = async {
        // De même avant la première lecture des réglages : éteints par défaut, les accusés en attente seraient annulés.
        if known(&erasure, &live, &pool, &mut pause).await {
            jobs::processing::run(&pool, &blobs, settings, &web::SystemClock, &mut pause).await;
        }
    };
    tokio::join!(
        processing,
        jobs::attachments::run(&pool, &blobs, &web::SystemClock, &mut purge_pause),
        jobs::erasure::run(&pool, &blobs, &erasures, &web::SystemClock, &erasure, &mut erasure_pause),
        jobs::queue_check::run(&pool, &web::SystemClock, &mut check_pause),
        rendering,
        scanning,
        jobs::retention::run(&pool, &live, &web::SystemClock, &mut retention_pause),
        anonymising,
    );
    Exit::Stopped
}

/// Attend le rejeu des effacements, puis que les réglages aient été lus en base une fois ; `false` : l'arrêt est demandé.
async fn known(erasure: &jobs::erasure::Verdict, live: &Live, pool: &sqlx::PgPool, pause: &mut StopPause) -> bool {
    use jobs::reception::Pause;
    if !erasure.wait(pause).await {
        return false;
    }
    while live.is_held() {
        let Err(error) = live.reload(pool).await else { break };
        tracing::warn!(%error, "traitement des emails en attente : réglages non lus");
        if !pause.pause(limits::PROCESS_POLL_INTERVAL).await {
            return false;
        }
    }
    true
}

/// Réveil des demandes reportées dont l'échéance est passée (P2-T4a), jusqu'à l'arrêt.
async fn wake_snoozed(pool: sqlx::PgPool, live: Live, mut pause: StopPause) -> Exit {
    // Purge des brouillons oubliés (P1-T12f), des traces d'accès (audit du 22 déc. 2026) et auto-résolution, auto-clôture (P2-T4), même tâche (elle tourne
    // toujours) : chacune son propre battement.
    let mut drafts_pause = pause.named("purge_brouillons");
    let mut access_pause = pause.named("purge_acces");
    let mut aging_pause = pause.named("echeances");
    let repo = store::conversation::PgRepo::new(pool.clone());
    tokio::join!(
        jobs::timers::run(&repo, &web::SystemClock, &mut pause),
        jobs::drafts::run(&pool, &web::SystemClock, &mut drafts_pause),
        jobs::access_purge::run(&pool, &live, &web::SystemClock, &mut access_pause),
        jobs::timers::run_auto_status(&repo, &pool, &live, &web::SystemClock, &mut aging_pause),
    );
    Exit::Stopped
}

/// Versions plus récentes déposées par la vérification d'un cluster (P2-T53e).
async fn watch_versions(
    pool: sqlx::PgPool,
    path: PathBuf,
    running: Option<domain::updates::Release>,
    mut pause: StopPause,
) -> Exit {
    jobs::updates::run(&pool, &path, running, &web::SystemClock, &mut pause).await;
    Exit::Stopped
}

/// Temps réel (P1-T8c) : relais du `NOTIFY conv_changed` vers les flux `/events`, jusqu'à l'arrêt. Le relais ne rend la
/// main que sur une erreur de la base (relancé par le superviseur) ; il bat quand la base répond sur sa connexion.
async fn relay_changes(pool: sqlx::PgPool, changes: store::realtime::Changes, pause: StopPause) -> Exit {
    let silence = Duration::from_secs(domain::limits::EVENTS_KEEPALIVE_SECS);
    let mut stop = pause.stop.clone();
    let link = |link| match link {
        store::realtime::Link::Alive => pause.mark(silence),
        store::realtime::Link::Replaced => {
            tracing::warn!("temps réel : connexion d'écoute muette ou coupée, remplacée")
        }
    };
    tokio::select! {
        error = store::realtime::relay(&pool, &changes, silence, link) => {
            tracing::warn!(%error, "temps réel : écoute de la base interrompue");
            Exit::Failed
        }
        _ = stop.wait_for(|stopped| *stopped) => Exit::Stopped,
    }
}

/// Email canari (P2-T17b) : sonde horaire de chaque boîte activée et verdict publié pour `/tasksz`, jusqu'à l'arrêt.
async fn canary(
    pool: sqlx::PgPool,
    credentials_dir: PathBuf,
    live: Live,
    verdict: Arc<jobs::canary::Verdict>,
    mut pause: StopPause,
) -> Exit {
    let open = jobs::outbox::smtp_opener(&credentials_dir);
    let on = || live.outgoing().canary;
    jobs::canary::run(&pool, on, open, web::probe_token, &web::SystemClock, &verdict, &mut pause).await;
    Exit::Stopped
}

/// Rapprochement permanent (P2-T10b) : rapport quotidien de chaque boîte activée et verdict publié pour `/tasksz`,
/// jusqu'à l'arrêt. Lecture seule de la boîte (`EXAMINE`), secret relu à chaque rapport.
async fn reconcile(
    pool: sqlx::PgPool,
    credentials_dir: PathBuf,
    verdict: Arc<jobs::reconcile::Verdict>,
    mut pause: StopPause,
) -> Exit {
    let connect = |mailbox: &MailboxConfig| {
        let secret = mail::SecretRef::check(mailbox.secret_ref.clone(), &credentials_dir)
            .map_err(|_| domain::mailbox::SourceError::SecretUnavailable)?;
        imap_source(mailbox, secret)
    };
    jobs::reconcile::run(&pool, connect, &web::SystemClock, &verdict, &mut pause).await;
    Exit::Stopped
}

/// Archivage des vieux emails de chaque boîte en service (P2-T16), jusqu'à l'arrêt. Secret relu à chaque passage.
async fn archive_mail(pool: sqlx::PgPool, live: Live, credentials_dir: PathBuf, mut pause: StopPause) -> Exit {
    let connect = |mailbox: &MailboxConfig| {
        let secret = mail::SecretRef::check(mailbox.secret_ref.clone(), &credentials_dir)
            .map_err(|_| domain::mailbox::SourceError::SecretUnavailable)?;
        imap_source(mailbox, secret)
    };
    jobs::mail_archive::run(&pool, &live, connect, &web::SystemClock, &mut pause).await;
    Exit::Stopped
}

/// Rôle de lecture seule : le seul qui lit le journal d'audit, et celui des chiffres de l'équipe. Même hôte et même base que `database_url`, mot de passe
/// dans son propre secret (`db_ro_password`), deux connexions au plus par groupe (un pour chacun des deux usages).
fn read_only_pool(config: &Config) -> Result<sqlx::PgPool> {
    let options = database_options(config, "db_ro_password")?.username("app_ro");
    Ok(store::setup::read_only_pool_options().connect_lazy_with(options))
}

/// Empreinte de l'audit (P2-T18b) : envoi quotidien et verdict publié pour `/tasksz`, jusqu'à l'arrêt.
async fn audit_anchor(
    pools: (sqlx::PgPool, sqlx::PgPool),
    credentials_dir: PathBuf,
    to: EmailAddress,
    verdict: Arc<jobs::audit_anchor::Verdict>,
    mut pause: StopPause,
) -> Exit {
    let open = jobs::outbox::smtp_opener(&credentials_dir);
    let (rw, ro) = pools;
    jobs::audit_anchor::run(&rw, &ro, open, &to, &web::SystemClock, &verdict, &mut pause).await;
    Exit::Stopped
}

type Drafter = jobs::ai_drafts::Drafter<ai::openai::OpenAiCompatible>;

/// Ce que l'écran et la politique de confidentialité disent du modèle : ses fiches laissées de côté, et où il tourne (P6-T11d). Le nom
/// d'un profil extérieur est celui du service.
fn ai_model(profile: ai::profile::Profile) -> web::AiModel {
    let place = match profile.hosting() {
        ai::profile::Hosting::Local => web::AiPlace::Ours,
        ai::profile::Hosting::External => web::AiPlace::Outside(profile.name().to_owned()),
    };
    web::AiModel::new(place, move |cards| jobs::ai_drafts::left_out(&profile, cards))
}
type LocalModel = (ai::profile::Profile, ai::openai::OpenAiCompatible, String);

/// Le modèle de `[ai]`, refusé au démarrage s'il n'est pas local.
fn local_model(config: &Config) -> Result<Option<LocalModel>> {
    use ai::openai::{Dialect, Endpoint, OpenAiCompatible, Reach};
    let Some(AiConfig { url, model }) = &config.ai else { return Ok(None) };
    let endpoint = Endpoint::parse(url).context("[ai] url")?;
    let profile = ai::profile::Profile::local();
    let client =
        OpenAiCompatible::new(&profile, endpoint, model, None, Reach::Direct, Dialect::LLAMA_CPP).context("[ai]")?;
    Ok(Some((profile, client, model.clone())))
}

/// La tâche des brouillons, avec ce modèle.
fn drafter(config: &Config, pool: &sqlx::PgPool) -> Result<Option<Arc<Drafter>>> {
    let Some((profile, client, model)) = local_model(config)? else { return Ok(None) };
    let nonce = || ai::context::Nonce::draw(&mut web::secret_rng());
    let allowed = allowed_links(config)?;
    // Sans relais, aucun service extérieur n'est joignable, quoi que dise l'écran (ADR 0031 §3).
    let outlet = |relay: ai::openai::Relay| -> Result<_> {
        let key = Arc::new(store::ai_service::ServiceKey::derive_from_hex(&secret("ip_hash_key")?)?);
        let connect: jobs::ai_drafts::Connect<ai::openai::OpenAiCompatible> = Box::new(move |open, profile| {
            ai::trial::connect(relay.clone(), &open.address, &open.model, &open.key, profile)
        });
        Ok(jobs::ai_drafts::Outlet { key, connect })
    };
    let service = ai_relay(config)?.map(outlet).transpose()?;
    Ok(Some(Arc::new(Drafter {
        pool: pool.clone(),
        profile,
        client,
        model,
        allowed,
        nonce,
        recheck: limits::AI_DRAFT_POLL_INTERVAL,
        service,
    })))
}

/// Le passage vers les services extérieurs, s'il est installé.
fn ai_relay(config: &Config) -> Result<Option<ai::openai::Relay>> {
    config.ai_relay.as_deref().map(ai::openai::Relay::parse).transpose().context("ai_relay")
}

/// Lecture des phrases de « Demander » (P1-T25b), par le modèle des brouillons ; `None` sans `[ai]`.
fn ai_orders(config: &Config, pool: &sqlx::PgPool) -> Result<(Option<web::ReadOrder>, Option<web::WriteTold>)> {
    let Some((profile, client, model)) = local_model(config)? else { return Ok((None, None)) };
    let reader =
        Arc::new(jobs::ai_orders::OrderReader::new(pool.clone(), profile, client, model, limits::AI_ORDER_TIMEOUT));
    let writer = reader.clone();
    let read: web::ReadOrder = Arc::new(move |menu: Vec<&'static str>, phrase: String, now| {
        let reader = reader.clone();
        Box::pin(async move { reader.read(&menu, &phrase, now).await })
    });
    let write: web::WriteTold = Arc::new(move |lang, said: String, now| {
        let writer = writer.clone();
        Box::pin(async move { writer.write(&lang, &said, now).await })
    });
    Ok((Some(read), Some(write)))
}

/// La voix de « Demander » (P1-T25d), par le modèle de `[voice]`, refusé au démarrage s'il n'est pas chez nous : une voix ne se masque
/// pas (ADR 0021). Un service extérieur passerait par le même adaptateur, avec le relais et sa clé.
fn voice(config: &Config) -> Result<Option<web::HearVoice>> {
    use ai::openai::{Endpoint, Reach};
    use ai::speech::{Fields, Transcriptions};
    let Some(AiConfig { url, model }) = &config.voice else { return Ok(None) };
    let endpoint = Endpoint::parse(url).context("[voice] url")?;
    let place = (ai::profile::Hosting::Local, limits::VOICE_TIMEOUT);
    let model = Transcriptions::new(place, endpoint, model, None, Reach::Direct, Fields::COMMON).context("[voice]")?;
    let listener = Arc::new(jobs::ai_voice::Listener::new(model));
    Ok(Some(Arc::new(move |clip, lang, hints: String| {
        let listener = listener.clone();
        Box::pin(async move { listener.hear(&clip, &lang, &hints).await })
    })))
}

/// Enregistrer et essayer un service d'IA extérieur à l'écran ; l'essai passe par le relais, ou n'existe pas.
fn ai_service(config: &Config) -> Result<web::AiService> {
    let relay = ai_relay(config)?;
    let key = store::ai_service::ServiceKey::derive_from_hex(&secret("ip_hash_key")?)?;
    let trial = relay.map(|relay| -> web::TryService {
        Arc::new(move |it: store::ai_service::Trial| {
            let relay = relay.clone();
            Box::pin(async move {
                ai::trial::run(relay, &it.address, &it.model, &it.key).await.map_err(|error| trial_failure(&error))
            })
        })
    });
    Ok(web::AiService { key: Arc::new(key), trial })
}

/// Ce que la page dit d'un essai manqué.
fn trial_failure(error: &ai::trial::TrialError) -> web::TrialFailure {
    use ai::llm::LlmError;
    use ai::trial::TrialError;
    use web::TrialFailure;
    // Sans contenu : ni la clé, ni la réponse du service.
    tracing::warn!(%error, "service d'IA : essai manqué");
    match error {
        TrialError::Model(LlmError::NotOnRelayList) => TrialFailure::NotAllowed,
        TrialError::Model(LlmError::KeyRefused) => TrialFailure::KeyRefused,
        TrialError::Model(LlmError::Timeout) => TrialFailure::TooSlow,
        TrialError::Model(LlmError::Malformed | LlmError::Truncated | LlmError::ReplyTooLarge) => {
            TrialFailure::BadReply
        }
        TrialError::Model(LlmError::Unavailable | LlmError::Interrupted) => TrialFailure::Unreachable,
        TrialError::Model(LlmError::Rejected) => TrialFailure::Refused,
        TrialError::Model(LlmError::RequestTooLarge | LlmError::MessageNotAllowed | LlmError::BudgetExhausted)
        | TrialError::Profile(_)
        | TrialError::Config(_) => TrialFailure::NotSent,
    }
}

/// Tâche `brouillons_ia`, jusqu'à l'arrêt.
async fn draft_with_ai(drafter: Arc<Drafter>, mut pause: StopPause) -> Exit {
    jobs::ai_drafts::run(&drafter, &web::SystemClock, &mut pause).await;
    Exit::Stopped
}

type Copies = jobs::full_export::Copies<store::blobs::FsBlobStore>;

/// Copies complètes demandées par le propriétaire (P2-T13d) : la file, une demande à la fois, et de quoi les écrire dans
/// `<blob_dir>/exports`. `None` sans `blob_dir` lisible. Le journal d'audit est joint si le secret du rôle de lecture est là.
fn full_copies(
    config: &Config,
    pool: &sqlx::PgPool,
) -> Result<Option<(tokio::sync::mpsc::Sender<store::full_copies::Order>, Copies)>> {
    let Some(dir) = &config.blob_dir else { return Ok(None) };
    let Ok(blobs) = store::blobs::FsBlobStore::open(dir) else {
        tracing::error!("copies complètes : blob_dir illisible, aucune n'est possible");
        return Ok(None);
    };
    let journal = match optional_secret("db_ro_password")? {
        Some(_) => {
            let key = store::audit::AuditExportKey::derive_from_hex(&secret("ip_hash_key")?)?;
            Some((read_only_pool(config)?, key))
        }
        None => None,
    };
    let (send, orders) = tokio::sync::mpsc::channel(1);
    let orders = Arc::new(tokio::sync::Mutex::new(orders));
    let (pool, root) = (pool.clone(), dir.join(store::full_copies::FOLDER));
    Ok(Some((send, Copies { pool, journal, blobs, root, free: store::full_export::free_bytes, orders })))
}

/// Tâche `copie_complete`, jusqu'à l'arrêt.
async fn copy_everything(copies: Copies, mut pause: StopPause) -> Exit {
    jobs::full_export::run(copies, &web::SystemClock, &mut pause).await
}

/// Vérifie un email d'empreinte reçu (`audit-check`) contre le journal en service.
async fn audit_check(config: &Config, head: &store::audit_anchor::Head) -> Result<store::audit_anchor::Verification> {
    let ro = read_only_pool(config)?;
    let verification = store::audit_anchor::verify(&ro, head).await;
    ro.close().await;
    verification.context("NON VÉRIFIÉ : lecture du journal d'audit impossible")
}

/// Ce que `audit-check` affiche, et son code de sortie : 0 conforme, 2 écart (1 : vérification impossible).
fn audit_check_report(verification: store::audit_anchor::Verification, seq: i64) -> (u8, String) {
    use store::audit_anchor::Verification;
    match verification {
        Verification::Conforms => (
            0,
            format!(
                "conforme : le journal en service porte la ligne {seq} avec cette empreinte, chaîne intacte jusqu'à elle"
            ),
        ),
        Verification::LineDiffers => {
            (2, format!("ÉCART : le journal en service ne porte pas la ligne {seq} avec cette empreinte"))
        }
        Verification::ChainBrokenAt(broken) => {
            (2, format!("ÉCART : la ligne {seq} est là, mais la chaîne du journal est rompue à la ligne {broken}"))
        }
    }
}

/// Vérifie un fichier exporté du journal d'audit (`audit-file`, P2-T24), lu sur l'entrée standard, sans la base : signature,
/// raccord à `after` (l'empreinte où finit le fichier précédent, sinon le début du journal), chaîne. Rend la ligne à
/// afficher et le code de sortie, les mêmes que `audit-check`.
fn audit_file(input: impl Read, key: &store::audit::AuditExportKey, after: Option<[u8; 32]>) -> Result<(u8, String)> {
    use store::audit::ExportError;
    let mut file = Vec::new();
    // Un octet de trop : un fichier trop grand est refusé, pas coupé.
    input
        .take(u64::try_from(limits::AUDIT_EXPORT_MAX_BYTES)?.saturating_add(1))
        .read_to_end(&mut file)
        .context("NON VÉRIFIÉ : fichier illisible")?;
    anyhow::ensure!(!file.is_empty(), "NON VÉRIFIÉ : aucun fichier reçu (le donner avec « < fichier »)");
    let Ok(file) = String::from_utf8(file) else {
        return Ok((2, "ÉCART : ce n'est pas un fichier d'export du journal".to_owned()));
    };
    let error = match store::audit::verify_export(&file, key, &after.unwrap_or_default()) {
        Ok(verified) => {
            let (rows, last) = (verified.rows, verified.last_seq);
            let rest = if verified.complete { "" } else { " ; le journal continuait, dans un fichier suivant" };
            if rows == 0 {
                return Ok((0, format!("conforme, mais vide : aucune ligne après la ligne {last} du journal{rest}")));
            }
            let hash: String = verified.last_hash.iter().map(|byte| format!("{byte:02x}")).collect();
            return Ok((
                0,
                format!(
                    "conforme : {rows} ligne(s), intactes depuis l'export ; finit à la ligne {last} du journal, \
                     empreinte {hash}{rest}"
                ),
            ));
        }
        Err(error) => error,
    };
    let why = match error {
        ExportError::MissingSignature | ExportError::BadSignature => {
            "fichier modifié, coupé, ou signé par un autre serveur ou un ancien secret"
        }
        ExportError::TooLarge => "ce n'est pas un fichier d'export du journal",
        ExportError::Detached if after.is_none() => {
            "ce fichier est la suite d'un autre : donner avec --after l'empreinte où finit le précédent"
        }
        ExportError::Detached => {
            "ce n'est pas la suite du fichier précédent donné, ou le journal a été réécrit entre les deux exports"
        }
        ExportError::BrokenChain { .. } | ExportError::Malformed { .. } => {
            "ligne comptée dans le fichier ; la signature est bonne : le journal était déjà altéré quand il a été exporté"
        }
    };
    Ok((2, format!("ÉCART : {error} ; {why}")))
}

/// Réglages de l'empreinte d'audit, vérifiés avant de lancer la moindre tâche : adresse, secrets, pool de lecture.
fn audit_anchor_setup(config: &Config, credentials_dir: Option<PathBuf>) -> Result<Option<AnchorSetup>> {
    let Some(to) = config.audit_anchor_to.as_deref() else { return Ok(None) };
    let to = EmailAddress::parse(to).context("audit_anchor_to : adresse email invalide")?;
    let dir = credentials_dir.context("audit_anchor_to : $CREDENTIALS_DIRECTORY (secrets systemd) exigé")?;
    anyhow::ensure!(optional_secret("db_ro_password")?.is_some(), "audit_anchor_to : secret « db_ro_password » exigé");
    Ok(Some((to, dir, read_only_pool(config)?)))
}

type AnchorSetup = (EmailAddress, PathBuf, sqlx::PgPool);

/// Lance une tâche de fond sous surveillance (P1-T18) : morte, elle est journalisée puis relancée, jusqu'à l'arrêt.
/// `start` reçoit à chaque lancement sa propre copie de la pause interrompue par l'arrêt, qui bat sous le nom de la tâche
/// (P1-T18b). L'attente avant une relance, elle, ne bat pas : une tâche qui meurt à chaque relance avant d'avoir fait un
/// tour finit muette. Sans objet (ou arrêtée), la tâche est retirée des battements ; les boucles nommées à l'intérieur
/// d'une tâche (`StopPause::named`) ne le sont pas, ce qui est sans effet : elles ne finissent qu'à l'arrêt du processus.
fn spawn_supervised<F, Fut>(name: &'static str, mut start: F, pause: StopPause) -> tokio::task::JoinHandle<()>
where
    F: FnMut(StopPause) -> Fut + Send + 'static,
    Fut: Future<Output = Exit> + Send + 'static,
{
    let task_pause = pause.named(name);
    let beat = task_pause.beat.clone();
    tokio::spawn(async move {
        jobs::supervise::supervise(name, move || start(task_pause.clone()), pause).await;
        if let Some(beat) = beat {
            beat.retire();
        }
    })
}

/// Une panique ne laisse au journal que l'endroit du code, en JSON comme le reste. Le message par défaut de Rust, lui,
/// part en texte libre sur la sortie d'erreur et peut citer la valeur fautive : un morceau d'email, une adresse.
fn log_panics_without_payload() {
    std::panic::set_hook(Box::new(|info| {
        let location = info.location().map(|at| format!("{}:{}", at.file(), at.line()));
        if tracing::dispatcher::has_been_set() {
            tracing::error!(location, "panique");
        } else {
            // Avant le démarrage des journaux (lecture de la configuration) : l'endroit seul, sur la sortie d'erreur.
            let _ = writeln!(std::io::stderr(), "panique : {}", location.unwrap_or_default());
        }
    }));
}

/// Invite le premier admin : refusé dès qu'un agent existe. Le lien (qui contient le jeton) est affiché une seule fois,
/// seul sur la sortie standard, jamais dans les journaux (sortie d'erreur) ; seule son empreinte est enregistrée.
async fn bootstrap_admin(config: &Config, email: &str) -> Result<()> {
    let email = EmailAddress::parse(email).context("adresse email invalide")?;
    let origin = web::PublicOrigin::parse(&config.public_origin)?;
    let micros = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros())?;
    let now = Timestamp::from_unix_micros(micros)?;
    let mut conn = PgConnection::connect_with(&database_options(config, "db_password")?)
        .await
        .context("connexion à la base impossible")?;
    let (token, hash) = web::invitation::new_invitation_token()?;
    store::invitations::create_bootstrap(&mut conn, &hash, &email, now).await.context("invitation refusée")?;
    tracing::info!("invitation du premier admin créée");
    // `writeln!` plutôt que `println!` : une sortie fermée donne une erreur, jamais une panique (l'invitation est déjà créée).
    writeln!(std::io::stdout(), "{}/invitation/{}", origin.as_str(), token.as_str()).context("lien non affiché")?;
    Ok(())
}

/// Nomme (`add`) ou retire un propriétaire (G9) : seulement ici, sur le serveur, jamais par une route. Écrit au journal
/// d'audit et annoncé à l'administration par `store::owners` ; le dernier propriétaire actif n'est jamais retiré.
async fn owner_change(config: &Config, email: &str, add: bool) -> Result<String> {
    let email = EmailAddress::parse(email).context("adresse email invalide")?;
    let micros = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros())?;
    let now = Timestamp::from_unix_micros(micros)?;
    let mut conn = PgConnection::connect_with(&database_options(config, "db_password")?)
        .await
        .context("connexion à la base impossible")?;
    let (result, done) = if add {
        (store::owners::name(&mut conn, &email, now).await, "nommé propriétaire")
    } else {
        (store::owners::remove(&mut conn, &email, now).await, "n'est plus propriétaire (administrateur)")
    };
    let agent = result.context("changement refusé")?;
    tracing::info!(add, "propriétaire changé");
    Ok(format!("compte {agent} {done}"))
}

/// Remet à zéro l'accès d'un compte actif (passkeys et codes perdus, ou compte volé) : seulement ici, sur le serveur.
/// Le lien, qui contient le code, est affiché comme celui du premier admin : une seule fois, seul sur la sortie
/// standard, jamais dans les journaux.
async fn agent_reset(config: &Config, email: &str) -> Result<()> {
    let email = EmailAddress::parse(email).context("adresse email invalide")?;
    let origin = web::PublicOrigin::parse(&config.public_origin)?;
    let micros = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros())?;
    let now = Timestamp::from_unix_micros(micros)?;
    let mut conn = PgConnection::connect_with(&database_options(config, "db_password")?)
        .await
        .context("connexion à la base impossible")?;
    let (link, code) =
        web::recovery_code::AccessResetLink::generate(&origin).context("aléa du système indisponible")?;
    store::access_reset::reset(&mut conn, &email, &code, now).await.context("remise à zéro refusée")?;
    tracing::info!("accès d'un compte remis à zéro");
    writeln!(std::io::stdout(), "{}", link.as_str()).context("lien non affiché : relancer la commande")?;
    Ok(())
}

/// L'adresse d'une ligne de l'entrée standard (`--email -`) : elle ne paraît ni dans `ps` ni dans l'historique du shell.
fn email_from(input: impl BufRead) -> Result<Who> {
    let mut line = String::new();
    // Un octet de trop : une adresse trop longue est refusée, pas coupée en une autre.
    input
        .take(u64::try_from(limits::EMAIL_MAX_BYTES)?.saturating_add(1))
        .read_line(&mut line)
        .context("adresse illisible")?;
    Ok(Who::Email(EmailAddress::parse(line.trim_end()).context("adresse email invalide")?))
}

/// Export des données d'un contact (P2-T8b3) dans un dossier neuf. La ligne rendue ne porte que des nombres.
async fn contact_export(config: &Config, who: &Who, prefix: &ConversationPrefix, dir: &Path) -> Result<String> {
    let blob_dir = config.blob_dir.as_deref().context("blob_dir absent de la configuration : fichiers introuvables")?;
    let blobs = store::blobs::FsBlobStore::open(blob_dir).context("stockage des fichiers illisible")?;
    let micros = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros())?;
    let now = Timestamp::from_unix_micros(micros)?;
    let mut conn = PgConnection::connect_with(&database_options(config, "db_password")?)
        .await
        .context("connexion à la base impossible")?;
    let cap = domain::authz::CanExportPerson::for_server_command();
    let target = Target { dir, bounds: Bounds::default() };
    let done = store::contact_export::export(&mut conn, &blobs, &cap, who, prefix, target, now)
        .await
        .context("export refusé")?;
    tracing::info!(messages = done.messages, files = done.files, missing = done.missing, "contact exporté");
    Ok(format!(
        "contact {} exporté : {} message(s), {} fichier(s), {} contenu(s) expiré(s) ou absent(s) ; laissé de côté : {} \
         note(s) interne(s), {} réponse(s) parties ailleurs, {} revenue(s) ou refusée(s)",
        done.contact, done.messages, done.files, done.missing, done.notes, done.replies, done.returned
    ))
}

/// Marche parallèle (P2-T10a) : coupe (`parallel`) ou rallume (`live`) l'envoi des réponses d'une boîte, avec l'audit,
/// et retient ce qui attendait encore. Une réponse retenue ne part jamais plus tard. Couper l'envoi quand des réponses
/// attendent est refusé (leur nombre est dit) sauf avec `--force` (`Waiting::Hold`).
async fn send_mode_change(config: &Config, address: &str, mode: SendMode, waiting: Waiting) -> Result<String> {
    let address = EmailAddress::parse(address).context("adresse email invalide")?;
    let micros = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros())?;
    let now = Timestamp::from_unix_micros(micros)?;
    let mut conn = PgConnection::connect_with(&database_options(config, "db_password")?)
        .await
        .context("connexion à la base impossible")?;
    let change = store::send_mode::set(&mut conn, &address, mode, waiting, now).await.context("changement refusé")?;
    tracing::info!(mode = mode.as_str(), held = change.held, "mode d'envoi changé");
    let done = match mode {
        SendMode::Parallel => "marche parallèle : aucune réponse ne part",
        SendMode::Live => "envoi rallumé : les nouvelles réponses partent",
    };
    Ok(format!("boîte {} : {done} ; {} réponse(s) retenue(s), elles ne partiront pas", change.mailbox, change.held))
}

/// Sous systemd (`$CREDENTIALS_DIRECTORY` défini), le fichier est exigé, sans repli sur la variable d'environnement :
/// celle-ci est lisible dans `/proc/<pid>/environ` et héritée par les processus enfants. Elle sert au développement.
fn secret_from(name: &str, credentials_dir: Option<PathBuf>, env_value: Option<String>) -> Result<String> {
    let Some(dir) = credentials_dir else { return env_value.context("secret absent") };
    let file = std::fs::File::open(dir.join(name)).context("fichier de secret absent ou illisible")?;
    let mut value = String::new();
    file.take(u64::try_from(limits::SECRET_FILE_MAX_BYTES)? + 1)
        .read_to_string(&mut value)
        .context("secret illisible")?;
    anyhow::ensure!(value.len() <= limits::SECRET_FILE_MAX_BYTES, "fichier de secret trop long");
    Ok(value.trim().to_owned())
}

const USAGE: &str = "usage : app [config.toml] | app bootstrap-admin --email <adresse> [config.toml] \
                     | app owner-add --email <adresse> [config.toml] | app owner-remove --email <adresse> [config.toml] \
                     | app agent-reset --email <adresse> [config.toml] \
                     | app mailbox-send-mode --address <adresse> parallel [--force]|live [config.toml] \
                     | app migrate [--bootstrap <superutilisateur>] [config.toml] \
                     | app contact-export --contact <identifiant>|--email <adresse ou -> --out <dossier> [config.toml] \
                     | app import-all --from <dossier> [config.toml] \
                     | app articles-import --email <adresse> --from <dossier> [config.toml] \
                     | app responses-import --email <adresse> --from <dossier> [config.toml] \
                     | app images-retry [config.toml] \
                     | app update-due [config.toml] \
                     | app update-seen none|<version> ordinary|security alone|by-hand [config.toml] \
                     | app audit-check <ligne> <empreinte> [config.toml] \
                     | app audit-file [--after <empreinte>] [config.toml] < <fichier exporté> \
                     | app bot-first-version --languages <fr,ar,…> --digest <empreinte relue> [config.toml]";

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Serve,
    BootstrapAdmin(String),
    OwnerAdd(String),
    OwnerRemove(String),
    AgentReset(String),
    MailboxSendMode(String, SendMode, Waiting),
    /// Sans contact : l'adresse se lit sur l'entrée standard.
    ContactExport(Option<Who>, PathBuf),
    ImportAll(PathBuf),
    ArticlesImport(String, PathBuf),
    ResponsesImport(String, PathBuf),
    Migrate,
    MigrateBootstrap(String),
    AuditCheck(store::audit_anchor::Head),
    /// Empreinte où finit le fichier précédent ; `None` pour un fichier qui part du début du journal.
    AuditFile(Option<[u8; 32]>),
    ImagesRetry,
    UpdateDue,
    /// `None` : aucune version plus récente.
    UpdateSeen(Option<Update>),
    BotFirstVersion(Vec<Locale>, store::bot_review::ContentDigest),
}

/// Ligne de commande : `[config]`, `bootstrap-admin --email <adresse> [config]` ou `migrate [--bootstrap <rôle>] [config]`.
fn parse_args(args: &[String]) -> Result<(Command, PathBuf)> {
    let (command, rest) = match args {
        [command, rest @ ..] if command == "bootstrap-admin" => match rest {
            [flag, email, rest @ ..] if flag == "--email" => (Command::BootstrapAdmin(email.clone()), rest),
            _ => anyhow::bail!(USAGE),
        },
        [command, rest @ ..] if command == "owner-add" || command == "owner-remove" => match rest {
            [flag, email, rest @ ..] if flag == "--email" && command == "owner-add" => {
                (Command::OwnerAdd(email.clone()), rest)
            }
            [flag, email, rest @ ..] if flag == "--email" => (Command::OwnerRemove(email.clone()), rest),
            _ => anyhow::bail!(USAGE),
        },
        [command, rest @ ..] if command == "agent-reset" => match rest {
            [flag, email, rest @ ..] if flag == "--email" => (Command::AgentReset(email.clone()), rest),
            _ => anyhow::bail!(USAGE),
        },
        [command, rest @ ..] if command == "mailbox-send-mode" => match rest {
            [flag, address, mode, force, rest @ ..]
                if flag == "--address" && mode == "parallel" && force == "--force" =>
            {
                (Command::MailboxSendMode(address.clone(), SendMode::Parallel, Waiting::Hold), rest)
            }
            [flag, address, mode, rest @ ..] if flag == "--address" => (
                Command::MailboxSendMode(address.clone(), SendMode::parse(mode).context(USAGE)?, Waiting::Refuse),
                rest,
            ),
            _ => anyhow::bail!(USAGE),
        },
        [command, rest @ ..] if command == "contact-export" => match rest {
            [flag, who, out, dir, rest @ ..] if out == "--out" && !dir.starts_with('-') => {
                let who = match flag.as_str() {
                    "--contact" => {
                        Some(Who::Contact(ContactId::parse(who).context("identifiant de contact mal formé")?))
                    }
                    "--email" if who == "-" => None,
                    "--email" => Some(Who::Email(EmailAddress::parse(who).context("adresse email invalide")?)),
                    _ => anyhow::bail!(USAGE),
                };
                (Command::ContactExport(who, PathBuf::from(dir)), rest)
            }
            _ => anyhow::bail!(USAGE),
        },
        [command, rest @ ..] if command == "import-all" => match rest {
            [flag, dir, rest @ ..] if flag == "--from" && !dir.starts_with('-') => {
                (Command::ImportAll(PathBuf::from(dir)), rest)
            }
            _ => anyhow::bail!(USAGE),
        },
        [command, rest @ ..] if command == "articles-import" || command == "responses-import" => match rest {
            [flag, email, from, dir, rest @ ..] if flag == "--email" && from == "--from" && !dir.starts_with('-') => {
                let (email, dir) = (email.clone(), PathBuf::from(dir));
                let articles = command == "articles-import";
                (
                    if articles { Command::ArticlesImport(email, dir) } else { Command::ResponsesImport(email, dir) },
                    rest,
                )
            }
            _ => anyhow::bail!(USAGE),
        },
        [command, flag, role, rest @ ..] if command == "migrate" && flag == "--bootstrap" && !role.starts_with('-') => {
            (Command::MigrateBootstrap(role.clone()), rest)
        }
        [command, rest @ ..] if command == "migrate" => (Command::Migrate, rest),
        [command, rest @ ..] if command == "images-retry" => (Command::ImagesRetry, rest),
        [command, rest @ ..] if command == "update-due" => (Command::UpdateDue, rest),
        [command, none, rest @ ..] if command == "update-seen" && none == "none" => (Command::UpdateSeen(None), rest),
        [command, release, content, install, rest @ ..] if command == "update-seen" => {
            let update = Update {
                release: Release::parse(release)?,
                content: match content.as_str() {
                    "ordinary" => Content::Ordinary,
                    "security" => Content::Security,
                    _ => anyhow::bail!(USAGE),
                },
                install: match install.as_str() {
                    "alone" => Install::Alone,
                    "by-hand" => Install::ByHand,
                    _ => anyhow::bail!(USAGE),
                },
            };
            (Command::UpdateSeen(Some(update)), rest)
        }
        [command, ..] if command == "update-seen" => anyhow::bail!(USAGE),
        [command, rest @ ..] if command == "audit-check" => match rest {
            [seq, hash, rest @ ..] => {
                let head = store::audit_anchor::Head::parse(seq, hash).context("ligne ou empreinte mal formée")?;
                (Command::AuditCheck(head), rest)
            }
            _ => anyhow::bail!(USAGE),
        },
        [command, flag, hash, rest @ ..] if command == "audit-file" && flag == "--after" => {
            let head = store::audit_anchor::Head::parse("1", hash).context("empreinte mal formée")?;
            (Command::AuditFile(Some(head.hash)), rest)
        }
        [command, rest @ ..] if command == "audit-file" => (Command::AuditFile(None), rest),
        [command, rest @ ..] if command == "bot-first-version" => match rest {
            [flag, codes, digest_flag, digest, rest @ ..] if flag == "--languages" && digest_flag == "--digest" => {
                let served = codes.split(',').map(Locale::parse).collect::<Result<Vec<_>, _>>();
                let served = served.context("langues : codes séparés par des virgules (fr,ar,en)")?;
                let seen = store::bot_review::ContentDigest::parse_hex(digest)
                    .context("empreinte : 64 caractères hexadécimaux minuscules")?;
                (Command::BotFirstVersion(served, seen), rest)
            }
            _ => anyhow::bail!(USAGE),
        },
        _ => (Command::Serve, args),
    };
    match rest {
        [] => Ok((command, PathBuf::from("config.toml"))),
        [path] if !path.starts_with('-') => Ok((command, PathBuf::from(path))),
        _ => anyhow::bail!(USAGE),
    }
}

async fn shutdown_signal() {
    let ctrl_c = tokio::signal::ctrl_c();
    match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        Ok(mut term) => tokio::select! { _ = ctrl_c => {}, _ = term.recv() => {} },
        Err(_) => drop(ctrl_c.await),
    }
}

/// Filtre des journaux : `level` partout, mais au plus `warn` pour webauthn-rs, qui journalise l'état des cérémonies
/// (défis, identifiants) en `debug`, et pour sqlx, quel que soit `log_level` (relecture P0, B2). Les lignes de sqlx sur
/// ses requêtes (`sqlx::query`) ne s'écrivent jamais : même en `warn`, une requête lente y recopie son texte SQL.
fn log_filter(level: Level) -> Targets {
    let quiet = LevelFilter::from_level(level.min(Level::WARN));
    Targets::new().with_default(level).with_targets([
        ("webauthn_rs_core", quiet),
        ("webauthn_rs", quiet),
        ("sqlx", quiet),
        (SQL_TARGET, LevelFilter::OFF),
    ])
}

/// Cible sous laquelle sqlx signale chaque requête SQL finie.
const SQL_TARGET: &str = "sqlx::query";

/// Porte la durée de chaque requête SQL finie à `note` (le compte de la requête web ou du passage en cours, P2-T19). De l'événement
/// de sqlx, seule la durée est lue : jamais le texte de la requête.
struct QueryTally(fn(std::time::Duration));

/// Ne garde que le champ `elapsed_secs` d'un événement.
struct Elapsed(Option<f64>);

impl tracing::field::Visit for Elapsed {
    fn record_f64(&mut self, field: &tracing::field::Field, value: f64) {
        if field.name() == "elapsed_secs" {
            self.0 = Some(value);
        }
    }

    fn record_debug(&mut self, _: &tracing::field::Field, _: &dyn std::fmt::Debug) {}
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for QueryTally {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        if event.metadata().target() == SQL_TARGET {
            let mut elapsed = Elapsed(None);
            event.record(&mut elapsed);
            let seconds = elapsed.0.unwrap_or_default();
            (self.0)(std::time::Duration::try_from_secs_f64(seconds).unwrap_or_default());
        }
    }
}

/// Journal du service : les lignes écrites suivent `log_filter`, au plus bavard en `info` comme pour les autres
/// commandes (`log_level = "debug"` n'écrit rien de plus) ; à côté, `QueryTally` reçoit les événements de sqlx sur ses
/// requêtes, lentes ou non, pour les compter sans rien en écrire.
fn serve_logs<W>(level: Level, writer: W, note: fn(std::time::Duration)) -> impl tracing::Subscriber + Send + Sync
where
    W: for<'writer> tracing_subscriber::fmt::MakeWriter<'writer> + Send + Sync + 'static,
{
    use tracing_subscriber::Layer;
    let lines = tracing_subscriber::fmt::layer().json().with_current_span(true).with_writer(writer);
    let queries = QueryTally(note).with_filter(Targets::new().with_target(SQL_TARGET, Level::DEBUG));
    tracing_subscriber::registry().with(lines.with_filter(log_filter(level.min(Level::INFO)))).with(queries)
}

/// Fait tourner `work` jusqu'au bout, puis laisse au plus `grace` aux travaux bloquants (disque, échange avec `render`) :
/// `#[tokio::main]` les attendrait sans limite. Coupés, ils sont repris au redémarrage comme après une panne.
fn run_then_quit<T>(work: impl Future<Output = Result<T>>, grace: Duration) -> Result<T> {
    let runtime = tokio::runtime::Runtime::new().context("démarrage impossible")?;
    let result = runtime.block_on(work);
    runtime.shutdown_timeout(grace);
    result
}

/// Délai laissé à la tâche `name` pour finir, à l'arrêt : celle qui envoie peut avoir une session SMTP en cours.
fn shutdown_grace(name: &str) -> Duration {
    if name == SEND_TASK { limits::SEND_SHUTDOWN_GRACE } else { limits::INGEST_SHUTDOWN_GRACE }
}

/// Attend la fin des tâches de fond et rend le nom de celles qui tournent encore. Leurs délais courent ensemble, depuis
/// l'appel : l'attente totale est le plus long, pas leur somme. Une tâche qu'on n'attend plus est coupée à la fin du processus, comme par
/// une panne (chaque tâche est écrite pour reprendre après une coupure).
async fn finish_tasks(
    tasks: Vec<(&'static str, tokio::task::JoinHandle<()>)>,
    grace: impl Fn(&str) -> Duration,
) -> Vec<&'static str> {
    let (start, mut cut) = (tokio::time::Instant::now(), Vec::new());
    for (name, task) in tasks {
        if tokio::time::timeout_at(start + grace(name), task).await.is_err() {
            tracing::warn!(
                task = name,
                "tâche de fond encore en cours à l'arrêt, plus attendue : coupée à la fin du processus"
            );
            cut.push(name);
        }
    }
    cut
}

/// Sert les pages jusqu'à l'arrêt demandé, puis laisse au plus `grace` aux requêtes en cours.
async fn serve_until_stopped(
    server: impl Future<Output = std::io::Result<()>>,
    mut stopped: tokio::sync::watch::Receiver<bool>,
    grace: Duration,
) -> Result<()> {
    let overdue = async {
        let _ = stopped.wait_for(|stopped| *stopped).await;
        tokio::time::sleep(grace).await;
    };
    tokio::select! {
        served = server => served.context("arrêt sur erreur"),
        () = overdue => {
            tracing::warn!("requêtes web encore en cours à l'arrêt, plus attendues : coupées à la fin du processus");
            Ok(())
        }
    }
}

/// Tâche d'envoi des réponses et des annonces, au même nom que dans `/tasksz`.
const SEND_TASK: &str = "envoi";

fn main() -> Result<ExitCode> {
    // `args_os` : un argument qui n'est pas en UTF-8 donne une erreur, jamais une panique.
    let args = std::env::args_os().skip(1).map(std::ffi::OsString::into_string).collect::<Result<Vec<_>, _>>();
    let args = args.map_err(|_| anyhow::anyhow!("argument illisible (UTF-8 attendu)"))?;
    run_then_quit(run(args), limits::BLOCKING_SHUTDOWN_GRACE)
}

/// Le programme, avec ses arguments (sans son nom).
async fn run(args: Vec<String>) -> Result<ExitCode> {
    let (command, path) = parse_args(&args)?;
    log_panics_without_payload();
    let text = std::fs::read_to_string(&path).with_context(|| format!("configuration {} illisible", path.display()))?;
    let (config, level, conversation_prefix, client_ip) = parse_config(&text)?;
    let logs = tracing_subscriber::fmt().json().with_current_span(true);
    match command {
        Command::BootstrapAdmin(email) => {
            // Journaux sur la sortie d'erreur : la sortie standard ne porte que le lien (qui contient le jeton).
            logs.with_writer(std::io::stderr).finish().with(log_filter(level)).init();
            return bootstrap_admin(&config, &email).await.map(|()| ExitCode::SUCCESS);
        }
        Command::OwnerAdd(ref email) | Command::OwnerRemove(ref email) => {
            logs.with_writer(std::io::stderr).finish().with(log_filter(level)).init();
            let line = owner_change(&config, email, matches!(command, Command::OwnerAdd(_))).await?;
            writeln!(std::io::stdout(), "{line}").context("résultat non affiché")?;
            return Ok(ExitCode::SUCCESS);
        }
        Command::AgentReset(email) => {
            logs.with_writer(std::io::stderr).finish().with(log_filter(level)).init();
            return agent_reset(&config, &email).await.map(|()| ExitCode::SUCCESS);
        }
        Command::MailboxSendMode(ref address, mode, waiting) => {
            logs.with_writer(std::io::stderr).finish().with(log_filter(level)).init();
            let line = send_mode_change(&config, address, mode, waiting).await?;
            writeln!(std::io::stdout(), "{line}").context("résultat non affiché")?;
            return Ok(ExitCode::SUCCESS);
        }
        Command::ContactExport(who, ref dir) => {
            logs.with_writer(std::io::stderr).finish().with(log_filter(level)).init();
            let who = who.map_or_else(|| email_from(std::io::stdin().lock()), Ok)?;
            let line = contact_export(&config, &who, &conversation_prefix, dir).await?;
            writeln!(std::io::stdout(), "{line}").context("résultat non affiché")?;
            return Ok(ExitCode::SUCCESS);
        }
        Command::ImportAll(ref dir) => {
            logs.with_writer(std::io::stderr).finish().with(log_filter(level)).init();
            let line = import_all(&config, dir).await?;
            writeln!(std::io::stdout(), "{line}").context("résultat non affiché")?;
            return Ok(ExitCode::SUCCESS);
        }
        Command::ArticlesImport(ref email, ref dir) | Command::ResponsesImport(ref email, ref dir) => {
            logs.with_writer(std::io::stderr).finish().with(log_filter(level)).init();
            let articles = matches!(command, Command::ArticlesImport(..));
            let (report, whole) = if articles {
                articles_import(&config, email, dir).await?
            } else {
                responses_import(&config, email, dir).await?
            };
            writeln!(std::io::stdout(), "{report}").context("rapport non affiché")?;
            return Ok(if whole { ExitCode::SUCCESS } else { ExitCode::FAILURE });
        }
        Command::Migrate => {
            logs.finish().with(log_filter(level)).init();
            return migrate(&config, None).await.map(|()| ExitCode::SUCCESS);
        }
        Command::MigrateBootstrap(role) => {
            logs.finish().with(log_filter(level)).init();
            return migrate(&config, Some(&role)).await.map(|()| ExitCode::SUCCESS);
        }
        Command::ImagesRetry => {
            logs.with_writer(std::io::stderr).finish().with(log_filter(level)).init();
            let count = images_retry(&config).await?;
            writeln!(std::io::stdout(), "{count} image(s) remise(s) en attente de copie")
                .context("résultat non affiché")?;
            return Ok(ExitCode::SUCCESS);
        }
        Command::UpdateDue | Command::UpdateSeen(_) => {
            logs.with_writer(std::io::stderr).finish().with(log_filter(level)).init();
            writeln!(std::io::stdout(), "{}", update_answer(&config, &command).await?)
                .context("réponse non affichée")?;
            return Ok(ExitCode::SUCCESS);
        }
        Command::AuditCheck(head) => {
            logs.with_writer(std::io::stderr).finish().with(log_filter(level)).init();
            let (code, line) = audit_check_report(audit_check(&config, &head).await?, head.seq);
            writeln!(std::io::stdout(), "{line}").context("résultat non affiché")?;
            return Ok(ExitCode::from(code));
        }
        Command::AuditFile(after) => {
            logs.with_writer(std::io::stderr).finish().with(log_filter(level)).init();
            let secret = secret("ip_hash_key").context("NON VÉRIFIÉ : secret « ip_hash_key » illisible")?;
            let key = store::audit::AuditExportKey::derive_from_hex(&secret).context("NON VÉRIFIÉ : secret refusé")?;
            let (code, line) = audit_file(std::io::stdin().lock(), &key, after)?;
            writeln!(std::io::stdout(), "{line}").context("résultat non affiché")?;
            return Ok(ExitCode::from(code));
        }
        Command::BotFirstVersion(served, seen) => {
            logs.with_writer(std::io::stderr).finish().with(log_filter(level)).init();
            // Première version du bot (BOT §6) : à partir des changements en attente, une seule fois, bot arrêté ; refusée si
            // le contenu n'est plus celui que l'équipe a relu (empreinte donnée).
            let micros = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros())?;
            let mut conn = PgConnection::connect_with(&database_options(&config, "db_password")?)
                .await
                .context("connexion à la base impossible")?;
            let allowed = store::links::in_force(&mut conn, &allowed_links(&config)?).await?;
            let number = store::bot_review::first_version(
                &mut conn,
                &served,
                &seen,
                &allowed,
                Timestamp::from_unix_micros(micros)?,
            )
            .await
            .context("première version refusée")?;
            tracing::info!(version = number, "première version du bot créée");
            writeln!(std::io::stdout(), "version {number} créée ; le bot reste arrêté")
                .context("résultat non affiché")?;
            return Ok(ExitCode::SUCCESS);
        }
        Command::Serve => serve_logs(level, std::io::stdout, store::tally::note_query).init(),
    }

    // Réglages des échéances lus avant de lancer la moindre tâche : un réglage refusé arrête `app` tout de suite, au
    // lieu de faire relancer en boucle une tâche par le superviseur (relecture de la PR 291).
    let delays = auto_delays(&config)?;
    tracing::info!(
        auto_resolve_secs = delays.resolve_after().as_secs(),
        auto_close_secs = delays.close_after().as_secs(),
        auto_close = config.auto_close,
        "délais d'auto-résolution et d'auto-clôture (valeurs de départ, sauf réglage dans l'application)"
    );
    let cluster = config.cluster.as_ref().map(|c| web::Cluster::new(&c.namespace, &c.secret)).transpose();
    let cluster = cluster.context("cluster")?;
    let retention = retention(&config)?;
    match retention {
        Some(set) => tracing::info!(
            mode = ?set.mode(),
            raw_secs = set.raw().map(|keep| keep.as_secs()),
            sent_file_secs = set.sent_files().map(|keep| keep.as_secs()),
            "durées de conservation (valeurs de départ, sauf réglage dans l'application)"
        ),
        None => tracing::info!("aucune durée de conservation dans la configuration"),
    }
    // Valeurs du serveur, tant que l'équipe n'en a pas enregistré d'autres depuis l'application (P2-T8a).
    let live = Live::new(ServiceSettings {
        delays,
        close: auto_close(&config),
        sla: sla_policy(&config)?,
        cancel: reply_cancel(&config)?,
        retention,
        ..ServiceSettings::default()
    })
    .with_ground(mail_ground(&config, credentials_dir().as_deref())?);
    let antivirus = antivirus_socket(&config)?;
    let help = help_center(&config)?;
    let (contact_form, form_ground) = (contact_form(&config)?, Some(form_ground(&config)?));
    let bot = bot_source(&config)?;
    let bot_second = bot_second_person(&config)?;
    if let Some(warning) = weakened(bot_second) {
        tracing::warn!("{warning}");
    }
    let settings = web::Settings {
        public_origin: web::PublicOrigin::parse(&config.public_origin)?,
        csrf_key: web::CsrfKey::from_hex(&secret("csrf_key")?)?,
        csrf_key_previous: optional_secret("csrf_key_previous")?.map(|key| web::CsrfKey::from_hex(&key)).transpose()?,
        client_ip,
        ip_hash_key: web::IpHashKey::from_hex(&secret("ip_hash_key")?)?,
        conversation_prefix,
        allowed_links: allowed_links(&config)?,
        reply_cancel: live.get().cancel,
        sla: live.get().sla,
    };
    let options = database_options(&config, "db_password")?;
    check_role_at_startup(options.clone()).await?;
    // Chaque nouvelle connexion revérifie le rôle (après un démarrage sans base, par exemple).
    // Deux groupes de connexions (audit du 9 déc. 2026, M9) : le web, et les tâches de fond.
    let jobs_pool = store::setup::jobs_pool_options().connect_lazy_with(options.clone());
    let pool = store::setup::app_pool_options().connect_lazy_with(options);
    let drafter = drafter(&config, &jobs_pool)?;
    let drafts_with = drafter.as_ref().map(|drafter| ai_model(drafter.profile.clone()));
    check_mailboxes_at_startup(&pool, &config).await?;
    check_privacy_at_startup(&pool, &config).await?;
    // Avant la première page : un centre d'aide éteint à l'écran ne se montre pas, même un instant.
    if let Err(error) = live.reload(&pool).await {
        live.hold();
        tracing::warn!(%error, "réglages non lus au démarrage : centre d'aide, bot, formulaire et envoi fermés en attendant");
    }
    log_help_center(live.site().help.unwrap_or(help));
    tracing::info!(outgoing = ?live.outgoing(), "envoi des emails");
    if live.ground().is_some_and(|ground| ground.is_elsewhere(live.decided().0.as_ref())) {
        tracing::warn!(
            "envoi réglé à une autre adresse publique : rien ne part avant qu'un propriétaire l'enregistre à nouveau"
        );
    }
    // Version du bot contrôlée au démarrage (BOT §8, X38) : réécrite en base ou lien sorti de la liste, le bot est arrêté
    // avec une alerte. Le journal d'audit se lit avec `app_ro` quand son secret est là ; sinon, empreintes seules. Comme
    // le contrôle du rôle, une base injoignable n'empêche pas le service de démarrer : avertissement seulement.
    let bot_check: Result<store::bot_live::Loaded> = async {
        let now =
            Timestamp::from_unix_micros(i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros())?)?;
        let mut conn = pool.acquire().await.context("base injoignable")?;
        // Base restaurée (X39) : le bot démarre arrêté. Un échec n'empêche pas le contrôle de la version.
        match store::bot_live::check_instance(&mut conn, now).await {
            Ok(found) => tracing::info!(resultat = ?found, "contrôle de l'instance de la base"),
            Err(error) => tracing::warn!(erreur = %error, "contrôle de l'instance de la base impossible"),
        }
        let ro = optional_secret("db_ro_password")?.map(|_| read_only_pool(&config)).transpose()?;
        let mut reader = match &ro {
            Some(ro) => Some(ro.acquire().await.context("journal d'audit illisible")?),
            None => None,
        };
        if reader.is_none() {
            tracing::warn!("contrôle du bot sans journal d'audit (secret db_ro_password absent) : empreintes seules");
        }
        let links = store::links::in_force(&mut conn, &settings.allowed_links).await?;
        Ok(store::bot_live::check_on_load(&mut conn, reader.as_deref_mut(), &links, now).await?)
    }
    .await;
    match bot_check {
        Ok(loaded) => tracing::info!(resultat = ?loaded, "contrôle de la version du bot"),
        Err(error) => tracing::warn!(erreur = %error, "contrôle de la version du bot impossible"),
    }
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let beats = Heartbeats::default();
    let stopping = stopped.clone();
    let pause = StopPause { stop: stopped, beats: beats.clone(), beat: None };
    let anchor = audit_anchor_setup(&config, credentials_dir())?
        .map(|(to, dir, ro)| (to, dir, ro, jobs_pool.clone(), pause.clone()));
    let mut tasks = Vec::new();
    let erasure = Arc::new(jobs::erasure::Verdict::default());
    let reception = Arc::new(jobs::reception::Verdict::default());
    {
        let (pool, dir, erasure) = (jobs_pool.clone(), config.blob_dir.clone(), erasure.clone());
        let missing = Arc::clone(&reception);
        let start = move |pause| ingest(pool.clone(), dir.clone(), erasure.clone(), missing.clone(), pause);
        tasks.push(("releve", spawn_supervised("releve", start, pause.clone())));
    }
    let sending = Arc::new(jobs::outbox::Verdict::default());
    // Les tâches d'envoi attendent l'écran (P2-T37b), sauf si le serveur les a verrouillées. Sans lire les boîtes : la clé est
    // exigée de toute façon, et une base absente ne doit pas empêcher de démarrer.
    let unlocked = live.ground().is_some_and(|ground| ground.lock.is_none());
    if let Some(dir) = credentials_dir().filter(|_| unlocked) {
        let keys = Arc::new(reply_keys(&[], Some(&dir))?.context("secret « reply_key » exigé")?);
        let prefix = settings.conversation_prefix.clone();
        let origin = settings.public_origin.as_str().to_owned();
        {
            let (pool, dirs) = (jobs_pool.clone(), (dir.clone(), config.blob_dir.clone()));
            let (keys, prefix, live) = (keys.clone(), prefix.clone(), live.clone());
            let start = move |pause| {
                settle_unknown(pool.clone(), dirs.clone(), keys.clone(), prefix.clone(), live.clone(), pause)
            };
            tasks.push(("controle_envoyes", spawn_supervised("controle_envoyes", start, pause.clone())));
        }
        {
            let (pool, dir, keys, prefix) = (jobs_pool.clone(), dir.clone(), keys.clone(), prefix.clone());
            let from = (origin.clone(), live.clone());
            let start =
                move |pause| send_acks(pool.clone(), dir.clone(), keys.clone(), prefix.clone(), from.clone(), pause);
            tasks.push(("accuses", spawn_supervised("accuses", start, pause.clone())));
        }
        let (pool, dirs) = (jobs_pool.clone(), (dir, config.blob_dir.clone()));
        let (from, sending) = ((origin, live.clone()), sending.clone());
        let start = move |pause| {
            let (from, sending) = (from.clone(), sending.clone());
            send_replies(pool.clone(), dirs.clone(), keys.clone(), prefix.clone(), from, sending, pause)
        };
        tasks.push((SEND_TASK, spawn_supervised("envoi", start, pause.clone())));
    }
    let verdict = Arc::new(jobs::canary::Verdict::default());
    if let Some(dir) = credentials_dir() {
        let (pool, verdict, live) = (jobs_pool.clone(), verdict.clone(), live.clone());
        let start = move |pause| canary(pool.clone(), dir.clone(), live.clone(), verdict.clone(), pause);
        tasks.push(("canari", spawn_supervised("canari", start, pause.clone())));
    }
    // Rapprochement : toujours en service quand les secrets des boîtes sont lisibles (sans eux, aucune boîte n'est
    // relevée non plus) ; il ne fait que lire la boîte.
    let reconciled = Arc::new(jobs::reconcile::Verdict::default());
    if let Some(dir) = credentials_dir() {
        let (pool, secrets, verdict) = (jobs_pool.clone(), dir.clone(), reconciled.clone());
        let start = move |pause| reconcile(pool.clone(), secrets.clone(), verdict.clone(), pause);
        tasks.push(("rapprochement", spawn_supervised("rapprochement", start, pause.clone())));
        let (pool, live) = (jobs_pool.clone(), live.clone());
        let start = move |pause| archive_mail(pool.clone(), live.clone(), dir.clone(), pause);
        tasks.push(("archivage", spawn_supervised("archivage", start, pause.clone())));
    }
    {
        let (pool, live) = (jobs_pool.clone(), live.clone());
        let start = move |pause| wake_snoozed(pool.clone(), live.clone(), pause);
        tasks.push(("reveil", spawn_supervised("reveil", start, pause.clone())));
    }
    let version = running_version(&std::env::var("WAQF_VERSION").unwrap_or_default());
    if let Some(path) = config.updates_file.clone() {
        let (pool, running) = (jobs_pool.clone(), version.release());
        let start = move |pause| watch_versions(pool.clone(), path.clone(), running, pause);
        tasks.push(("versions", spawn_supervised("versions", start, pause.clone())));
    }
    let copies = match full_copies(&config, &jobs_pool)? {
        Some((send, copies)) => {
            let start = move |pause| copy_everything(copies.clone(), pause);
            tasks.push(("copie_complete", spawn_supervised("copie_complete", start, pause.clone())));
            Some(send)
        }
        None => None,
    };
    if let Some(drafter) = drafter {
        let start = move |pause| draft_with_ai(drafter.clone(), pause);
        tasks.push(("brouillons_ia", spawn_supervised("brouillons_ia", start, pause.clone())));
    }
    let changes = store::realtime::Changes::default();
    {
        let (pool, changes) = (jobs_pool.clone(), changes.clone());
        let start = move |pause| relay_changes(pool.clone(), changes.clone(), pause);
        tasks.push(("temps_reel", spawn_supervised("temps_reel", start, pause.clone())));
    }
    {
        let folders =
            Folders { blobs: config.blob_dir.clone(), render: config.render_dir.clone(), antivirus: antivirus.clone() };
        let prefix = settings.conversation_prefix.clone();
        let (erasure, live) = (erasure.clone(), live.clone());
        let start = move |pause| {
            process(jobs_pool.clone(), folders.clone(), prefix.clone(), live.clone(), erasure.clone(), pause)
        };
        tasks.push(("traitement", spawn_supervised("traitement", start, pause)));
    }
    let audit = Arc::new(jobs::audit_anchor::Verdict::default());
    if let Some((to, dir, ro, rw, pause)) = anchor {
        let (pools, audit) = ((rw, ro), audit.clone());
        let start = move |pause| audit_anchor(pools.clone(), dir.clone(), to.clone(), audit.clone(), pause);
        tasks.push(("empreinte_audit", spawn_supervised("empreinte_audit", start, pause)));
    }
    let health =
        jobs::health::Health { beats, canary: verdict, audit, reconcile: reconciled, sending, reception, erasure };
    let closing = changes.clone();
    // Copies reconstruites des pièces jointes (P1-T7c1) : sans dossier lisible, la page liste les pièces sans aperçu.
    let blobs = config.blob_dir.as_deref().and_then(|dir| match store::blobs::FsBlobStore::open(dir) {
        Ok(blobs) => {
            // Restes d'écritures coupées par l'arrêt précédent ; hors du chemin du démarrage.
            let left = blobs.clone();
            tokio::task::spawn_blocking(move || match left.sweep() {
                Ok(0) => {}
                Ok(count) => tracing::info!(count, "contenus : fichiers temporaires abandonnés effacés"),
                Err(error) => tracing::error!(%error, "contenus : fichiers temporaires non vérifiés"),
            });
            Some(Arc::new(blobs) as Arc<dyn domain::ports::BlobStore + Send + Sync>)
        }
        Err(error) => {
            tracing::error!(%error, "pièces jointes : blob_dir illisible, aucune copie servie");
            None
        }
    });
    // Chiffres de l'équipe (P2-T6b) : lus au rôle `app_ro` seulement, donc pas servis sans son secret.
    let reports = optional_secret("db_ro_password")?.map(|_| read_only_pool(&config)).transpose()?;
    if reports.is_none() {
        tracing::warn!("chiffres de l'équipe non servis : secret db_ro_password absent");
    }
    check_bot_reader(bot, reports.is_some())?;
    let clock = Arc::new(web::SystemClock);
    let shared = web::Shared { changes, service: Some(live) };
    let (ai_orders, ai_told) = ai_orders(&config, &pool)?;
    let options = web::Options {
        blobs,
        reports,
        help,
        contact_form,
        form_ground,
        bot,
        bot_second,
        copies,
        ai: drafts_with,
        ai_service: Some(ai_service(&config)?),
        ai_orders,
        ai_told,
        voice: voice(&config)?,
        antivirus: if antivirus.is_some() { web::Installed::Yes } else { web::Installed::No },
        version,
        mail_secrets: credentials_dir(),
        cluster,
        source: source(std::env::var("WAQF_SOURCE").ok().as_deref()),
    };
    let app = web::router_with_tasks(settings, pool, clock, Arc::new(health), shared, options)?;
    let listen = config.listen;
    let listener = tokio::net::TcpListener::bind(listen).await.context("écoute impossible")?;
    tracing::info!(%listen, "serveur démarré");
    // Adresse de la socket transmise aux routes : seule source de l'IP du client avec `client_ip = "peer"`.
    let app = app.into_make_service_with_connect_info::<SocketAddr>();
    let shutdown = async move {
        shutdown_signal().await;
        let _ = stop.send(true);
        closing.close();
    };
    let server = axum::serve(listener, app).with_graceful_shutdown(shutdown).into_future();
    // Requêtes web et tâches de fond finissent en même temps : l'arrêt dure au plus le délai le plus long.
    let mut asked = stopping.clone();
    let finishing = async {
        let _ = asked.wait_for(|stopped| *stopped).await;
        finish_tasks(tasks, shutdown_grace).await;
        Ok(())
    };
    tokio::try_join!(serve_until_stopped(server, stopping, limits::WEB_SHUTDOWN_GRACE), finishing)?;
    tracing::info!("serveur arrêté proprement");
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::{
        AutoAcks, Command, Duration, Exit, Heartbeats, StopPause, allowed_links, audit_anchor_setup,
        audit_check_report, audit_file, auto_acks, auto_close, auto_delays, bot_source, check_form_ack_from,
        check_found, check_mailboxes, check_mailboxes_at_startup, check_privacy_at_startup, contact_form, finish_tasks,
        form_ack_from, help_center, images_retry, log_filter, log_panics_without_payload, parse_args, parse_config,
        privacy_ready, reply_cancel, retention, run, run_then_quit, secret_from, serve_logs, serve_until_stopped,
        shutdown_grace, sla_policy, spawn_supervised,
    };
    use domain::retention::{RetentionMode, RetentionPolicy};
    use domain::sla::AutoClose;
    use domain::updates::{Content, Install, Release, Waiting as Update};
    use tracing::Level;

    /// P6-T11e2 : chaque échec d'un essai a sa phrase.
    #[test]
    fn ac_p6_t11_each_trial_failure_has_its_sentence() {
        use ai::llm::LlmError;
        use web::TrialFailure;
        for (error, said) in [
            (LlmError::NotOnRelayList, TrialFailure::NotAllowed),
            (LlmError::KeyRefused, TrialFailure::KeyRefused),
            (LlmError::Timeout, TrialFailure::TooSlow),
            (LlmError::Malformed, TrialFailure::BadReply),
            (LlmError::Truncated, TrialFailure::BadReply),
            (LlmError::ReplyTooLarge, TrialFailure::BadReply),
            (LlmError::Unavailable, TrialFailure::Unreachable),
            (LlmError::Interrupted, TrialFailure::Unreachable),
            (LlmError::Rejected, TrialFailure::Refused),
            (LlmError::MessageNotAllowed, TrialFailure::NotSent),
        ] {
            assert_eq!(super::trial_failure(&error.into()), said, "{error}");
        }
        assert_eq!(super::trial_failure(&ai::openai::ConfigError::Relay.into()), TrialFailure::NotSent);
    }

    /// Journal d'essai : tout ce que `tracing` écrit va dans un tampon partagé.
    #[derive(Clone, Default)]
    struct Captured(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Captured {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().map_err(|_| std::io::Error::other("tampon"))?.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// P1-T18 : une panique laisse au journal l'endroit du code, jamais son message (qui peut citer un email).
    /// P2-T51 : un numéro illisible n'empêche pas de démarrer.
    #[test]
    fn ac_p2_t51_unreadable_version_still_starts() {
        assert_eq!(super::running_version("1.2.3"), web::Version::Release("1.2.3".to_owned()));
        assert_eq!(super::running_version("n'importe quoi"), web::Version::Development);
    }

    /// P2-T53e : un dépôt illisible n'empêche pas de démarrer, et ne fait pas de lien vers ailleurs.
    #[test]
    fn ac_p2_t53_source_read_from_the_image_name() -> anyhow::Result<()> {
        assert_eq!(super::source(Some("ghcr.io/autre/support")), web::Source::parse("ghcr.io/autre/support")?);
        assert_ne!(super::source(Some("ghcr.io/autre/support")), web::Source::default());
        assert_eq!(super::source(Some("https://example.org/a/b")), web::Source::default());
        assert_eq!(super::source(None), web::Source::default());
        Ok(())
    }

    #[test]
    fn ac_p1_t18_panic_log_has_no_payload() -> anyhow::Result<()> {
        let captured = Captured::default();
        let writer = captured.clone();
        let logs = tracing_subscriber::fmt().json().with_writer(move || writer.clone()).finish();
        let previous = std::panic::take_hook();
        log_panics_without_payload();
        let caught = tracing::subscriber::with_default(logs, || {
            std::panic::catch_unwind(|| panic!("contenu de fidele@example.org"))
        });
        std::panic::set_hook(previous);
        assert!(caught.is_err(), "la panique a bien eu lieu");
        let bytes = captured.0.lock().map_err(|_| anyhow::anyhow!("tampon"))?.clone();
        let line = String::from_utf8(bytes)?;
        assert!(line.contains("\"panique\"") && line.contains("main.rs:"), "endroit du code attendu : {line}");
        assert!(!line.contains("fidele") && !line.contains("example.org"), "message de la panique au journal : {line}");
        Ok(())
    }

    thread_local! {
        static NOTED: std::cell::RefCell<Vec<std::time::Duration>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    fn note(elapsed: std::time::Duration) {
        NOTED.with(|noted| noted.borrow_mut().push(elapsed));
    }

    /// P2-T19 : le journal du service compte chaque requête SQL finie (sa durée seulement) quel que soit `log_level`,
    /// et n'en écrit jamais la ligne ; les autres lignes ne sont pas comptées et s'écrivent comme avant.
    #[test]
    fn ac_p2_t19_query_events_are_counted_and_never_written() -> anyhow::Result<()> {
        for (level, ordinary_written) in [(Level::DEBUG, true), (Level::ERROR, false)] {
            let captured = Captured::default();
            let writer = captured.clone();
            NOTED.with(|noted| noted.borrow_mut().clear());
            tracing::subscriber::with_default(serve_logs(level, move || writer.clone(), note), || {
                tracing::debug!(target: "sqlx::query", summary = "SELECT secret", elapsed_secs = 0.25, other = 9.0);
                tracing::info!(target: "web::login", elapsed_secs = 3.0, "ligne ordinaire");
                tracing::debug!(target: "web::login", "ligne bavarde");
                tracing::debug!(target: "sqlx::query", "sans durée");
                // Une requête lente : sqlx la signale en `warn`, avec son texte.
                tracing::warn!(target: "sqlx::query", summary = "SELECT lent", elapsed_secs = 2.0, "slow statement");
            });
            let noted = NOTED.with(|noted| noted.borrow().clone());
            assert_eq!(noted, [Duration::from_millis(250), Duration::ZERO, Duration::from_secs(2)], "{level}");
            let text = String::from_utf8(captured.0.lock().map_err(|_| anyhow::anyhow!("tampon"))?.clone())?;
            assert!(!text.contains("sqlx") && !text.contains("SELECT") && !text.contains("sans durée"), "{text}");
            assert!(!text.contains("slow statement") && !text.contains("ligne bavarde"), "{text}");
            assert_eq!(text.contains("ligne ordinaire"), ordinary_written, "{level} : {text}");
        }
        Ok(())
    }

    /// P2-T19 : le vrai sqlx, sous le vrai journal du service. Une requête SQL jouée est comptée, et son texte n'est
    /// pas écrit (une montée de version de sqlx qui renommerait ses champs ferait tomber ce test).
    #[tokio::test]
    async fn ac_p2_t19_real_queries_reach_the_tally_without_their_text() -> anyhow::Result<()> {
        use sqlx::Connection;
        let url = std::env::var("DATABASE_URL").map_err(|_| anyhow::anyhow!("DATABASE_URL exigée pour ce test"))?;
        let mut connection = sqlx::PgConnection::connect(&url).await?;
        let captured = Captured::default();
        let writer = captured.clone();
        NOTED.with(|noted| noted.borrow_mut().clear());
        {
            let _guard = tracing::subscriber::set_default(serve_logs(Level::DEBUG, move || writer.clone(), note));
            sqlx::query("SELECT pg_sleep(0.02), 'texte-de-la-requete'").execute(&mut connection).await?;
        }
        let noted = NOTED.with(|noted| noted.borrow().clone());
        let [elapsed] = noted.as_slice() else { anyhow::bail!("une requête comptée attendue : {noted:?}") };
        assert!(*elapsed >= Duration::from_millis(20) && *elapsed < Duration::from_secs(30), "{elapsed:?}");
        let text = String::from_utf8(captured.0.lock().map_err(|_| anyhow::anyhow!("tampon"))?.clone())?;
        assert!(!text.contains("texte-de-la-requete") && !text.contains("pg_sleep"), "{text}");
        Ok(())
    }

    /// P2-T19 : de bout en bout, le vrai sqlx sous le vrai journal du service. La ligne d'un passage de tâche de fond
    /// porte exactement ses champs fixes, le nombre de ses requêtes SQL et leur durée ; jamais leur texte.
    #[tokio::test]
    async fn ac_p2_t19_pass_line_carries_real_database_work() -> anyhow::Result<()> {
        use anyhow::Context;
        use sqlx::Connection;
        let url = std::env::var("DATABASE_URL").map_err(|_| anyhow::anyhow!("DATABASE_URL exigée pour ce test"))?;
        let mut connection = sqlx::PgConnection::connect(&url).await?;
        let captured = Captured::default();
        let writer = captured.clone();
        {
            let logs = serve_logs(Level::INFO, move || writer.clone(), store::tally::note_query);
            let _guard = tracing::subscriber::set_default(logs);
            let (timed, done) = jobs::pass_log::watch(jobs::pass_log::Task::Wake, async {
                sqlx::query("SELECT 'fidele@example.org'").execute(&mut connection).await?;
                sqlx::query("SELECT pg_sleep(0.02)").execute(&mut connection).await
            })
            .await;
            done?;
            timed.done(1);
        }
        let text = String::from_utf8(captured.0.lock().map_err(|_| anyhow::anyhow!("tampon"))?.clone())?;
        assert_eq!(text.lines().count(), 1, "une seule ligne : {text}");
        let (_, fields) = text.split_once("\"fields\":{").context("champs absents")?;
        let (fields, _) = fields.split_once('}').context("fin des champs absente")?;
        let (start, rest) = fields.split_once("\"duration_ms\":").context("durée absente")?;
        assert_eq!(start, r#""message":"passage","task":"reveil","outcome":"ok","items":1,"#);
        let (duration_ms, db_ms) = rest.split_once(",\"queries\":2,\"db_ms\":").context("deux requêtes attendues")?;
        let (duration_ms, db_ms): (u64, u64) = (duration_ms.parse()?, db_ms.parse()?);
        assert!((20..=duration_ms).contains(&db_ms), "{text}");
        assert!(!text.contains("SELECT") && !text.contains("example.org"), "{text}");
        Ok(())
    }

    /// P1-T18 : la surveillance rattrape une panique à la frontière de la tâche. Avec `panic = "abort"`, le processus
    /// entier s'arrêterait à la place : ce réglage ne doit pas apparaître dans les profils du workspace.
    #[test]
    fn ac_p1_t18_panics_unwind_in_every_profile() {
        let manifest = include_str!("../../../Cargo.toml");
        let aborts = manifest.lines().any(|line| {
            let line = line.split('#').next().unwrap_or(line);
            line.contains("panic") && line.contains("abort")
        });
        assert!(!aborts, "panic = \"abort\" désactiverait la relance des tâches de fond");
    }

    /// Relecture de sécurité de P0 (B2) : webauthn-rs (état des cérémonies) et sqlx ne journalisent jamais en deçà de
    /// `warn`, quel que soit `log_level`.
    #[test]
    fn ac_p0_t8b_logs_quiet_for_webauthn_and_sqlx() {
        let debug = log_filter(Level::DEBUG);
        for level in [Level::ERROR, Level::WARN, Level::DEBUG] {
            assert!(!log_filter(level).would_enable("sqlx::query", &Level::ERROR), "texte SQL jamais écrit ({level})");
        }
        for target in ["webauthn_rs_core::core", "webauthn_rs::interface", "sqlx::pool"] {
            assert!(!debug.would_enable(target, &Level::INFO), "{target}");
            assert!(debug.would_enable(target, &Level::WARN), "{target}");
        }
        assert!(debug.would_enable("web::login", &Level::DEBUG));
        assert!(
            !log_filter(Level::ERROR).would_enable("webauthn_rs_core", &Level::WARN),
            "jamais plus bavard que log_level"
        );
    }

    /// P1-T7c2 : l'antivirus est une option. Absent de la configuration de la pile ; un chemin relatif, ou sans dossier des
    /// contenus, refuse le démarrage.
    #[test]
    fn ac_p1_t7_antivirus_socket_from_config() -> anyhow::Result<()> {
        let stack = include_str!("../../../deploy/stack/config.toml");
        assert_eq!(super::antivirus_socket(&parse_config(stack)?.0)?, None);
        let set = format!("{stack}\nclamd_socket = \"/run/waqf-clamd/clamd.sock\"\n");
        assert_eq!(super::antivirus_socket(&parse_config(&set)?.0)?, Some("/run/waqf-clamd/clamd.sock".into()));
        let relative = format!("{stack}\nclamd_socket = \"clamd.sock\"\n");
        assert!(super::antivirus_socket(&parse_config(&relative)?.0).is_err());
        let blobless = set.replace("blob_dir =", "# blob_dir =");
        assert!(super::antivirus_socket(&parse_config(&blobless)?.0).is_err());
        Ok(())
    }

    /// P6-T12b : sans relais installé, aucun service extérieur n'est joignable ; une adresse de relais invalide refuse le démarrage.
    #[test]
    fn ac_p6_t12_relay_from_config() -> anyhow::Result<()> {
        let stack = include_str!("../../../deploy/stack/config.toml");
        assert_eq!(super::ai_relay(&parse_config(stack)?.0)?, None);
        let set = format!("{stack}\nai_relay = \"http://relais:3128\"\n");
        assert_eq!(super::ai_relay(&parse_config(&set)?.0)?, Some(ai::openai::Relay::parse("http://relais:3128")?));
        let secure = set.replace("http://relais", "https://relais");
        assert!(super::ai_relay(&parse_config(&secure)?.0).is_err());
        Ok(())
    }

    /// P1-T12c1 : liens permis des réponses lus dans la configuration ; absents, aucun ; une entrée invalide refuse le
    /// démarrage.
    #[test]
    fn ac_p1_t12_allowed_links_from_config() -> anyhow::Result<()> {
        let staging = include_str!("../../../deploy/stack/config.toml");
        let (config, _, _, _) = parse_config(staging)?;
        assert_eq!(allowed_links(&config)?, domain::response::AllowedLinks::default());
        let (config, _, _, _) = parse_config(&format!("{staging}\nallowed_links = [\"example.org/aide\"]\n"))?;
        assert_eq!(allowed_links(&config)?, domain::response::AllowedLinks::parse(&["example.org/aide"])?);
        for bad in ["http://example.org/aide", "example.org/../x"] {
            let (config, _, _, _) = parse_config(&format!("{staging}\nallowed_links = [\"{bad}\"]\n"))?;
            assert!(allowed_links(&config).is_err(), "{bad}");
        }
        Ok(())
    }

    /// P1-T9c5 : délai d'annulation lu dans la configuration ; absent, 10 s ; au-delà du maximum, refus de démarrer.
    #[test]
    fn ac_p1_t9c_cancel_window_from_config() -> anyhow::Result<()> {
        let staging = include_str!("../../../deploy/stack/config.toml");
        let (config, _, _, _) = parse_config(staging)?;
        assert_eq!(reply_cancel(&config)?.secs(), 5, "staging : 5 s");
        let unset = staging.replace("reply_cancel_secs = 5", "");
        let (config, _, _, _) = parse_config(&unset)?;
        assert_eq!(reply_cancel(&config)?, domain::reply::CancelWindow::default());
        let (config, _, _, _) = parse_config(&format!("{unset}\nreply_cancel_secs = 4\n"))?;
        assert_eq!(reply_cancel(&config)?.secs(), 4);
        let (config, _, _, _) = parse_config(&format!("{unset}\nreply_cancel_secs = 31\n"))?;
        assert!(reply_cancel(&config).is_err());
        Ok(())
    }

    /// P2-T18 : l'empreinte d'audit ne part que si une adresse est réglée ; la commande de vérification relit le numéro
    /// et l'empreinte d'un email reçu, et refuse une saisie mal formée.
    #[test]
    fn ac_p2_t18_anchor_address_and_check_command() -> anyhow::Result<()> {
        let staging = include_str!("../../../deploy/stack/config.toml");
        let (config, _, _, _) = parse_config(staging)?;
        assert_eq!(config.audit_anchor_to, None, "la configuration de staging n'envoie rien");
        let (config, _, _, _) = parse_config(&format!("{staging}\naudit_anchor_to = \"garde@example.net\"\n"))?;
        assert_eq!(config.audit_anchor_to.as_deref(), Some("garde@example.net"));
        assert!(parse_config(&format!("{staging}\naudit_anchor_to = \"pas une adresse\"\n")).is_err());
        assert!(
            audit_anchor_setup(&config, None).is_err(),
            "adresse réglée sans dossier de secrets : démarrage refusé"
        );
        let (silent, _, _, _) = parse_config(staging)?;
        assert!(audit_anchor_setup(&silent, None)?.is_none(), "sans adresse : rien à préparer");
        use store::audit_anchor::Verification;
        let (code, line) = audit_check_report(Verification::Conforms, 4_217);
        assert!(code == 0 && line.starts_with("conforme") && line.contains("4217"), "{line}");
        let (code, line) = audit_check_report(Verification::LineDiffers, 4_217);
        assert!(code == 2 && line.starts_with("ÉCART") && line.contains("4217"), "{line}");
        let (code, line) = audit_check_report(Verification::ChainBrokenAt(12), 4_217);
        assert!(code == 2 && line.starts_with("ÉCART") && line.contains("ligne 12"), "{line}");
        let hex = "ab".repeat(32);
        let head = store::audit_anchor::Head { seq: 4_217, hash: [0xab; 32] };
        assert_eq!(
            parse_args(&args(&["audit-check", "4217", &hex]))?,
            (Command::AuditCheck(head.clone()), "config.toml".into())
        );
        assert_eq!(
            parse_args(&args(&["audit-check", "4217", &hex, "c.toml"]))?,
            (Command::AuditCheck(head), "c.toml".into())
        );
        for bad in [
            &["audit-check"][..],
            &["audit-check", "4217"],
            &["audit-check", "0", &hex],
            &["audit-check", "4217", "abcd"],
        ] {
            assert!(parse_args(&args(bad)).is_err(), "{bad:?}");
        }
        Ok(())
    }

    /// P2-T24 : la commande du serveur qui vérifie un fichier exporté depuis l'écran du journal.
    #[test]
    fn ac_p2_t24_audit_file_command_line() -> anyhow::Result<()> {
        let hex = "ab".repeat(32);
        for (given, after, config) in [
            (&["audit-file"][..], None, "config.toml"),
            (&["audit-file", "c.toml"], None, "c.toml"),
            (&["audit-file", "--after", &hex], Some([0xab; 32]), "config.toml"),
            (&["audit-file", "--after", &hex, "c.toml"], Some([0xab; 32]), "c.toml"),
        ] {
            assert_eq!(parse_args(&args(given))?, (Command::AuditFile(after), config.into()), "{given:?}");
        }
        for bad in [
            &["audit-file", "--after"][..],
            &["audit-file", "--after", "abcd"],
            &["audit-file", "--before", &hex],
            &["audit-file", "a.toml", "b.toml"],
        ] {
            assert!(parse_args(&args(bad)).is_err(), "{bad:?}");
        }
        Ok(())
    }

    #[test]
    fn ac_p2_t24_audit_file_says_whether_an_export_was_changed() -> anyhow::Result<()> {
        use store::audit::{AuditExportKey, sign_export};
        let key = AuditExportKey::derive(&[7; 32])?;
        let hex = "ab".repeat(32);
        let body = |complete: bool| {
            format!(
                "{{\"format\":\"audit-export-v1\",\"after_seq\":41,\"anchor\":\"{hex}\"}}\n\
                 {{\"end\":true,\"rows\":0,\"complete\":{complete}}}\n"
            )
        };
        let file = sign_export(body(true), &key);
        let said = |file: &[u8], after| audit_file(file, &key, after);
        let before = Some([0xab; 32]);

        let (code, line) = said(file.as_bytes(), before)?;
        assert!(code == 0 && line == "conforme, mais vide : aucune ligne après la ligne 41 du journal", "{line}");
        // Une ligne du journal (inventée), raccrochée à l'empreinte donnée.
        let last = "154c048331e10a8e5b930a10c44111abc60158fd320f02ae84828d180cc41448";
        let row = format!(
            "{{\"seq\":42,\"at_us\":1000,\"actor_kind\":\"system\",\"actor_id\":null,\"action\":\"agent.login\",\
             \"target\":null,\"ip_hash\":null,\"details\":\"{{}}\",\"prev_hash\":\"{hex}\",\"hash\":\"{last}\"}}\n"
        );
        let full = body(true).replace("rows\":0", "rows\":1").replacen("}\n", &format!("}}\n{row}"), 1);
        let (code, line) = said(sign_export(full.clone(), &key).as_bytes(), before)?;
        assert!(code == 0 && line.starts_with("conforme : 1 ligne(s)"), "{line}");
        assert!(
            line.ends_with(&format!("la ligne 42 du journal, empreinte {last}")),
            "pour le fichier suivant : {line}"
        );
        let altered = sign_export(full.replace("agent.login", "agent.logout"), &key);
        let (code, line) = said(altered.as_bytes(), before)?;
        assert!(code == 2 && line.contains("rompue à la ligne 2") && line.contains("déjà altéré"), "{line}");
        let (code, line) = said(sign_export(body(false), &key).as_bytes(), before)?;
        assert!(code == 0 && line.contains("le journal continuait"), "{line}");

        let edited = file.replace("41", "42");
        let broken = sign_export("{}\n".to_owned(), &key);
        for (wrong, after, why) in [
            (edited.as_bytes(), before, "signature d'export invalide ; fichier modifié"),
            (&b"{}\n"[..], before, "signature d'export absente ; fichier modifié"),
            (&b"\xff\n"[..], before, "pas un fichier d'export"),
            (broken.as_bytes(), before, "mal formé à la ligne 1 ; ligne comptée dans le fichier"),
            (file.as_bytes(), None, "--after"),
            (file.as_bytes(), Some([0xcd; 32]), "réécrit entre les deux exports"),
        ] {
            let (code, line) = said(wrong, after)?;
            assert!(code == 2 && line.starts_with("ÉCART") && line.contains(why), "{line}");
        }
        let other = AuditExportKey::derive(&[8; 32])?;
        assert_eq!(audit_file(file.as_bytes(), &other, before)?.0, 2, "autre secret");

        // Un octet de trop est vu, une suite sans fin n'est pas lue ; rien reçu n'est pas une vérification.
        let (code, line) = audit_file(std::io::repeat(b'a'), &key, None)?;
        assert!(code == 2 && line.contains("trop grand"), "{line}");
        let nothing = said(b"", None).err().map(|error| error.to_string());
        assert!(nothing.is_some_and(|error| error.starts_with("NON VÉRIFIÉ")));
        Ok(())
    }

    /// P2-T17 : le canari est éteint tant que la configuration ne le demande pas ; une faute de frappe est refusée.
    #[test]
    fn ac_p2_t17_canary_disabled_by_default() -> anyhow::Result<()> {
        let staging = include_str!("../../../deploy/stack/config.toml");
        let (config, _, _, _) = parse_config(staging)?;
        assert!(!config.canary, "la configuration de staging n'active pas le canari");
        let (config, _, _, _) = parse_config(&format!("{staging}\ncanary = true\n"))?;
        assert!(config.canary);
        assert!(parse_config(&format!("{staging}\ncanari = true\n")).is_err());
        Ok(())
    }

    /// P1-T16a : les accusés, qui écrivent à de vraies personnes, sont éteints tant que la configuration ne les allume pas.
    #[test]
    fn ac_p1_t16_acks_are_off_by_default() -> anyhow::Result<()> {
        let staging = include_str!("../../../deploy/stack/config.toml");
        let (config, _, _, _) = parse_config(staging)?;
        assert_eq!(auto_acks(&config)?, AutoAcks::Off, "le staging n'allume pas les accusés");
        let (mut config, _, _, _) = parse_config(&format!("{staging}\nauto_ack = true\n"))?;
        config.send_replies = Some(true);
        assert_eq!(auto_acks(&config)?, AutoAcks::On);
        config.send_replies = None;
        assert!(auto_acks(&config).is_err(), "sans envoi, les accusés s'entasseraient");
        config.send_replies = Some(false);
        assert_eq!(auto_acks(&config)?, AutoAcks::Off, "arrêt d'urgence : une seule ligne à changer");
        config.send_replies = Some(true);
        config.auto_ack = false;
        assert_eq!(auto_acks(&config)?, AutoAcks::Off);
        Ok(())
    }

    /// P3-T1c : l'accusé du formulaire est éteint par défaut ; allumé, il exige `auto_ack` (la tâche qui l'envoie) et une
    /// boîte activée.
    #[test]
    fn ac_p3_t1c_form_acks_off_by_default_and_need_an_enabled_mailbox() -> anyhow::Result<()> {
        let staging = include_str!("../../../deploy/stack/config.toml");
        let (config, _, _, _) = parse_config(staging)?;
        assert_eq!(form_ack_from(&config)?, None, "le staging n'allume pas l'accusé du formulaire");
        assert!(check_form_ack_from(None, &[]).is_ok());
        let (mut config, _, _, _) =
            parse_config(&format!("{staging}\nauto_ack = true\nform_ack_from = \"Support@example.org\"\n"))?;
        let from = form_ack_from(&config)?;
        let boxes = [store::mailboxes::MailboxConfig {
            id: domain::MailboxId::parse("01890000-0000-7000-8000-000000000001")?,
            secret_ref: domain::mailbox::SecretName::parse("mailbox-ok")?,
            send_secret: None,
            junk_folder: None,
            sent_folder: None,
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            login: "support@example.org".into(),
            authserv_id: None,
            reply_domain: "example.org".into(),
            plus_addressing: false,
        }];
        assert!(check_form_ack_from(from.as_ref(), &boxes).is_ok());
        assert!(check_form_ack_from(from.as_ref(), &[]).is_err(), "boîte inconnue ou coupée");
        config.auto_ack = false;
        assert!(form_ack_from(&config).is_err(), "sans auto_ack, rien ne l'enverrait");
        config.auto_ack = true;
        config.form_ack_from = Some("pas une adresse".into());
        assert!(form_ack_from(&config).is_err());
        Ok(())
    }

    /// P3-T1d : rien n'est public sans une ligne écrite exprès, ni en staging ni en dev ; allumé, le formulaire exige la
    /// boîte qui accuse réception ; une faute de réglage arrête le démarrage.
    #[test]
    fn ac_p3_t1d_contact_form_off_unless_written() -> anyhow::Result<()> {
        let staging = include_str!("../../../deploy/stack/config.toml");
        for shipped in [staging, include_str!("../../../deploy/dev/config.toml")] {
            assert!(contact_form(&parse_config(shipped)?.0)?.is_none());
        }
        let acks = "auto_ack = true\nform_ack_from = \"support@example.org\"";
        let with = |lines: &str| contact_form(&parse_config(&format!("{lines}\n{staging}"))?.0);
        assert!(with(acks)?.is_none(), "l'accusé réglé n'allume pas le formulaire");
        assert!(
            with(&format!("{acks}\nwidget_enabled = false\nwidget_origins = [\"https://www.example.org\"]"))?.is_none()
        );
        let lit = format!("{acks}\nwidget_enabled = true");
        assert!(with(&lit)?.is_some(), "sans adresse : la politique de l'outil, contrôlée au démarrage (P2-T34)");
        let on = format!("{lit}\nwidget_privacy = {{ fr = \"https://www.example.org/vie-privee\" }}");
        assert!(with(&on)?.is_some());
        assert!(
            with(&format!("{on}\nwidget_origins = [\"https://www.example.org\"]\nwidget_pow_bits = 20"))?.is_some()
        );
        let alone = "widget_enabled = true\nwidget_privacy = { fr = \"https://www.example.org/vie-privee\" }";
        assert!(with(alone).is_err(), "sans boîte qui accuse réception");
        for bad in [
            "{ fr = \"vie-privee\" }",
            "{ fr = \"https://example.org\", ar = \"x\" }",
            "{ ar = \"https://example.org\" }",
        ] {
            assert!(with(&format!("widget_privacy = {bad}")).is_err(), "formulaire éteint compris : {bad}");
        }
        for bad in
            ["widget_origins = [\"*\"]", "widget_pow_bits = 7", "widget_disposable_domains = [\"pas un domaine\"]"]
        {
            assert!(with(&format!("{on}\n{bad}")).is_err(), "{bad}");
            assert!(with(bad).is_err(), "formulaire éteint compris : {bad}");
        }
        Ok(())
    }

    /// P2-T34 : formulaire allumé sans adresse de politique : l'association doit être renseignée. Une base injoignable
    /// n'empêche pas le démarrage.
    #[tokio::test]
    async fn ac_p2_t34_form_needs_a_policy_to_start() -> anyhow::Result<()> {
        let staging = include_str!("../../../deploy/stack/config.toml");
        let config = |lines: &str| anyhow::Ok(parse_config(&format!("{lines}\n{staging}"))?.0);
        let ours = config("widget_enabled = true")?;
        let theirs = config("widget_enabled = true\nwidget_privacy = { fr = \"https://www.example.org/vie-privee\" }")?;
        let (pool, _db) = testkit::db::fresh().await.map_err(|error| anyhow::anyhow!("{error}"))?;
        assert!(check_privacy_at_startup(&pool, &ours).await.is_err());
        check_privacy_at_startup(&pool, &theirs).await?;
        check_privacy_at_startup(&pool, &config("widget_enabled = false")?).await?;
        sqlx::query(
            "UPDATE service_settings SET org_name = 'A', org_address = 'B', org_contact = 'a@example.org', org_host = 'C',
               org_mail_host = 'D', org_backup_days = 35, org_outside_eu = false, privacy_updated_at = now()",
        )
        .execute(&pool)
        .await?;
        check_privacy_at_startup(&pool, &ours).await?;
        assert!(privacy_ready(Err(store::conversation::RepoError::Corrupt)).is_err());
        let gone = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(200))
            .connect_lazy("postgres://127.0.0.1:1/absente")?;
        check_privacy_at_startup(&gone, &ours).await
    }

    /// P2-T37a : une fois le formulaire enregistré à l'écran, celui du fichier n'est plus contrôlé : ni sa boîte, ni la
    /// politique à laquelle il mènerait n'empêchent de démarrer. Sans accusés de réception, l'écran ne peut pas l'ouvrir.
    #[tokio::test]
    async fn ac_p2_t37_startup_follows_the_screen() -> anyhow::Result<()> {
        let staging = include_str!("../../../deploy/stack/config.toml");
        let lit =
            "send_replies = true\nauto_ack = true\nform_ack_from = \"support@example.org\"\nwidget_enabled = true";
        let (off, on) = (parse_config(staging)?.0, parse_config(&format!("{lit}\n{staging}"))?.0);
        let (pool, _db) = testkit::db::fresh().await.map_err(|e| anyhow::anyhow!(e.to_string()))?;
        assert!(check_mailboxes_at_startup(&pool, &on).await.is_err());
        assert!(check_privacy_at_startup(&pool, &on).await.is_err());
        sqlx::query("UPDATE service_settings SET form_version = 1").execute(&pool).await?;
        check_mailboxes_at_startup(&pool, &on).await?;
        check_privacy_at_startup(&pool, &on).await?;
        // Ouvert à l'écran, il lui faut une politique, même si le fichier le laisse éteint.
        sqlx::query(
            "WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
                        VALUES ('aide@example.org', 'r.example.org', 'i.example.org', 993, 's.example.org', 587, 'mailbox-a')
                        RETURNING id)
             UPDATE service_settings SET form_on = true, form_mailbox = b.id FROM b",
        )
        .execute(&pool)
        .await?;
        assert!(check_privacy_at_startup(&pool, &off).await.is_err());
        Ok(())
    }

    /// P2-T38c : le formulaire du serveur éteint, sa boîte mise hors service à l'écran n'empêche pas de redémarrer.
    #[tokio::test]
    async fn ac_p2_t38_closed_form_needs_no_mailbox() -> anyhow::Result<()> {
        let staging = include_str!("../../../deploy/stack/config.toml");
        let acks = "send_replies = true\nauto_ack = true\nform_ack_from = \"support@example.org\"";
        let (pool, _db) = testkit::db::fresh().await.map_err(|e| anyhow::anyhow!(e.to_string()))?;
        for (lines, starts) in [(acks.to_owned(), true), (format!("{acks}\nwidget_enabled = true"), false)] {
            let config = parse_config(&format!("{lines}\n{staging}"))?.0;
            assert_eq!(check_mailboxes_at_startup(&pool, &config).await.is_ok(), starts, "{lines}");
        }
        Ok(())
    }

    /// P2-T37b : absent, l'écran décide ; `false`, il ne peut pas allumer ; `true` sans les secrets refuse le démarrage.
    #[test]
    fn ac_p2_t37_server_says_what_the_screen_may_send() -> anyhow::Result<()> {
        use domain::outgoing::{Lock, Outgoing, Sending};
        use std::os::unix::fs::PermissionsExt;
        let staging = include_str!("../../../deploy/stack/config.toml");
        let read = |lines: &str| Ok::<_, anyhow::Error>(parse_config(&format!("{lines}\n{staging}"))?.0);
        let root = std::env::temp_dir().join(format!("waqf-mail-ground-{}", std::process::id()));
        let (full, bare) = (root.join("full"), root.join("bare"));
        for dir in [&full, &bare] {
            std::fs::create_dir_all(dir)?;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        std::fs::write(full.join("reply_key"), "0f".repeat(32))?;
        std::fs::set_permissions(full.join("reply_key"), std::fs::Permissions::from_mode(0o440))?;
        let start = |sending, canary| Outgoing { sending, canary };
        for (lines, dir, lock, begins) in [
            ("", Some(full.as_path()), None, start(Sending::Off, false)),
            ("send_replies = true\ncanary = true", Some(full.as_path()), None, start(Sending::Replies, true)),
            ("send_replies = true\nauto_ack = true", Some(full.as_path()), None, start(Sending::RepliesAndAcks, false)),
            ("send_replies = false", Some(full.as_path()), Some(Lock::Server), start(Sending::Off, false)),
            (
                "send_replies = false\nauto_ack = true\ncanary = true",
                Some(full.as_path()),
                Some(Lock::Server),
                start(Sending::Off, true),
            ),
            ("canary = true", Some(bare.as_path()), Some(Lock::ReplyKey), start(Sending::Off, true)),
            ("", None, Some(Lock::Secrets), start(Sending::Off, false)),
        ] {
            let ground = super::mail_ground(&read(lines)?, dir)?;
            assert_eq!((ground.lock, ground.start), (lock, begins), "{lines}");
        }
        for (lines, dir) in
            [("send_replies = true", None), ("send_replies = true", Some(bare.as_path())), ("canary = true", None)]
        {
            assert!(super::mail_ground(&read(lines)?, dir).is_err(), "{lines}");
        }
        std::fs::remove_dir_all(root)?;
        Ok(())
    }

    /// P2-T37b : la tâche d'envoi tourne sans rien prendre tant que l'écran est éteint, et s'y met dès qu'il est allumé.
    #[tokio::test]
    async fn ac_p2_t37_sending_task_follows_the_screen() -> anyhow::Result<()> {
        use domain::authz::{can_change_sensitive_settings, can_change_settings};
        use domain::outgoing::{Ground, Outgoing, Sending};
        let (pool, _db) = testkit::db::fresh().await.map_err(|e| anyhow::anyhow!(e.to_string()))?;
        sqlx::raw_sql(
            "INSERT INTO agents (id, email, display_name, role)
             VALUES ('00000000-0000-0000-0000-0000000000a1', 'o@example.org', 'O', 'owner');
             INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
             VALUES ('aide@example.org', 'r.example.org', '127.0.0.1', 1, '127.0.0.1', 1, 'mailbox-absente', true);
             WITH k AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
                  c AS (INSERT INTO conversations (subject, contact_id, mailbox_id, channel, status, status_since)
                        SELECT 'Écran', k.id, b.id, 'email', 'open', now() FROM k, mailboxes b RETURNING id),
                  m AS (INSERT INTO messages (conversation_id, kind, body_text, author_agent_id, delivery)
                        SELECT c.id, 'public_reply', 'Bonjour', a.id, 'queued' FROM c, agents a RETURNING id)
             INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, not_before, next_attempt_at)
             SELECT 'send_email', 'send_email:' || id, '{}', id, 'nadia@example.net', now() - interval '1 minute', now() - interval '1 minute' FROM m;
             INSERT INTO outbox (kind, idempotency_key, payload)
             VALUES ('notify_agent', 'agent_login:1', jsonb_build_object('template', 'agent_login',
                     'agent_id', '00000000-0000-0000-0000-0000000000a1', 'about', '00000000-0000-0000-0000-0000000000a1'))",
        )
        .execute(&pool)
        .await?;
        let origin = "https://support.example.org".to_owned();
        let ground = Ground { start: Outgoing::default(), lock: None, origin: origin.clone() };
        let live = super::Live::new(super::ServiceSettings::default()).with_ground(ground);
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let pause = super::StopPause { stop: stopped, beats: super::Heartbeats::default(), beat: None };
        let keys = std::sync::Arc::new(mail::reply::ReplyKeys::new(
            mail::reply::ReplyKey::from_hex("0f".repeat(32).as_bytes(), "reply_key")?,
            None,
        ));
        let task = tokio::spawn(super::send_replies(
            pool.clone(),
            (std::env::temp_dir(), None),
            keys,
            domain::ConversationPrefix::parse("WS")?,
            (origin, live.clone()),
            std::sync::Arc::default(),
            pause,
        ));
        let taken = async || -> sqlx::Result<bool> {
            let sql = "SELECT attempts > 0 OR send_error IS NOT NULL OR dead_at IS NOT NULL FROM outbox WHERE kind = 'send_email'";
            sqlx::query_scalar(sql).fetch_one(&pool).await
        };
        let alerted = async || -> sqlx::Result<bool> {
            let sql = "SELECT attempts > 0 OR send_error IS NOT NULL OR dead_at IS NOT NULL FROM outbox WHERE kind = 'notify_agent'";
            sqlx::query_scalar(sql).fetch_one(&pool).await
        };
        let owner = testkit::active_principal(
            domain::AgentId::parse("00000000-0000-0000-0000-0000000000a1")?,
            domain::Role::Owner,
        )
        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
        let (cap, sensitive) = (can_change_settings(&owner)?, can_change_sensitive_settings(&owner)?);
        let on = Outgoing { sending: Sending::Replies, canary: false };
        let mut conn = pool.acquire().await?;
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        assert!(!alerted().await? && !taken().await?, "jamais réglé : rien ne part");
        let off = Outgoing::default();
        store::service_settings::save_outgoing(&mut conn, (&cap, Some(&sensitive)), &live, off, 0).await?;
        let mut tries = 0;
        while !alerted().await? {
            tries += 1;
            anyhow::ensure!(tries < 100, "« rien » aux personnes : l'équipe est tout de même prévenue");
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        assert!(!taken().await?, "éteint : la réponse attend");
        store::service_settings::save_outgoing(&mut conn, (&cap, Some(&sensitive)), &live, on, 1).await?;
        let mut tries = 0;
        while !taken().await? {
            tries += 1;
            anyhow::ensure!(tries < 100, "allumé : la réponse n'est pas prise en main");
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
        stop.send(true)?;
        assert_eq!(task.await?, super::Exit::Stopped);
        Ok(())
    }

    #[test]
    fn ac_p2_t37_sending_halts_when_asked_or_switched_off() {
        assert!(!super::halts(false, true));
        assert!(super::halts(true, true) && super::halts(false, false) && super::halts(true, false));
    }

    /// P2-T37b : la tâche des accusés n'en prend aucun quand l'écran ne laisse partir que les réponses, et les prend sinon.
    #[tokio::test]
    async fn ac_p2_t37_ack_task_follows_the_screen() -> anyhow::Result<()> {
        use domain::outgoing::{Ground, Outgoing, Sending};
        let (pool, _db) = testkit::db::fresh().await.map_err(|e| anyhow::anyhow!(e.to_string()))?;
        sqlx::raw_sql(
            "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
             VALUES ('aide@example.org', 'r.example.org', '127.0.0.1', 1, '127.0.0.1', 1, 'mailbox-absente', true);
             WITH k AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
                  c AS (INSERT INTO conversations (subject, contact_id, mailbox_id, channel, status, status_since)
                        SELECT 'Accusé', k.id, b.id, 'email', 'open', now() FROM k, mailboxes b RETURNING id, contact_id),
                  m AS (INSERT INTO messages (conversation_id, kind, body_text, author_contact_id)
                        SELECT id, 'inbound', 'Salam', contact_id FROM c RETURNING id)
             INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, not_before, next_attempt_at)
             SELECT 'ack_email', 'ack:' || id, '{}', id, 'nadia@example.net', now() - interval '1 minute', now() - interval '1 minute' FROM m",
        )
        .execute(&pool)
        .await?;
        let origin = "https://support.example.org".to_owned();
        let taken = async || -> sqlx::Result<bool> {
            let sql = "SELECT attempts > 0 OR send_error IS NOT NULL OR dead_at IS NOT NULL FROM outbox";
            sqlx::query_scalar(sql).fetch_one(&pool).await
        };
        for (sending, leaves) in [(Sending::Replies, false), (Sending::RepliesAndAcks, true)] {
            let ground = Ground { start: Outgoing { sending, canary: false }, lock: None, origin: origin.clone() };
            let live = super::Live::new(super::ServiceSettings::default()).with_ground(ground);
            let (stop, stopped) = tokio::sync::watch::channel(false);
            let pause = super::StopPause { stop: stopped, beats: super::Heartbeats::default(), beat: None };
            let key = mail::reply::ReplyKey::from_hex("0f".repeat(32).as_bytes(), "reply_key")?;
            let task = tokio::spawn(super::send_acks(
                pool.clone(),
                std::env::temp_dir(),
                std::sync::Arc::new(mail::reply::ReplyKeys::new(key, None)),
                domain::ConversationPrefix::parse("WS")?,
                (origin.clone(), live),
                pause,
            ));
            let mut tries = 0;
            while tries < if leaves { 100 } else { 5 } && !taken().await? {
                tries += 1;
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
            assert_eq!(taken().await?, leaves, "{sending:?}");
            stop.send(true)?;
            assert_eq!(task.await?, super::Exit::Stopped);
        }
        Ok(())
    }

    /// P2-T37b : le contrôle d'« Envoyés » n'ouvre la boîte que si l'outil sert l'équipe ; il attend tant que rien n'est réglé.
    #[tokio::test]
    async fn ac_p2_t37_sent_check_waits_for_the_choice() -> anyhow::Result<()> {
        use domain::outgoing::{Ground, Outgoing, Sending};
        use std::os::unix::fs::PermissionsExt;
        let (pool, _db) = testkit::db::fresh().await.map_err(|e| anyhow::anyhow!(e.to_string()))?;
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        sqlx::query(
            "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled,
                                    sent_copy, sent_folder)
             VALUES ('aide@example.org', 'r.example.org', '127.0.0.1', $1, '127.0.0.1', 1, 'mailbox-aide', true, 'server', 'Sent')",
        )
        .bind(i32::from(server.local_addr()?.port()))
        .execute(&pool)
        .await?;
        sqlx::raw_sql(
            "INSERT INTO agents (email, display_name, role) VALUES ('o@example.org', 'O', 'owner');
             WITH k AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
                  c AS (INSERT INTO conversations (subject, contact_id, mailbox_id, channel, status, status_since)
                        SELECT 'Contrôle', k.id, b.id, 'email', 'open', now() FROM k, mailboxes b RETURNING id),
                  m AS (INSERT INTO messages (conversation_id, kind, body_text, author_agent_id, delivery)
                        SELECT c.id, 'public_reply', 'Bonjour', a.id, 'failed' FROM c, agents a RETURNING id)
             INSERT INTO outbox (kind, idempotency_key, payload, message_id, attempts, send_error, dead_at)
             SELECT 'send_email', 'send_email:' || id, '{}', id, 1, 'unknown_result', now() - interval '1 hour' FROM m",
        )
        .execute(&pool)
        .await?;
        let secrets = std::env::temp_dir().join(format!("waqf-sent-check-{}", std::process::id()));
        std::fs::create_dir_all(&secrets)?;
        std::fs::write(secrets.join("mailbox-aide"), "invente")?;
        std::fs::set_permissions(secrets.join("mailbox-aide"), std::fs::Permissions::from_mode(0o600))?;
        for (start, opens) in [(Sending::Off, false), (Sending::Replies, true)] {
            let start = Outgoing { sending: start, canary: false };
            let ground = Ground { start, lock: None, origin: "https://support.example.org".to_owned() };
            let live = super::Live::new(super::ServiceSettings::default()).with_ground(ground);
            assert_eq!(live.serves_team(), opens);
            let (stop, stopped) = tokio::sync::watch::channel(false);
            let pause = super::StopPause { stop: stopped, beats: super::Heartbeats::default(), beat: None };
            let key = mail::reply::ReplyKey::from_hex("0f".repeat(32).as_bytes(), "reply_key")?;
            let task = tokio::spawn(super::settle_unknown(
                pool.clone(),
                (secrets.clone(), None),
                std::sync::Arc::new(mail::reply::ReplyKeys::new(key, None)),
                domain::ConversationPrefix::parse("WS")?,
                live,
                pause,
            ));
            let wait = std::time::Duration::from_secs(if opens { 20 } else { 1 });
            // La connexion est refermée aussitôt : seul compte que la tâche soit venue.
            assert_eq!(tokio::time::timeout(wait, server.accept()).await.is_ok(), opens, "{start:?}");
            stop.send(true)?;
            assert_eq!(task.await?, super::Exit::Stopped);
        }
        std::fs::remove_dir_all(secrets)?;
        Ok(())
    }

    /// P2-T37b : l'arrêt d'urgence est une seule ligne ; accusés et formulaire laissés au fichier n'empêchent pas de démarrer.
    #[test]
    fn ac_p2_t37_emergency_stop_is_one_line() -> anyhow::Result<()> {
        let staging = include_str!("../../../deploy/stack/config.toml");
        let lit = "auto_ack = true\nform_ack_from = \"support@example.org\"\nwidget_enabled = true";
        for (line, starts) in [("send_replies = true", true), ("send_replies = false", true), ("", false)] {
            let config = parse_config(&format!("{line}\n{lit}\n{staging}"))?.0;
            assert_eq!(auto_acks(&config).is_ok() && super::contact_form(&config)?.is_some(), starts, "{line}");
        }
        let config = parse_config(&format!("send_replies = false\nform_ack_from = \"a@example.org\"\n{staging}"))?.0;
        assert!(form_ack_from(&config)?.is_some());
        Ok(())
    }

    /// P2-T37b : le traitement attend la première lecture des réglages ; avant elle, les accusés semblent éteints et ceux qui
    /// attendent seraient annulés.
    #[tokio::test]
    async fn ac_p2_t37_processing_waits_for_the_settings() -> anyhow::Result<()> {
        use domain::outgoing::{Ground, Outgoing};
        let (pool, _db) = testkit::db::fresh().await.map_err(|e| anyhow::anyhow!(e.to_string()))?;
        let origin = "https://support.example.org".to_owned();
        sqlx::query("UPDATE service_settings SET mail_version = 1, mail_sending = 'replies_acks', mail_origin = $1")
            .bind(&origin)
            .execute(&pool)
            .await?;
        let ground = Ground { start: Outgoing::default(), lock: None, origin };
        let live = super::Live::new(super::ServiceSettings::default()).with_ground(ground);
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let mut pause = super::StopPause { stop: stopped, beats: super::Heartbeats::default(), beat: None };
        live.hold();
        assert!(!live.outgoing().acks());
        let erasure = jobs::erasure::Verdict::default();
        erasure.set(&Ok(jobs::erasure::Pass::default()));
        assert!(super::known(&erasure, &live, &pool, &mut pause).await && live.outgoing().acks());
        let mute = sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://127.0.0.1:1/absente")?;
        live.hold();
        stop.send(true)?;
        let stopped = super::known(&erasure, &live, &mute, &mut pause).await;
        assert!(!stopped, "arrêt demandé, rien de lu : rien n'est traité");
        let before = jobs::erasure::Verdict::default();
        assert!(!super::known(&before, &live, &pool, &mut pause).await, "effacements pas encore rejoués");
        Ok(())
    }

    /// P3-T1c : le démarrage lui-même refuse le mauvais réglage, avant toute lecture en base.
    #[tokio::test]
    async fn ac_p3_t1c_bad_form_ack_setting_refuses_to_start() -> anyhow::Result<()> {
        let staging = include_str!("../../../deploy/stack/config.toml");
        let (mut config, _, _, _) = parse_config(staging)?;
        config.form_ack_from = Some("support@example.org".into());
        let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://127.0.0.1:1/absente")?;
        let refused = check_mailboxes_at_startup(&pool, &config).await.err().map(|e| e.to_string());
        assert_eq!(refused.as_deref(), Some("form_ack_from exige auto_ack = true"));
        Ok(())
    }

    /// P2-T4b (revue de la PR 275) : l'auto-clôture, irréversible, est éteinte tant que la configuration ne l'allume
    /// pas ; une faute de frappe est refusée.
    #[test]
    fn ac_p2_t4_auto_close_disabled_by_default() -> anyhow::Result<()> {
        let staging = include_str!("../../../deploy/stack/config.toml");
        let (config, _, _, _) = parse_config(staging)?;
        assert_eq!(auto_close(&config), AutoClose::Off, "le staging n'allume pas l'auto-clôture");
        let (config, _, _, _) = parse_config(&format!("{staging}\nauto_close = true\n"))?;
        assert_eq!(auto_close(&config), AutoClose::On);
        assert!(parse_config(&format!("{staging}\nautoclose = true\n")).is_err());
        Ok(())
    }

    /// P2-T4c : délais d'auto-statut et objectifs SLA réglables. Absents : les défauts (168 h, 720 h ; 24 h, 72 h) ;
    /// hors bornes ou faute de frappe : refusés au démarrage.
    #[test]
    fn ac_p2_t4_config_delays_and_sla() -> anyhow::Result<()> {
        use domain::conversation::Priority;
        use domain::sla::{AutoDelays, SlaPolicy, SlaTargets};
        let staging = include_str!("../../../deploy/stack/config.toml");
        let (config, _, _, _) = parse_config(staging)?;
        assert_eq!(auto_delays(&config)?, AutoDelays::default());
        assert_eq!(sla_policy(&config)?, SlaPolicy::default());
        let set = "auto_resolve_hours = 48\nauto_close_hours = 336\n[sla.urgent]\nfirst_response_hours = 4\nresolution_hours = 24\n";
        let (config, _, _, _) = parse_config(&format!("{staging}\n{set}"))?;
        assert_eq!(auto_delays(&config)?, AutoDelays::from_hours(48, 336)?);
        let urgent = SlaTargets::from_hours(4, 24)?;
        assert_eq!(sla_policy(&config)?, SlaPolicy::default().with(Priority::Urgent, urgent));
        let (config, _, _, _) = parse_config(&format!("{staging}\nauto_resolve_hours = 1\n"))?;
        assert!(auto_delays(&config).is_err(), "sous le plancher de 24 h");
        let (config, _, _, _) = parse_config(&format!("{staging}\nauto_close_hours = 100\n"))?;
        assert!(auto_delays(&config).is_err(), "sous le plancher de 168 h");
        let late = "[sla.low]\nfirst_response_hours = 80\nresolution_hours = 72\n";
        let (config, _, _, _) = parse_config(&format!("{staging}\n{late}"))?;
        assert!(sla_policy(&config).is_err(), "première réponse après la résolution");
        assert!(
            parse_config(&format!("{staging}\n[sla.critique]\nfirst_response_hours = 1\nresolution_hours = 2\n"))
                .is_err()
        );
        assert!(
            parse_config(&format!("{staging}\n[sla.high]\nfirst_response_hours = 1\n")).is_err(),
            "objectif incomplet"
        );
        Ok(())
    }

    /// P2-T8b4 : sans `[retention]`, rien n'est jamais supprimé (décision du propriétaire du 8 déc. 2026). Le mode est
    /// toujours écrit ; une durée trop courte, une table vide ou une faute de frappe arrête `app`.
    #[test]
    fn ac_p2_t8b_retention_off_by_default() -> anyhow::Result<()> {
        let staging = include_str!("../../../deploy/stack/config.toml");
        let read = |table: &str| parse_config(&format!("{staging}\n{table}")).and_then(|(c, ..)| retention(&c));
        assert_eq!(read("")?, None, "le staging ne supprime rien");
        assert_eq!(
            read("[retention]\nmode = \"count\"\nraw_days = 90\nsent_file_days = 365\n")?,
            Some(RetentionPolicy::from_days(RetentionMode::Count, Some(90), Some(365))?)
        );
        assert_eq!(
            read("[retention]\nmode = \"delete\"\nraw_days = 45\n")?,
            Some(RetentionPolicy::from_days(RetentionMode::Delete, Some(45), None)?)
        );
        for refused in [
            "raw_days = 90",
            "mode = \"delete\"",
            "mode = \"on\"\nraw_days = 90",
            "mode = \"delete\"\nraw_days = 44",
            "mode = \"delete\"\nsent_file_days = 89",
            "mode = \"delete\"\nraw_day = 90",
        ] {
            assert!(read(&format!("[retention]\n{refused}\n")).is_err(), "{refused}");
        }
        let homeless: String =
            staging.lines().filter(|l| !l.starts_with("blob_dir")).map(|l| format!("{l}\n")).collect();
        let (config, ..) = parse_config(&format!("{homeless}[retention]\nmode = \"count\"\nraw_days = 90\n"))?;
        assert!(retention(&config).is_err(), "sans blob_dir, la tâche ne tournerait jamais");
        Ok(())
    }

    /// P1-T9b3 : l'envoi des réponses est éteint tant que la configuration ne le demande pas ; une faute de frappe est refusée.
    #[test]
    fn ac_p1_t9b_worker_disabled_by_default() -> anyhow::Result<()> {
        let staging = include_str!("../../../deploy/stack/config.toml");
        let (config, _, _, _) = parse_config(staging)?;
        assert!(config.send_replies.is_none(), "la configuration de staging n'active pas l'envoi");
        let (config, _, _, _) = parse_config(&format!("{staging}\nsend_replies = true\n"))?;
        assert_eq!(config.send_replies, Some(true));
        assert!(parse_config(&format!("{staging}\nsend_reply = true\n")).is_err());
        Ok(())
    }

    /// P1-T2 : une boîte activée sans secret valide, sans dossier d'identifiants ou sans `blob_dir` refuse le démarrage.
    #[test]
    fn ac_p1_t2_startup_refuses_missing_mailbox_secret() -> anyhow::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("waqf-mailboxes-{}", std::process::id()));
        let (credentials, blobs) = (root.join("credentials"), root.join("blobs"));
        for dir in [&credentials, &blobs] {
            std::fs::create_dir_all(dir)?;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        std::fs::write(credentials.join("mailbox-ok"), "aaaa")?;
        std::fs::set_permissions(credentials.join("mailbox-ok"), std::fs::Permissions::from_mode(0o400))?;
        let mailbox = |secret: &str| -> anyhow::Result<store::mailboxes::MailboxConfig> {
            Ok(store::mailboxes::MailboxConfig {
                id: domain::MailboxId::parse("01890000-0000-7000-8000-000000000001")?,
                secret_ref: domain::mailbox::SecretName::parse(secret)?,
                send_secret: None,
                junk_folder: None,
                sent_folder: None,
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                login: "support@example.org".into(),
                authserv_id: None,
                reply_domain: "example.org".into(),
                plus_addressing: false,
            })
        };
        let (ok, missing) = ([mailbox("mailbox-ok")?], [mailbox("mailbox-ok")?, mailbox("mailbox-absent")?]);
        assert!(check_mailboxes(&[], None, None).is_ok(), "sans boîte activée, rien ne change");
        assert!(check_mailboxes(&ok, Some(&credentials), Some(&blobs)).is_ok());
        let refused = check_mailboxes(&missing, Some(&credentials), Some(&blobs)).err().map(|e| format!("{e:#}"));
        assert!(refused.as_deref().is_some_and(|e| e.contains("mailbox-absent") && !e.contains("aaaa")), "{refused:?}");
        // Le secret propre à l'envoi est contrôlé comme celui de la réception (P2-T38a).
        for (name, starts) in [("mailbox-ok", true), ("mailbox-send", false)] {
            let mut separate = mailbox("mailbox-ok")?;
            separate.send_secret = Some(domain::mailbox::SecretName::parse(name)?);
            let refused =
                check_mailboxes(&[separate], Some(&credentials), Some(&blobs)).err().map(|e| format!("{e:#}"));
            assert_eq!(refused.is_none(), starts, "{refused:?}");
            assert!(refused.is_none_or(|e| e.contains(name)), "le message nomme le secret");
        }
        assert!(check_mailboxes(&ok, None, Some(&blobs)).is_err());
        assert!(check_mailboxes(&ok, Some(&credentials), None).is_err());
        std::fs::set_permissions(&blobs, std::fs::Permissions::from_mode(0o755))?;
        assert!(check_mailboxes(&ok, Some(&credentials), Some(&blobs)).is_err());
        std::fs::remove_dir_all(root)?;
        Ok(())
    }

    /// P1-T5c2 : une boîte à `plus_addressing` sans `reply_key`, ou une clé invalide, refuse le démarrage ; sans boîte
    /// à `plus_addressing`, la clé est facultative. Le message nomme le secret, jamais sa valeur.
    #[test]
    fn ac_p1_t5_startup_refuses_plus_addressing_without_reply_key() -> anyhow::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("waqf-reply-key-{}", std::process::id()));
        let (credentials, blobs) = (root.join("credentials"), root.join("blobs"));
        for dir in [&credentials, &blobs] {
            std::fs::create_dir_all(dir)?;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let write = |name: &str, value: &str| -> anyhow::Result<()> {
            // Fichier en lecture seule (0440) : le remplacer, pas le réécrire (refusé hors de root, comme en CI).
            let _ = std::fs::remove_file(credentials.join(name));
            std::fs::write(credentials.join(name), value)?;
            Ok(std::fs::set_permissions(credentials.join(name), std::fs::Permissions::from_mode(0o440))?)
        };
        write("mailbox-ok", "aaaa")?;
        let mailbox = |plus_addressing: bool| -> anyhow::Result<store::mailboxes::MailboxConfig> {
            Ok(store::mailboxes::MailboxConfig {
                id: domain::MailboxId::parse("01890000-0000-7000-8000-000000000001")?,
                secret_ref: domain::mailbox::SecretName::parse("mailbox-ok")?,
                send_secret: None,
                junk_folder: None,
                sent_folder: None,
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                login: "support@example.org".into(),
                authserv_id: None,
                reply_domain: "example.org".into(),
                plus_addressing,
            })
        };
        let check = |plus| -> anyhow::Result<anyhow::Result<()>> {
            Ok(check_mailboxes(&[mailbox(plus)?], Some(&credentials), Some(&blobs)))
        };
        assert!(check(false)?.is_ok(), "clé facultative sans plus_addressing");
        let refused = check(true)?.err().map(|e| format!("{e:#}"));
        assert!(refused.as_deref().is_some_and(|e| e.contains("reply_key")), "{refused:?}");
        let bad = "0f".repeat(31);
        write("reply_key", &bad)?;
        let refused = check(false)?.err().map(|e| format!("{e:#}"));
        assert!(refused.as_deref().is_some_and(|e| e.contains("reply_key") && !e.contains(&bad)), "{refused:?}");
        write("reply_key", &format!("{}\n", "0f".repeat(32)))?;
        assert!(check(true)?.is_ok());
        std::fs::remove_dir_all(root)?;
        Ok(())
    }

    /// Relecture de #62 : boîtes trop nombreuses, incohérentes ou en XOAUTH2 refusent le démarrage ; seule une base
    /// injoignable le reporte (contrôle refait par la relève).
    #[test]
    fn ac_p1_t1_startup_refuses_invalid_mailboxes() {
        use store::mailboxes::MailboxError::{Corrupt, Database, TooMany, Unsupported};
        for refused in [TooMany, Corrupt("x".into()), Unsupported("x".into())] {
            assert!(check_found(Err(refused), None, None).is_err());
        }
        assert!(check_found(Err(Database { sqlstate: None }), None, None).is_ok());
    }

    /// P1-T1d : l'arrêt interrompt la pause de la relève tout de suite, quel que soit le délai demandé.
    #[tokio::test]
    async fn ac_p1_t1_ingest_pause_stops_on_shutdown() {
        use jobs::reception::Pause;
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let mut pause = StopPause { stop: stopped, beats: Heartbeats::default(), beat: None };
        assert!(pause.pause(std::time::Duration::from_millis(1)).await, "sans arrêt, la relève continue");
        let started = std::time::Instant::now();
        let waiting = tokio::spawn(async move { pause.pause(domain::limits::INGEST_MAX_BACKOFF).await });
        let _ = stop.send(true);
        assert!(matches!(waiting.await, Ok(false)));
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    /// Audit du 22 déc. 2026 (T3) : à l'arrêt, les délais des tâches courent ensemble, pas l'un après l'autre ; une tâche
    /// qui finit dans le sien n'est pas dite coupée, même attendue après une tâche bloquée.
    #[tokio::test]
    async fn ac_p1_t18_shutdown_graces_run_together() {
        // Avant de lancer les tâches : leurs délais courent dès leur création.
        let started = std::time::Instant::now();
        let stuck = |name| (name, tokio::spawn(std::future::pending::<()>()));
        let late = tokio::spawn(tokio::time::sleep(Duration::from_millis(600)));
        let quick = tokio::spawn(tokio::time::sleep(Duration::from_millis(100)));
        let captured = Captured::default();
        let writer = captured.clone();
        let logs = tracing_subscriber::fmt().json().with_writer(move || writer.clone()).finish();
        let _guard = tracing::subscriber::set_default(logs);
        let tasks = vec![stuck("a"), stuck("b"), stuck("c"), stuck("d"), ("envoi", late), ("e", quick)];
        let grace = |name: &str| Duration::from_millis(if name == "envoi" { 5_000 } else { 400 });
        assert_eq!(finish_tasks(tasks, grace).await, ["a", "b", "c", "d"]);
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(600) && elapsed < Duration::from_millis(1_400), "{elapsed:?}");
        // La tâche tourne encore quand la ligne s'écrit : le journal ne dit pas qu'elle est déjà interrompue.
        let lines = String::from_utf8(captured.0.lock().map(|b| b.clone()).unwrap_or_default()).unwrap_or_default();
        assert_eq!(lines.matches("encore en cours à l'arrêt").count(), 4, "{lines}");
        assert!(!lines.contains("interrompue"), "{lines}");
    }

    /// Audit du 22 déc. 2026 (T3) : la tâche d'envoi a le temps de la plus longue session SMTP et de noter l'issue, sans
    /// atteindre la fin du bail ; les autres gardent leur délai court.
    #[test]
    fn ac_p1_t9b_shutdown_leaves_time_to_the_send_in_progress() {
        let session = Duration::from_secs(domain::limits::SMTP_SESSION_MAX_SECS);
        assert!(shutdown_grace("envoi") >= session + Duration::from_secs(10));
        assert!(shutdown_grace("envoi") < Duration::from_secs(domain::limits::OUTBOX_LEASE_SECS));
        for other in ["releve", "traitement", "controle_envoyes"] {
            assert_eq!(shutdown_grace(other), domain::limits::INGEST_SHUTDOWN_GRACE, "{other}");
        }
    }

    /// Audit du 22 déc. 2026 (T3) : une requête web qui ne finit pas ne retient pas l'arrêt au-delà de son délai, compté
    /// depuis la demande d'arrêt ; une erreur du serveur est rendue.
    #[tokio::test]
    async fn ac_p1_t18_web_server_does_not_hold_the_shutdown() -> anyhow::Result<()> {
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let grace = Duration::from_millis(200);
        let mut serving =
            tokio::spawn(serve_until_stopped(std::future::pending::<std::io::Result<()>>(), stopped.clone(), grace));
        assert!(tokio::time::timeout(grace * 3, &mut serving).await.is_err(), "sans arrêt demandé, le serveur sert");
        stop.send(true)?;
        tokio::time::timeout(Duration::from_secs(5), serving).await???;
        let failed = std::future::ready(Err(std::io::Error::other("socket")));
        assert!(serve_until_stopped(failed, stopped, grace).await.is_err());
        Ok(())
    }

    /// Audit du 22 déc. 2026 (T3) : un travail bloquant en cours (échange avec `render`, jusqu'à 45 s) ne retient pas la
    /// fin du processus au-delà de son délai.
    #[test]
    fn ac_p1_t18_blocking_work_does_not_hold_the_exit() -> anyhow::Result<()> {
        let started = std::time::Instant::now();
        let work = async {
            let (began, begun) = tokio::sync::oneshot::channel();
            drop(tokio::task::spawn_blocking(move || {
                let _ = began.send(());
                std::thread::sleep(Duration::from_secs(4));
            }));
            begun.await?;
            Ok(7)
        };
        assert_eq!(run_then_quit(work, Duration::from_millis(100))?, 7);
        assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
        Ok(())
    }

    /// Audit du 22 déc. 2026 (T3) : la pause dit que l'arrêt est demandé, ce que chaque lot lit entre deux éléments.
    #[test]
    fn ac_p1_t18_pause_tells_batches_to_stop() -> anyhow::Result<()> {
        use jobs::reception::Pause;
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let pause = StopPause { stop: stopped, beats: Heartbeats::default(), beat: None };
        assert!(!pause.stopping());
        stop.send(true)?;
        assert!(pause.stopping());
        Ok(())
    }

    /// P2-T8b1-suite : la relève attend le premier passage de la tâche `effacement` ; un arrêt la libère.
    #[tokio::test]
    async fn ac_p2_t8b_reception_task_waits_for_erasure() -> anyhow::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("waqf-ingest-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let pause = StopPause { stop: stopped, beats: Heartbeats::default(), beat: None };
        let verdict = std::sync::Arc::new(jobs::erasure::Verdict::default());
        // Base fermée : dès qu'elle commence, la relève écrit qu'elle ne lit pas les boîtes.
        let pool = sqlx::PgPool::connect_lazy("postgres://personne@127.0.0.1:1/rien")?;
        pool.close().await;
        let captured = Captured::default();
        let writer = captured.clone();
        let logs = tracing_subscriber::fmt().with_writer(move || writer.clone()).finish();
        let _guard = tracing::subscriber::set_default(logs);
        let started = || captured.0.lock().map(|bytes| !bytes.is_empty()).map_err(|_| anyhow::anyhow!("tampon"));
        let start = || {
            super::ingest(pool.clone(), Some(dir.clone()), verdict.clone(), std::sync::Arc::default(), pause.clone())
        };
        let waiting = start();
        tokio::pin!(waiting);
        assert!(tokio::time::timeout(Duration::from_millis(200), &mut waiting).await.is_err());
        assert!(!started()?, "elle attend le premier passage");
        verdict.set(&Ok(jobs::erasure::Pass::default()));
        assert!(tokio::time::timeout(Duration::from_millis(200), start()).await.is_err());
        assert!(started()?, "elle commence");
        stop.send(true)?;
        assert_eq!((waiting.await, start().await), (Exit::Stopped, Exit::Stopped), "un arrêt la libère");
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    /// Audit du 22 déc. 2026 (R1) : `app images-retry [config]`, sans autre argument.
    #[test]
    fn ac_p1_t7_images_retry_command() -> anyhow::Result<()> {
        let args = |list: &[&str]| parse_args(&list.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>());
        assert_eq!(args(&["images-retry"])?, (Command::ImagesRetry, "config.toml".into()));
        assert_eq!(args(&["images-retry", "/etc/x.toml"])?, (Command::ImagesRetry, "/etc/x.toml".into()));
        assert!(args(&["images-retry", "--force"]).is_err());
        Ok(())
    }

    /// P2-T52b : les deux commandes de la minuterie ; un mot inconnu n'est jamais pris pour « rien à installer ».
    #[test]
    fn ac_p2_t52_update_commands() -> anyhow::Result<()> {
        let args = |list: &[&str]| parse_args(&list.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>());
        let seen = |release, content, install| -> anyhow::Result<Command> {
            Ok(Command::UpdateSeen(Some(Update { release: Release::parse(release)?, content, install })))
        };
        assert_eq!(args(&["update-due", "/etc/x.toml"])?, (Command::UpdateDue, "/etc/x.toml".into()));
        assert_eq!(args(&["update-seen", "none", "/etc/x.toml"])?, (Command::UpdateSeen(None), "/etc/x.toml".into()));
        let flaw = args(&["update-seen", "1.2.3", "security", "alone", "/etc/x.toml"])?;
        assert_eq!(flaw, (seen("1.2.3", Content::Security, Install::Alone)?, "/etc/x.toml".into()));
        let plain = args(&["update-seen", "1.2.3", "ordinary", "by-hand"])?;
        assert_eq!(plain, (seen("1.2.3", Content::Ordinary, Install::ByHand)?, "config.toml".into()));
        for wrong in [
            &["update-seen"][..],
            &["update-seen", "1.2.3"],
            &["update-seen", "1.2.3", "security"],
            &["update-seen", "1.2", "security", "alone"],
            &["update-seen", "1.2.3", "alone", "security"],
            &["update-seen", "1.2.3", "security", "yes"],
            &["update-due", "a.toml", "b.toml"],
        ] {
            assert!(args(wrong).is_err(), "{wrong:?}");
        }
        Ok(())
    }

    /// P2-T52b : un mot par question ; une base injoignable est une erreur, jamais une permission d'installer.
    #[tokio::test]
    async fn ac_p2_t52_update_answers() -> anyhow::Result<()> {
        let (pool, _db) = testkit::db::fresh().await.map_err(|e| anyhow::anyhow!(e.to_string()))?;
        let mut conn = pool.acquire().await?;
        // 15 janvier 2027, 8 h UTC ; au départ, l'heure choisie est 3 h.
        let at = |hour: i64| domain::Timestamp::from_unix_micros(1_800_000_000_000_000 + (hour - 8) * 3_600_000_000);
        for (hour, word) in [(3, "now"), (4, "later")] {
            assert_eq!(super::update_word(&mut conn, &Command::UpdateDue, at(hour)?).await?, word);
        }
        let update = Update { release: Release::parse("1.2.3")?, content: Content::Security, install: Install::Alone };
        let found = Command::UpdateSeen(Some(update));
        assert_eq!(super::update_word(&mut conn, &found, at(3)?).await?, "wait", "prévenir seulement");
        sqlx::query("UPDATE service_settings SET updates_mode = 'security'").execute(&pool).await?;
        assert_eq!(super::update_word(&mut conn, &found, at(3)?).await?, "install");
        assert_eq!(super::update_word(&mut conn, &Command::UpdateSeen(None), at(3)?).await?, "wait");
        assert!(super::update_word(&mut conn, &Command::ImagesRetry, at(3)?).await.is_err());

        let (mut config, _, _, _) = parse_config(include_str!("../../../deploy/stack/config.toml"))?;
        config.database_url = sqlx::ConnectOptions::to_url_lossy(&*pool.connect_options()).to_string();
        assert_eq!(super::update_answer(&config, &found).await?, "install");
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        config.database_url = format!("postgres://app_rw@{closed}/waqf?sslmode=disable");
        assert!(super::update_answer(&config, &found).await.is_err());
        Ok(())
    }

    /// Audit du 22 déc. 2026 (R1) : base injoignable, la commande échoue ; elle n'annonce jamais « 0 image » à tort.
    #[tokio::test]
    async fn ac_p1_t7_images_retry_reports_an_unreachable_database() -> anyhow::Result<()> {
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let (mut config, _, _, _) = parse_config(include_str!("../../../deploy/stack/config.toml"))?;
        config.database_url = format!("postgres://app_rw@{closed}/waqf?sslmode=disable");
        assert!(images_retry(&config).await.is_err());
        Ok(())
    }

    /// Le corps du programme rend ses erreurs, au lieu de finir en succès.
    #[tokio::test]
    async fn ac_p1_t18_program_reports_unusable_arguments() {
        for refused in [&["--inconnu"][..], &["owner-add"], &["/dossier/absent/config.toml"]] {
            assert!(run(refused.iter().map(|a| (*a).to_owned()).collect()).await.is_err(), "{refused:?}");
        }
    }

    /// L'heure réelle dans `delay` (le battement du binaire lit l'horloge du système).
    fn later(delay: Duration) -> anyhow::Result<domain::Timestamp> {
        use domain::ports::Clock;
        let micros = i64::try_from(delay.as_micros())?;
        Ok(domain::Timestamp::from_unix_micros(web::SystemClock.now().as_unix_micros() + micros)?)
    }

    const GRACE: Duration = domain::limits::TASK_STALL_GRACE;
    const MINUTE: Duration = Duration::from_mins(1);

    /// P1-T18b : chaque mise en attente bat, et annonce sa durée ; sans battement depuis plus longtemps que l'attente
    /// annoncée plus la marge, la boucle est dite muette.
    #[tokio::test]
    async fn ac_p1_t18_pause_beats_and_announces_its_delay() -> anyhow::Result<()> {
        use domain::ports::TaskHealth;
        use jobs::reception::Pause;
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let beats = Heartbeats::default();
        let mut pause = StopPause { stop: stopped, beats: beats.clone(), beat: None }.named("envoi");
        assert_eq!(beats.stalled(later(GRACE + MINUTE)?), ["envoi"], "jamais battu : muette après la marge");
        let _ = stop.send(true);
        let rest = Duration::from_hours(5);
        assert!(!pause.pause(rest).await, "arrêt demandé : la pause rend la main");
        assert_eq!(beats.stalled(later(rest + GRACE - MINUTE)?), [""; 0], "attente de 5 h annoncée");
        assert_eq!(beats.stalled(later(rest + GRACE + MINUTE)?), ["envoi"], "5 h et la marge sont passées");
        Ok(())
    }

    /// Audit du 22 déc. 2026 (D-7) : entre deux éléments d'un lot (envois de 240 s au plus, 20 par passage), la boucle bat : un
    /// long passage qui avance n'est pas dit muet.
    #[tokio::test]
    async fn ac_p1_t18_each_item_of_a_batch_beats() -> anyhow::Result<()> {
        use domain::ports::TaskHealth;
        use jobs::reception::Pause;
        let (_stop, stopped) = tokio::sync::watch::channel(false);
        let beats = Heartbeats::default();
        let pause = StopPause { stop: stopped, beats: beats.clone(), beat: None }.named("envoi");
        tokio::time::sleep(Duration::from_millis(400)).await;
        let limit = GRACE - Duration::from_millis(200);
        assert_eq!(beats.stalled(later(limit)?), ["envoi"], "témoin : sans battement, l'échéance d'origine est passée");
        assert!(!pause.stopping());
        assert_eq!(beats.stalled(later(limit)?), [""; 0], "un élément de plus : la boucle vit");
        Ok(())
    }

    /// P1-T18b : une tâche surveillée bat sous son nom ; sans objet, elle est retirée des battements.
    #[tokio::test]
    async fn ac_p1_t18_supervised_task_is_named_then_retired_when_it_ends() -> anyhow::Result<()> {
        use domain::ports::TaskHealth;
        let (_stop, stopped) = tokio::sync::watch::channel(false);
        let beats = Heartbeats::default();
        let pause = StopPause { stop: stopped, beats: beats.clone(), beat: None };
        let stuck = spawn_supervised("releve", |_pause| std::future::pending::<Exit>(), pause.clone());
        let done = spawn_supervised("envoi", |_pause| std::future::ready(Exit::Disabled), pause);
        done.await?;
        assert_eq!(beats.stalled(later(GRACE + MINUTE)?), ["releve"], "bloquée : muette ; finie : retirée");
        stuck.abort();
        Ok(())
    }

    /// P1-T18b : l'attente de la surveillance avant une relance ne bat pas. Sinon une tâche qui meurt à chaque relance
    /// passerait pour vivante, toutes les 30 s, pour toujours.
    #[tokio::test]
    async fn ac_p1_t18_restart_wait_does_not_beat() -> anyhow::Result<()> {
        use domain::ports::TaskHealth;
        let (_stop, stopped) = tokio::sync::watch::channel(false);
        let beats = Heartbeats::default();
        let pause = StopPause { stop: stopped, beats: beats.clone(), beat: None };
        let dying = spawn_supervised("traitement", |_pause| std::future::ready(Exit::Failed), pause);
        // La tâche est morte tout de suite : la surveillance attend maintenant `TASK_RESTART_DELAY` avant de la relancer.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let after_grace = later(GRACE + domain::limits::TASK_RESTART_DELAY / 2)?;
        assert_eq!(
            beats.stalled(after_grace),
            ["traitement"],
            "l'échéance d'origine tient, l'attente ne l'a pas repoussée"
        );
        dying.abort();
        Ok(())
    }

    #[test]
    fn ac_p0_t7_secret_file_required_under_systemd() -> anyhow::Result<()> {
        let dir = std::env::temp_dir().join(format!("waqf-secret-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("present"), "abc\n")?;
        std::fs::write(dir.join("long"), "a".repeat(domain::limits::SECRET_FILE_MAX_BYTES + 1))?;
        let env = || Some("variable".to_owned());
        assert_eq!(secret_from("present", Some(dir.clone()), env())?, "abc");
        assert!(secret_from("absent", Some(dir.clone()), env()).is_err(), "pas de repli sur la variable sous systemd");
        assert!(secret_from("long", Some(dir.clone()), None).is_err());
        assert_eq!(secret_from("absent", None, env())?, "variable");
        assert!(secret_from("absent", None, None).is_err());
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn ac_p0_t8c_command_line() -> anyhow::Result<()> {
        let (command, path) = parse_args(&args(&["bootstrap-admin", "--email", "a@example.org", "c.toml"]))?;
        assert_eq!((command, path.to_str()), (Command::BootstrapAdmin("a@example.org".into()), Some("c.toml")));
        assert_eq!(parse_args(&args(&[]))?, (Command::Serve, "config.toml".into()));
        assert_eq!(parse_args(&args(&["c.toml"]))?, (Command::Serve, "c.toml".into()));
        for bad in [&["bootstrap-admin"][..], &["bootstrap-admin", "a@example.org"], &["a.toml", "b.toml"]] {
            assert!(parse_args(&args(bad)).is_err(), "{bad:?}");
        }
        Ok(())
    }

    #[test]
    fn ac_p5_t14_owner_command_line() -> anyhow::Result<()> {
        let add = parse_args(&args(&["owner-add", "--email", "a@example.org", "c.toml"]))?;
        assert_eq!(add, (Command::OwnerAdd("a@example.org".into()), "c.toml".into()));
        let remove = parse_args(&args(&["owner-remove", "--email", "a@example.org"]))?;
        assert_eq!(remove, (Command::OwnerRemove("a@example.org".into()), "config.toml".into()));
        for bad in [&["owner-add"][..], &["owner-add", "a@example.org"], &["owner-remove", "--mail", "a@example.org"]] {
            assert!(parse_args(&args(bad)).is_err(), "{bad:?}");
        }
        Ok(())
    }

    #[test]
    fn ac_p5_t14_agent_reset_command_line() -> anyhow::Result<()> {
        let reset = parse_args(&args(&["agent-reset", "--email", "a@example.org", "c.toml"]))?;
        assert_eq!(reset, (Command::AgentReset("a@example.org".into()), "c.toml".into()));
        let default = parse_args(&args(&["agent-reset", "--email", "a@example.org"]))?;
        assert_eq!(default, (Command::AgentReset("a@example.org".into()), "config.toml".into()));
        for bad in
            [&["agent-reset"][..], &["agent-reset", "a@example.org"], &["agent-reset", "--mail", "a@example.org"]]
        {
            assert!(parse_args(&args(bad)).is_err(), "{bad:?}");
        }
        Ok(())
    }

    /// Refusée à la frontière, avant toute connexion à la base.
    #[tokio::test]
    async fn ac_p5_t14_agent_reset_refuses_bad_address() -> anyhow::Result<()> {
        let (config, _, _, _) = parse_config(include_str!("../../../deploy/stack/config.toml"))?;
        let refused = super::agent_reset(&config, "pas-une-adresse").await.err().map(|e| e.to_string());
        assert_eq!(refused.as_deref(), Some("adresse email invalide"));
        Ok(())
    }

    /// P2-T10a : la commande de la marche parallèle ne connaît que les deux modes, après l'adresse de la boîte.
    #[test]
    fn ac_p2_t10_send_mode_command_line() -> anyhow::Result<()> {
        use domain::mailbox::SendMode;
        use store::send_mode::Waiting;
        let box_ = || "support@example.org".to_owned();
        let off = parse_args(&args(&["mailbox-send-mode", "--address", "support@example.org", "parallel", "c.toml"]))?;
        assert_eq!(off, (Command::MailboxSendMode(box_(), SendMode::Parallel, Waiting::Refuse), "c.toml".into()));
        let forced =
            parse_args(&args(&["mailbox-send-mode", "--address", "support@example.org", "parallel", "--force"]))?;
        assert_eq!(forced, (Command::MailboxSendMode(box_(), SendMode::Parallel, Waiting::Hold), "config.toml".into()));
        let on = parse_args(&args(&["mailbox-send-mode", "--address", "support@example.org", "live"]))?;
        assert_eq!(on, (Command::MailboxSendMode(box_(), SendMode::Live, Waiting::Refuse), "config.toml".into()));
        for bad in [
            &["mailbox-send-mode"][..],
            &["mailbox-send-mode", "--address", "support@example.org"],
            &["mailbox-send-mode", "--address", "support@example.org", "off"],
            &["mailbox-send-mode", "--email", "support@example.org", "live"],
            &["mailbox-send-mode", "support@example.org", "live"],
            &["mailbox-send-mode", "--address", "support@example.org", "live", "--force"],
        ] {
            assert!(parse_args(&args(bad)).is_err(), "{bad:?}");
        }
        Ok(())
    }

    /// Une adresse de boîte invalide est refusée avant toute connexion à la base.
    #[tokio::test]
    async fn ac_p2_t10_send_mode_command_refuses_bad_address() -> anyhow::Result<()> {
        let (config, _, _, _) = parse_config(include_str!("../../../deploy/stack/config.toml"))?;
        let mode = domain::mailbox::SendMode::Parallel;
        let refused = super::send_mode_change(&config, "pas-une-adresse", mode, store::send_mode::Waiting::Hold)
            .await
            .err()
            .map(|e| e.to_string());
        assert_eq!(refused.as_deref(), Some("adresse email invalide"));
        Ok(())
    }

    /// Une adresse invalide est refusée à la frontière, avant toute connexion à la base.
    #[tokio::test]
    async fn ac_p5_t14_owner_command_refuses_bad_address() -> anyhow::Result<()> {
        let (config, _, _, _) = parse_config(include_str!("../../../deploy/stack/config.toml"))?;
        for add in [true, false] {
            let refused = super::owner_change(&config, "pas-une-adresse", add).await.err().map(|e| e.to_string());
            assert_eq!(refused.as_deref(), Some("adresse email invalide"));
        }
        Ok(())
    }

    #[test]
    fn ac_p4_t3_articles_import_command_line() -> anyhow::Result<()> {
        let line = ["articles-import", "--email", "a@example.org", "--from", "/imports/e"];
        let wanted = || Command::ArticlesImport("a@example.org".into(), "/imports/e".into());
        assert_eq!(parse_args(&args(&line))?, (wanted(), "config.toml".into()));
        assert_eq!(parse_args(&args(&[&line[..], &["c.toml"]].concat()))?, (wanted(), "c.toml".into()));
        let replies = ["responses-import", "--email", "a@example.org", "--from", "/imports/e"];
        let wanted = Command::ResponsesImport("a@example.org".into(), "/imports/e".into());
        assert_eq!(parse_args(&args(&replies))?, (wanted, "config.toml".into()));
        for bad in [
            &line[..1],
            &line[..3],
            &line[..4],
            &["articles-import", "--mail", "a@example.org", "--from", "/imports/e"],
            &["articles-import", "--email", "a@example.org", "--out", "/imports/e"],
            &["articles-import", "--email", "a@example.org", "--from", "--force"],
        ] {
            assert!(parse_args(&args(bad)).is_err(), "{bad:?}");
        }
        Ok(())
    }

    /// Un octet de trop est rendu, à l'appelant de refuser ; un dossier n'est pas un fichier.
    #[test]
    fn ac_p4_t3_import_files_read_within_bounds() -> anyhow::Result<()> {
        let path = std::env::temp_dir().join(format!("waqf-borne-{}", std::process::id()));
        std::fs::write(&path, [7; 5])?;
        assert_eq!((super::read_bounded(&path, 5)?.len(), super::read_bounded(&path, 3)?.len()), (5, 4));
        assert!(super::read_bounded(&std::env::temp_dir(), 5).is_err());
        std::fs::remove_file(&path)?;
        Ok(())
    }

    #[test]
    fn ac_p5_t3_first_version_command_line() -> anyhow::Result<()> {
        let fr_ar = vec![domain::Locale::parse("fr")?, domain::Locale::parse("ar")?];
        let hex = "ab".repeat(32);
        let seen = store::bot_review::ContentDigest::parse_hex(&hex)?;
        let parsed = parse_args(&args(&["bot-first-version", "--languages", "fr,ar", "--digest", &hex, "c.toml"]))?;
        assert_eq!(parsed, (Command::BotFirstVersion(fr_ar, seen), "c.toml".into()));
        let (upper, short) = ("AB".repeat(32), "ab".repeat(31));
        for bad in [
            &["bot-first-version"][..],
            &["bot-first-version", "--languages", "fr,ar"],
            &["bot-first-version", "--languages", "fr,", "--digest", &hex],
            &["bot-first-version", "--languages", "fr;ar", "--digest", &hex],
            &["bot-first-version", "--languages", "fr", "--digest", &upper],
            &["bot-first-version", "--languages", "fr", "--digest", &short],
            &["bot-first-version", "--digest", &hex, "--languages", "fr"],
            &["bot-first-version", "--langues", "fr", "--digest", &hex],
            &["bot-first-version", "--languages", "fr", "--empreinte", &hex],
        ] {
            assert!(parse_args(&args(bad)).is_err(), "{bad:?}");
        }
        Ok(())
    }

    #[test]
    fn ac_p2_t8b_export_command_line() -> anyhow::Result<()> {
        use store::contact_export::Who;
        let id = "0190a8f0-0000-7000-8000-0000000000c1";
        let by_id = Command::ContactExport(Some(Who::Contact(domain::ContactId::parse(id)?)), "/export/c1".into());
        let parsed = parse_args(&args(&["contact-export", "--contact", id, "--out", "/export/c1", "c.toml"]))?;
        assert_eq!(parsed, (by_id, "c.toml".into()));
        let email = domain::EmailAddress::parse("nadia@example.net")?;
        let parsed = parse_args(&args(&["contact-export", "--email", "nadia@example.net", "--out", "d"]))?;
        assert_eq!(parsed, (Command::ContactExport(Some(Who::Email(email)), "d".into()), "config.toml".into()));
        let parsed = parse_args(&args(&["contact-export", "--email", "-", "--out", "d"]))?;
        assert_eq!(parsed, (Command::ContactExport(None, "d".into()), "config.toml".into()));
        for bad in [
            &["contact-export"][..],
            &["contact-export", "--contact", id],
            &["contact-export", "--contact", "c1", "--out", "d"],
            &["contact-export", "--contact", "-", "--out", "d"],
            &["contact-export", "--email", "pas-une-adresse", "--out", "d"],
            &["contact-export", "--nom", id, "--out", "d"],
            &["contact-export", "--contact", id, "--vers", "d"],
            &["contact-export", "--contact", id, "--out", "--force"],
        ] {
            assert!(parse_args(&args(bad)).is_err(), "{bad:?}");
        }
        Ok(())
    }

    #[test]
    fn ac_p2_t13_import_command_line() -> anyhow::Result<()> {
        let parsed = parse_args(&args(&["import-all", "--from", "/imports/e", "c.toml"]))?;
        assert_eq!(parsed, (Command::ImportAll("/imports/e".into()), "c.toml".into()));
        for bad in [
            &["import-all"][..],
            &["import-all", "--from"],
            &["import-all", "/imports/e"],
            &["import-all", "--out", "/imports/e"],
            &["import-all", "--from", "--force"],
        ] {
            assert!(parse_args(&args(bad)).is_err(), "{bad:?}");
        }
        Ok(())
    }

    /// `--email -` : une ligne de l'entrée standard, bornée à la longueur d'une adresse.
    #[test]
    fn ac_p2_t8b_export_email_from_stdin() -> anyhow::Result<()> {
        use super::email_from;
        use store::contact_export::Who;
        let nadia = Who::Email(domain::EmailAddress::parse("nadia@example.net")?);
        for input in ["nadia@example.net", "nadia@example.net\n", "nadia@example.net\r\nsuite"] {
            assert_eq!(email_from(input.as_bytes())?, nadia, "{input:?}");
        }
        let label = "d".repeat(61);
        let longest = format!("{}@{label}.{label}.{label}.net", "n".repeat(63));
        assert_eq!(longest.len(), domain::limits::EMAIL_MAX_BYTES - 1);
        let expected = Who::Email(domain::EmailAddress::parse(&longest)?);
        assert_eq!(email_from(format!("{longest}\r\n").as_bytes())?, expected, "la plus longue passe entière");
        assert!(email_from(format!("{longest}xyz\n").as_bytes()).is_err(), "trop longue : refusée, jamais coupée");
        for bad in ["", "\n", "pas-une-adresse\n"] {
            assert!(email_from(bad.as_bytes()).is_err(), "{bad:?}");
        }
        Ok(())
    }

    /// Sans `blob_dir`, l'export serait incomplet sans le dire : refus avant toute connexion, rien n'est écrit.
    #[tokio::test]
    async fn ac_p2_t8b_export_command_requires_blob_dir() -> anyhow::Result<()> {
        let (mut config, _, prefix, _) = parse_config(include_str!("../../../deploy/stack/config.toml"))?;
        config.blob_dir = None;
        let who = store::contact_export::Who::Email(domain::EmailAddress::parse("nadia@example.net")?);
        let dir = std::env::temp_dir().join(format!("export-sans-blobs-{}", std::process::id()));
        let refused = super::contact_export(&config, &who, &prefix, &dir).await;
        let error = refused.err().map(|error| error.to_string()).unwrap_or_default();
        assert!(error.contains("blob_dir"), "{error}");
        assert!(!dir.exists());
        Ok(())
    }

    /// P2-T13d2 : pas de copie complète sans un dossier de fichiers lisible ; avec lui, la tâche tourne jusqu'à l'arrêt.
    #[tokio::test]
    async fn ac_p2_t13_full_copies_need_the_blob_folder() -> anyhow::Result<()> {
        let (pool, _db) = testkit::db::fresh().await.map_err(|e| anyhow::anyhow!(e.to_string()))?;
        let (mut config, _, _, _) = parse_config(include_str!("../../../deploy/stack/config.toml"))?;
        config.blob_dir = None;
        assert!(super::full_copies(&config, &pool)?.is_none());
        let dir = std::env::temp_dir().join(format!("copies-completes-{}", std::process::id()));
        config.blob_dir = Some(dir.clone());
        assert!(super::full_copies(&config, &pool)?.is_none(), "dossier absent : le service démarre quand même");
        std::fs::create_dir_all(&dir)?;
        std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        let (send, copies) = super::full_copies(&config, &pool)?.ok_or_else(|| anyhow::anyhow!("dossier lisible"))?;
        assert_eq!(copies.root, dir.join("exports"));
        assert!(copies.journal.is_none(), "sans le secret du rôle de lecture, la copie se fait sans le journal");
        drop(send);
        let (_stop, stopped) = tokio::sync::watch::channel(false);
        let pause = super::StopPause { stop: stopped, beats: super::Heartbeats::default(), beat: None };
        assert_eq!(super::copy_everything(copies, pause).await, super::Exit::Stopped);
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn ac_p0_t9b_migrate_command_line() -> anyhow::Result<()> {
        assert_eq!(parse_args(&args(&["migrate"]))?, (Command::Migrate, "config.toml".into()));
        assert_eq!(parse_args(&args(&["migrate", "c.toml"]))?, (Command::Migrate, "c.toml".into()));
        let bootstrap = parse_args(&args(&["migrate", "--bootstrap", "postgres", "c.toml"]))?;
        assert_eq!(bootstrap, (Command::MigrateBootstrap("postgres".into()), "c.toml".into()));
        for bad in
            [&["migrate", "--bootstrap"][..], &["migrate", "a.toml", "b.toml"], &["migrate", "--bootstrap", "--x"]]
        {
            assert!(parse_args(&args(bad)).is_err(), "{bad:?}");
        }
        Ok(())
    }

    /// Règle de Bello (2 déc. 2026) : aucune connexion à PostgreSQL en clair sur un réseau. Socket Unix (staging,
    /// production) ou boucle locale (développement) ; une base distante exigerait TLS `verify-full`, non disponible ici.
    #[test]
    fn ac_p0_t9b_database_url_never_cleartext_over_network() {
        let config = |url: &str| {
            format!(
                "listen = \"127.0.0.1:8080\"\npublic_origin = \"http://localhost:8080\"\nclient_ip = \"peer\"\ndatabase_url = \"{url}\"\nlog_level = \"info\"\nconversation_prefix = \"WS\""
            )
        };
        for good in [
            "postgres:///waqf?host=/run/postgresql&user=app_rw",
            "postgres://app_rw@%2Frun%2Fpostgresql/waqf",
            "postgres://postgres@127.0.0.1:5432/waqf?sslmode=disable",
            "postgres://app_rw@localhost/waqf?sslmode=disable",
            "postgres://app_rw@[::1]/waqf?SSLMODE=disable",
        ] {
            assert!(parse_config(&config(good)).is_ok(), "{good}");
        }
        for bad in [
            "postgres://app_rw@db/waqf",
            "postgres://app_rw@10.0.0.5/waqf",
            "postgres://app_rw@db.example.org/waqf?sslmode=require",
            "postgres://app_rw@db.example.org/waqf?sslmode=verify-full",
            "postgres:///waqf?host=db&user=app_rw",
            "postgres://app_rw@localhost/waqf?hostaddr=10.0.0.5",
            "postgres://app_rw@localhost.example.org/waqf",
            // Relecture de sécurité de P0 (B6) : TCP local seulement avec `sslmode=disable` explicite (développement).
            "postgres://postgres@127.0.0.1:5432/waqf",
            "postgres://app_rw@localhost/waqf?sslmode=prefer",
            "postgres://app_rw@localhost/waqf?sslmode=disable&ssl-mode=prefer",
        ] {
            assert!(parse_config(&config(bad)).is_err(), "{bad}");
        }
    }

    /// Configuration de staging (P0-T9b2) : valide, socket Unix, https.
    #[test]
    fn ac_p0_t9b_staging_config_valid() -> anyhow::Result<()> {
        let (config, _, _, _) = parse_config(include_str!("../../../deploy/stack/config.toml"))?;
        assert!(config.database_url.starts_with("postgres:///waqf?host=/"), "socket Unix");
        assert!(config.public_origin.starts_with("https://"));
        assert_eq!(config.listen.to_string(), "0.0.0.0:8080", "derrière Caddy, sur le réseau interne seulement");
        assert_eq!(config.client_ip, "proxy", "IP du client lue dans l'en-tête que Caddy écrase");
        Ok(())
    }

    /// Exigence de l'architecte (P0-T8b2a) : `client_ip` est obligatoire, sans valeur par défaut, et `peer` n'est admis
    /// que pour une origine locale (derrière Caddy, la limite par IP deviendrait une limite globale).
    #[test]
    fn ac_p0_t8b_client_ip_required_and_checked() {
        let config = |origin: &str, client_ip: &str| {
            format!(
                "listen = \"127.0.0.1:8080\"\npublic_origin = \"{origin}\"\n{client_ip}database_url = \"postgres:///x?host=/run/postgresql&user=app\"\nlog_level = \"info\"\nconversation_prefix = \"WS\""
            )
        };
        assert!(parse_config(&config("http://localhost:8080", "client_ip = \"peer\"\n")).is_ok());
        assert!(parse_config(&config("https://support.example.org", "client_ip = \"proxy\"\n")).is_ok());
        for (origin, client_ip) in [
            ("http://localhost:8080", ""),
            ("https://support.example.org", ""),
            ("https://support.example.org", "client_ip = \"peer\"\n"),
            ("https://support.example.org", "client_ip = \"x-forwarded-for\"\n"),
        ] {
            assert!(parse_config(&config(origin, client_ip)).is_err(), "{origin} {client_ip}");
        }
    }

    /// P4-T2a : le journal dit au démarrage ce que voit le public.
    #[test]
    fn ac_p4_t2_mode_logged_at_start() {
        use web::HelpCenter::{Off, Preview, Public};
        for (mode, level, name) in [(Off, "INFO", "off"), (Preview, "INFO", "preview"), (Public, "WARN", "public")] {
            let captured = Captured::default();
            let writer = captured.clone();
            let logs = tracing_subscriber::fmt().json().with_writer(move || writer.clone()).finish();
            tracing::subscriber::with_default(logs, || super::log_help_center(mode));
            let line = String::from_utf8(captured.0.lock().map(|b| b.clone()).unwrap_or_default()).unwrap_or_default();
            assert_eq!(line.lines().count(), 1, "{line}");
            assert!(line.contains(&format!(r#""level":"{level}""#)), "{line}");
            assert!(line.contains(&format!(r#""help_center":"{name}""#)), "{line}");
        }
    }

    /// P4-T2a : rien n'est en ligne sans une ligne écrite exprès, ni en staging ni en dev.
    #[test]
    fn ac_p4_t2_help_center_off_unless_written() -> anyhow::Result<()> {
        use web::HelpCenter::{Off, Preview, Public};
        let dev = include_str!("../../../deploy/dev/config.toml");
        for shipped in [dev, include_str!("../../../deploy/stack/config.toml")] {
            assert_eq!(help_center(&parse_config(shipped)?.0)?, Off);
        }
        for (value, expected) in [("off", Off), ("preview", Preview), ("public", Public)] {
            assert_eq!(help_center(&parse_config(&format!("help_center = \"{value}\"\n{dev}"))?.0)?, expected);
        }
        for bad in ["", "on", "Public", "true"] {
            assert!(help_center(&parse_config(&format!("help_center = \"{bad}\"\n{dev}"))?.0).is_err(), "{bad}");
        }
        Ok(())
    }

    /// P5-T6e : l'accord d'une deuxième personne ne s'enlève que par une ligne écrite exprès ; une faute empêche de démarrer.
    #[test]
    fn ac_p5_t6_second_person_setting() -> anyhow::Result<()> {
        use super::{
            SecondPersonPolicy::{Always, Never, Risky, RiskyAgents},
            bot_second_person,
        };
        let dev = include_str!("../../../deploy/dev/config.toml");
        for shipped in [dev, include_str!("../../../deploy/stack/config.toml")] {
            assert_eq!(bot_second_person(&parse_config(shipped)?.0)?, Risky);
        }
        for (value, expected) in [("risky", Risky), ("always", Always), ("risky_agents", RiskyAgents), ("never", Never)]
        {
            assert_eq!(
                bot_second_person(&parse_config(&format!("bot_second_person = \"{value}\"\n{dev}"))?.0)?,
                expected
            );
        }
        let warned = [Risky, Always, Never].map(|policy| super::weakened(policy).is_some());
        assert_eq!(warned, [false, false, true]);
        for bad in ["", "off", "Never", "false"] {
            assert!(
                bot_second_person(&parse_config(&format!("bot_second_person = \"{bad}\"\n{dev}"))?.0).is_err(),
                "{bad}"
            );
        }
        Ok(())
    }

    /// P5-T4a : le bot public est éteint sans une ligne écrite exprès, ni en staging ni en dev.
    #[test]
    fn ac_p5_t4_bot_off_unless_written() -> anyhow::Result<()> {
        use web::BotSource::{Example, Live, Off};
        let dev = include_str!("../../../deploy/dev/config.toml");
        for shipped in [dev, include_str!("../../../deploy/stack/config.toml")] {
            assert_eq!(bot_source(&parse_config(shipped)?.0)?, None, "éteint tant que l'écran ne l'allume pas");
        }
        for (value, expected) in [("off", Off), ("example", Example), ("live", Live)] {
            assert_eq!(bot_source(&parse_config(&format!("bot_source = \"{value}\"\n{dev}"))?.0)?, Some(expected));
        }
        for (source, reader, starts) in
            [(Off, false, true), (Example, false, true), (Live, false, false), (Live, true, true)]
        {
            assert_eq!(super::check_bot_reader(Some(source), reader).is_ok(), starts, "{source:?} {reader}");
        }
        for bad in ["", "on", "true", "Example"] {
            assert!(bot_source(&parse_config(&format!("bot_source = \"{bad}\"\n{dev}"))?.0).is_err(), "{bad}");
        }
        Ok(())
    }

    #[test]
    fn ac_p0_t7_config_rejects_unknown_or_invalid_keys() {
        let ok = parse_config(include_str!("../../../deploy/dev/config.toml"));
        assert!(ok.is_ok(), "la configuration de dev doit être valide : {ok:?}");
        for bad in [
            "listen = \"127.0.0.1:8080\"\npublic_origin = \"http://localhost:8080\"\nclient_ip = \"peer\"\ndatabase_url = \"postgres:///x?host=/run/postgresql&user=app\"\nlog_level = \"info\"\nconversation_prefix = \"WS\"\nport = 1",
            "listen = \"127.0.0.1:8080\"\npublic_origin = \"http://localhost:8080\"\nclient_ip = \"peer\"\ndatabase_url = \"postgres:///x?host=/run/postgresql&user=app\"\nlog_level = \"verbeux\"\nconversation_prefix = \"WS\"",
            "listen = \"localhost\"\npublic_origin = \"http://localhost:8080\"\nclient_ip = \"peer\"\ndatabase_url = \"postgres:///x?host=/run/postgresql&user=app\"\nlog_level = \"info\"\nconversation_prefix = \"WS\"",
            "listen = \"127.0.0.1:8080\"\nlog_level = \"info\"",
            // P0-T2d : préfixe absent ou invalide.
            "listen = \"127.0.0.1:8080\"\npublic_origin = \"http://localhost:8080\"\nclient_ip = \"peer\"\ndatabase_url = \"postgres:///x?host=/run/postgresql&user=app\"\nlog_level = \"info\"",
            "listen = \"127.0.0.1:8080\"\npublic_origin = \"http://localhost:8080\"\nclient_ip = \"peer\"\ndatabase_url = \"postgres:///x?host=/run/postgresql&user=app\"\nlog_level = \"info\"\nconversation_prefix = \"ws\"",
            "listen = \"127.0.0.1:8080\"\npublic_origin = \"http://localhost:8080\"\nclient_ip = \"peer\"\ndatabase_url = \"postgres:///x?host=/run/postgresql&user=app\"\nlog_level = \"info\"\nconversation_prefix = \"ABCDEF\"",
            "listen = \"127.0.0.1:8080\"\npublic_origin = \"http://localhost:8080\"\nclient_ip = \"peer\"\ndatabase_url = \"postgres:///x?host=/run/postgresql&user=app\"\nlog_level = \"info\"\nconversation_prefix = \"WS-\"",
            // P0-T8c : base absente, ou mot de passe dans l'URL (utilisateur:mot de passe, paramètre `password`).
            "listen = \"127.0.0.1:8080\"\npublic_origin = \"http://localhost:8080\"\nclient_ip = \"peer\"\nlog_level = \"info\"\nconversation_prefix = \"WS\"",
            "listen = \"127.0.0.1:8080\"\npublic_origin = \"http://localhost:8080\"\nclient_ip = \"peer\"\ndatabase_url = \"postgres://app:secret@localhost/x\"\nlog_level = \"info\"\nconversation_prefix = \"WS\"",
            "listen = \"127.0.0.1:8080\"\npublic_origin = \"http://localhost:8080\"\nclient_ip = \"peer\"\ndatabase_url = \"postgres:///x?host=/run/postgresql&user=app&sslmode=disable&PassWord=secret\"\nlog_level = \"info\"\nconversation_prefix = \"WS\"",
            "listen = \"127.0.0.1:8080\"\npublic_origin = \"http://localhost:8080\"\nclient_ip = \"peer\"\ndatabase_url = \"postgres:///x?host=/run/postgresql&user=app&pass%77ord=secret\"\nlog_level = \"info\"\nconversation_prefix = \"WS\"",
        ] {
            assert!(parse_config(bad).is_err(), "{bad}");
        }
    }

    /// P6-T11a : la section `[ai]` d'avant donne le même modèle local, avec les mêmes tailles.
    #[tokio::test]
    async fn ac_p6_t11_old_ai_section_unchanged() -> anyhow::Result<()> {
        use ai::openai::Dialect;
        let dev = include_str!("../../../deploy/dev/config.toml");
        let pool = sqlx::PgPool::connect_lazy("postgres://127.0.0.1/rien")?;
        let old = format!("{dev}\n[ai]\nurl = \"http://llm:8080/v1\"\nmodel = \"modele-essai\"\n");
        let known = crate::drafter(&parse_config(&old)?.0, &pool)?.ok_or_else(|| anyhow::anyhow!("modèle local"))?;
        assert_eq!((known.model.as_str(), &known.profile), ("modele-essai", &ai::profile::Profile::local()));
        let client = format!("{:?}", known.client);
        for kept in [r#"host: "llm", port: 8080, path: "/v1""#, "reach: Direct", &format!("{:?}", Dialect::LLAMA_CPP)] {
            assert!(client.contains(kept), "{kept} : {client}");
        }
        Ok(())
    }

    /// P6-T11d : le lieu dit à l'écran est celui du profil, et le compte des fiches suit sa taille.
    #[test]
    fn ac_p6_t11_screen_place_follows_the_profile() -> anyhow::Result<()> {
        use ai::profile::{Hosting, Profile};
        let (local, second) = (Profile::local(), std::time::Duration::from_secs(1));
        assert_eq!(crate::ai_model(local).place, web::AiPlace::Ours);
        let outside = crate::ai_model(Profile::new("service-essai", Hosting::External, 32_000, 3_000, second)?);
        assert_eq!(outside.place, web::AiPlace::Outside("service-essai".to_owned()));
        let card = |n: u32| -> anyhow::Result<domain::source::Source> {
            let id = domain::ResponseId::parse(&format!("0190a8f0-0000-7000-8000-{n:012x}"))?;
            let kind = domain::response::TextKind::Common;
            let text = domain::response::ResponseText::parse(
                &"a".repeat(70),
                kind,
                &domain::response::AllowedLinks::default(),
            )?;
            let title = domain::response::ResponseTitle::parse("Titre")?;
            Ok(domain::source::Source::response(id, domain::Locale::parse("fr")?, &title, &text))
        };
        let cards = (1..=1_000).map(card).collect::<anyhow::Result<Vec<_>>>()?;
        let counted = (crate::ai_model(Profile::local()).left_out)(&cards);
        assert!(counted > 0 && (outside.left_out)(&cards) < counted, "{counted}");
        Ok(())
    }

    /// P1-T25b et c : « Demander » lit et écrit avec le modèle de `[ai]` ; sans lui, ni l'un ni l'autre.
    #[tokio::test]
    async fn ac_p1_t25_orders_follow_the_local_model() -> anyhow::Result<()> {
        let dev = include_str!("../../../deploy/dev/config.toml");
        let pool = sqlx::PgPool::connect_lazy("postgres://127.0.0.1/rien")?;
        let (read, write) = crate::ai_orders(&parse_config(dev)?.0, &pool)?;
        assert!(read.is_none() && write.is_none(), "rien d'allumé");
        let with = format!("{dev}\n[ai]\nurl = \"http://llm:8080/v1\"\nmodel = \"modele-essai\"\n");
        let (read, write) = crate::ai_orders(&parse_config(&with)?.0, &pool)?;
        assert!(read.is_some() && write.is_some(), "lecture et écriture branchées");
        Ok(())
    }

    /// P1-T25d : sans `[voice]`, pas de voix, même avec `[ai]` ; avec, seulement un modèle de la machine ou de la pile (ADR 0021).
    #[test]
    fn ac_p1_t25_only_a_local_voice() -> anyhow::Result<()> {
        let dev = include_str!("../../../deploy/dev/config.toml");
        let ai = "\n[ai]\nurl = \"http://llm:8080/v1\"\nmodel = \"m\"\n";
        for shipped in [dev, include_str!("../../../deploy/stack/config.toml"), &format!("{dev}{ai}")] {
            assert!(crate::voice(&parse_config(shipped)?.0)?.is_none(), "rien d'allumé");
        }
        let with = |url: &str| {
            crate::voice(&parse_config(&format!("{dev}\n[voice]\nurl = \"{url}\"\nmodel = \"petit\"\n"))?.0)
        };
        assert!(with("http://voix:8080/v1")?.is_some());
        for url in ["https://api.example.org/v1", "http://192.0.2.7:8080/v1"] {
            assert!(with(url).is_err(), "{url}");
        }
        Ok(())
    }

    /// P6-T5b2b : sans `[ai]`, aucun modèle ; avec, seulement un modèle de la machine ou de la pile.
    #[tokio::test]
    async fn ac_p6_t5_only_a_local_model() -> anyhow::Result<()> {
        use crate::drafter;
        let dev = include_str!("../../../deploy/dev/config.toml");
        let pool = sqlx::PgPool::connect_lazy("postgres://127.0.0.1/rien")?;
        for shipped in [dev, include_str!("../../../deploy/stack/config.toml")] {
            assert!(drafter(&parse_config(shipped)?.0, &pool)?.is_none(), "rien d'allumé");
        }
        let with = |url: &str, model: &str| {
            let (config, _, _, _) = parse_config(&format!("{dev}\n[ai]\nurl = \"{url}\"\nmodel = \"{model}\"\n"))?;
            drafter(&config, &pool)
        };
        let known = with("http://llm:8080/v1", "modele-essai")?.ok_or_else(|| anyhow::anyhow!("modèle local"))?;
        assert_eq!(known.model, "modele-essai");
        for (url, model) in [
            ("https://api.example.org/v1", "modele"),
            ("http://api.example.org/v1", "modele"),
            ("http://192.0.2.7:8080/v1", "modele"),
            ("http://llm:8080/v1", ""),
        ] {
            assert!(with(url, model).is_err(), "{url} {model}");
        }
        assert!(
            parse_config(&format!("{dev}\n[ai]\nurl = \"http://llm/v1\"\nmodel = \"m\"\napi_key = \"x\"\n")).is_err()
        );
        Ok(())
    }
}
