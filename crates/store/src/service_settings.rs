//! Réglages changés depuis l'application (P2-T8a, migration 0110) : lus à chaque passage des tâches, gardés en mémoire
//! pour les écrans (`Live`), écrits avec une ligne de journal par réglage changé.

use std::sync::{Arc, PoisonError, RwLock};

use domain::accent::Accent;
use domain::ai_use::{AiUse, AiUses, UseModel};
use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditError, AuditValue};
use domain::authz::{CanChangeSensitiveSettings, CanChangeSettings};
use domain::bot::review::ReviewEvery;
use domain::languages::Languages;
use domain::notice::Notice;
use domain::organisation::{Organisation, Typed};
use domain::outgoing::{Chosen, Ground, Outgoing, Sending};
use domain::pause::Pauses;
use domain::public_site::{FormSettings, FormState, HelpCenter, PublicBot};
use domain::routing::{FollowUps, Routing};
use domain::service_settings::{
    AI_DRAFTS, AiDrafts, BOT_REVIEW, Everyday, Field, ImageRoom, Lasting, Reminders, ServiceSettings, SessionRule,
};
use domain::signature::Signatures;
use domain::team_hours::TeamHours;
use domain::time_zone::TimeZone;
use domain::tool_name::ToolName;
use domain::{AgentId, EmailAddress, Timestamp, limits};
use sqlx::{Connection, PgConnection, PgExecutor, PgPool, Postgres, Transaction};

use crate::audit::{self, AuditStoreError};
use crate::bot_live::alert;
use crate::conversation::RepoError;
use crate::sessions::{self, ReauthTokenHash, SessionError, SessionHash};

pub mod copy;
pub mod logo;
pub mod team_hours;
pub mod updates;

#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    /// Un collègue a enregistré ce groupe depuis l'affichage de la page.
    #[error("réglages modifiés depuis l'affichage")]
    Stale,
    #[error("ré-authentification manquante, expirée ou déjà utilisée")]
    Reauth,
    /// Ouvrir au public, ou envoyer plus d'emails, est un geste du propriétaire (D20).
    #[error("réservé au propriétaire")]
    OwnerOnly,
    /// Boîte inconnue, coupée ou en marche parallèle.
    #[error("boîte du formulaire hors service")]
    Mailbox,
    /// Le formulaire ouvert mène à la politique que l'outil publie : l'un ne va pas sans l'autre.
    #[error("politique de confidentialité absente ou nécessaire")]
    Policy,
    /// Le serveur garde l'envoi éteint, ou il lui manque un secret.
    #[error("envoi verrouillé par le serveur")]
    Locked,
    #[error("fuseau horaire inconnu de la base")]
    Zone,
    #[error(transparent)]
    Repo(#[from] RepoError),
    #[error(transparent)]
    Audit(#[from] AuditStoreError),
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error(transparent)]
    Entry(#[from] AuditError),
}

impl From<sqlx::Error> for SaveError {
    fn from(error: sqlx::Error) -> Self {
        Self::Repo(error.into())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Saved {
    Changed,
    Unchanged,
}

/// Preuve de la ré-authentification récente (session complète, jeton pour `ReauthPurpose::SensitiveSettings`).
#[derive(Clone, Copy)]
pub struct SettingsReauth<'a> {
    pub session: &'a SessionHash,
    pub token: &'a ReauthTokenHash,
}

/// Réglages en vigueur et version de chaque groupe (quotidien, durable) au moment de la lecture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Loaded {
    pub settings: ServiceSettings,
    /// Renvoyées par la page, pour refuser un enregistrement périmé.
    pub versions: (i64, i64),
    /// Celle des rappels (P2-T40a).
    pub reminders_version: i64,
    /// Celle des durées de pause (P2-T40a).
    pub pauses_version: i64,
}

/// Ce que le public trouve (P2-T37a), et la version de chaque groupe. `None` : jamais enregistré, la configuration du
/// serveur vaut encore.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PublicSite {
    pub help: Option<HelpCenter>,
    pub help_version: i64,
    pub bot: Option<PublicBot>,
    pub bot_version: i64,
    /// Partagé : sa liste de domaines peut être longue.
    pub form: Option<Arc<FormSettings>>,
    pub form_version: i64,
    /// Base muette depuis le démarrage (`Live::hold`) : ce qui est enregistré n'est pas encore connu.
    pub unread: bool,
}

/// Ce que dit la configuration du serveur du formulaire de contact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerForm {
    /// Vaut tant que rien n'est enregistré.
    pub form: FormSettings,
    /// Le formulaire mène à la politique que l'outil publie, pas à une adresse du serveur.
    pub our_policy: bool,
}

/// L'envoi en mémoire (P2-T37b).
#[derive(Debug, Default)]
struct Mail {
    decided: Option<Chosen>,
    version: i64,
    /// Base muette au démarrage : rien ne part avant sa première lecture.
    unread: bool,
}

/// Réglages en mémoire, partagés par les tâches et les écrans. `reload` les relit en base ; la tâche `echeances` le fait à
/// chaque passage (une minute), un enregistrement les publie tout de suite.
#[derive(Debug, Clone)]
pub struct Live {
    /// Valeurs de la configuration du serveur, pour un groupe jamais enregistré.
    server: ServiceSettings,
    current: Arc<RwLock<Loaded>>,
    /// Le nom de l'outil et sa version.
    tool: Arc<RwLock<(ToolName, i64)>>,
    /// La couleur de l'organisation et sa version.
    accent: Arc<RwLock<(Option<Accent>, i64)>>,
    /// L'organisation a un logo, et sa version.
    logo: Arc<RwLock<(bool, i64)>>,
    /// Les langues proposées et leur version.
    languages: Arc<RwLock<(Arc<Languages>, i64)>>,
    /// Les horaires de l'équipe et le fuseau, et leurs versions.
    hours: Arc<RwLock<((TeamHours, TimeZone), team_hours::Versions)>>,
    site: Arc<RwLock<PublicSite>>,
    /// Ce que le serveur dit de l'envoi (P2-T37b) ; `None` : ce processus n'envoie rien.
    ground: Option<Arc<Ground>>,
    mail: Arc<RwLock<Mail>>,
}

impl Live {
    #[must_use]
    pub fn new(server: ServiceSettings) -> Self {
        Self {
            server,
            current: Arc::new(RwLock::new(Loaded {
                settings: server,
                versions: (0, 0),
                reminders_version: 0,
                pauses_version: 0,
            })),
            tool: Arc::default(),
            accent: Arc::default(),
            logo: Arc::default(),
            languages: Arc::default(),
            hours: Arc::default(),
            site: Arc::default(),
            ground: None,
            mail: Arc::default(),
        }
    }

    #[must_use]
    pub fn with_ground(self, ground: Ground) -> Self {
        Self { ground: Some(Arc::new(ground)), ..self }
    }

    #[must_use]
    pub fn ground(&self) -> Option<&Ground> {
        self.ground.as_deref()
    }

    /// L'envoi tel qu'enregistré, et sa version.
    #[must_use]
    pub fn decided(&self) -> (Option<Chosen>, i64) {
        let mail = self.mail.read().unwrap_or_else(PoisonError::into_inner);
        (mail.decided.clone(), mail.version)
    }

    /// Ce que l'outil envoie en ce moment ; rien tant que la base n'a pas été lue (`hold`).
    #[must_use]
    pub fn outgoing(&self) -> Outgoing {
        match self.ground() {
            Some(ground) if !self.is_held() => ground.in_force(self.decided().0.as_ref()),
            _ => Outgoing::default(),
        }
    }

    /// Les annonces à l'équipe et le contrôle des envois tournent-ils ? (`Ground::serves_team`)
    #[must_use]
    pub fn serves_team(&self) -> bool {
        !self.is_held() && self.ground().is_some_and(|ground| ground.serves_team(self.decided().0.as_ref()))
    }

    /// Comme `publish`, pour l'envoi.
    fn publish_mail(&self, decided: Option<Chosen>, version: i64) {
        let mut current = self.mail.write().unwrap_or_else(PoisonError::into_inner);
        if version >= current.version {
            *current = Mail { decided, version, unread: false };
        }
    }

    /// Pour l'affichage. Une tâche qui ferme ou supprime relit la base (`reload`) : au démarrage, la mémoire ne porte
    /// encore que les valeurs du serveur.
    #[must_use]
    pub fn get(&self) -> ServiceSettings {
        self.current.read().unwrap_or_else(PoisonError::into_inner).settings
    }

    /// Met `new` en service, sauf si la mémoire porte déjà une version plus récente (lecture finie après un enregistrement).
    pub fn publish(&self, new: Loaded) {
        let mut current = self.current.write().unwrap_or_else(PoisonError::into_inner);
        let ordered = |read: &Loaded| [read.versions.0, read.versions.1, read.reminders_version, read.pauses_version];
        if ordered(&new).iter().zip(ordered(&current)).all(|(new, current)| *new >= current) {
            *current = new;
        }
    }

    /// Le nom de l'outil, pour l'affichage.
    #[must_use]
    pub fn tool(&self) -> ToolName {
        self.tool.read().unwrap_or_else(PoisonError::into_inner).0.clone()
    }

    /// Comme `publish`, pour le nom de l'outil.
    fn publish_tool(&self, name: ToolName, version: i64) {
        let mut current = self.tool.write().unwrap_or_else(PoisonError::into_inner);
        if version >= current.1 {
            *current = (name, version);
        }
    }

    /// La couleur de l'organisation ; `None` : celle d'origine.
    #[must_use]
    pub fn accent(&self) -> Option<Accent> {
        self.accent.read().unwrap_or_else(PoisonError::into_inner).0
    }

    /// La version du logo en service ; `None` : aucun.
    #[must_use]
    pub fn logo(&self) -> Option<i64> {
        let (shown, version) = *self.logo.read().unwrap_or_else(PoisonError::into_inner);
        shown.then_some(version)
    }

    /// Comme `publish`, pour le logo.
    fn publish_logo(&self, shown: bool, version: i64) {
        let mut current = self.logo.write().unwrap_or_else(PoisonError::into_inner);
        if version >= current.1 {
            *current = (shown, version);
        }
    }

    /// Comme `publish`, pour la couleur.
    fn publish_accent(&self, new: Option<Accent>, version: i64) {
        let mut current = self.accent.write().unwrap_or_else(PoisonError::into_inner);
        if version >= current.1 {
            *current = (new, version);
        }
    }

    /// Les langues proposées au public et à l'équipe.
    #[must_use]
    pub fn languages(&self) -> Arc<Languages> {
        Arc::clone(&self.languages.read().unwrap_or_else(PoisonError::into_inner).0)
    }

    /// Comme `publish`, pour les langues.
    fn publish_languages(&self, new: Languages, version: i64) {
        let mut current = self.languages.write().unwrap_or_else(PoisonError::into_inner);
        if version >= current.1 {
            *current = (Arc::new(new), version);
        }
    }

    /// Ce que le public trouve, tel qu'enregistré.
    #[must_use]
    pub fn site(&self) -> PublicSite {
        self.site.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Au démarrage, base muette : rien ne s'ouvre au public et rien ne part avant la première lecture réussie.
    pub fn hold(&self) {
        self.site.write().unwrap_or_else(PoisonError::into_inner).unread = true;
        self.mail.write().unwrap_or_else(PoisonError::into_inner).unread = true;
    }

    /// L'envoi attend encore sa première lecture.
    #[must_use]
    pub fn is_held(&self) -> bool {
        self.mail.read().unwrap_or_else(PoisonError::into_inner).unread
    }

    /// Comme `publish`, groupe par groupe.
    fn publish_site(&self, new: PublicSite) {
        let mut current = self.site.write().unwrap_or_else(PoisonError::into_inner);
        current.unread = false;
        if new.help_version >= current.help_version {
            (current.help, current.help_version) = (new.help, new.help_version);
        }
        if new.bot_version >= current.bot_version {
            (current.bot, current.bot_version) = (new.bot, new.bot_version);
        }
        if new.form_version >= current.form_version {
            (current.form, current.form_version) = (new.form, new.form_version);
        }
    }

    /// Relit la base et met en service ce qu'elle porte.
    pub async fn reload(&self, pool: &PgPool) -> Result<Loaded, RepoError> {
        let (decided, version) = decided(pool).await?;
        self.publish_mail(decided, version);
        self.publish_site(public_site(&mut *pool.acquire().await?).await?);
        let (name, version) = tool_name(pool).await?;
        self.publish_tool(name, version);
        let (colour, version) = accent(pool).await?;
        self.publish_accent(colour, version);
        let (shown, version) = logo::logo(pool).await?;
        self.publish_logo(shown, version);
        let (spoken, version) = languages(pool).await?;
        self.publish_languages(spoken, version);
        let (hours, versions) = team_hours::team_hours(pool).await?;
        self.publish_hours(hours, versions);
        let loaded = load(pool, &self.server).await?;
        self.publish(loaded);
        Ok(loaded)
    }
}

/// L'état des réglages rangés ailleurs que dans `Loaded`, pour la page qui les réunit (P2-T36a) : des nombres, aucun texte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Overview {
    pub routing: Routing,
    /// La politique de confidentialité est en ligne.
    pub policy: bool,
    /// Langues qui ont une signature.
    pub signatures: i64,
    /// Comptes actifs.
    pub people: i64,
    /// Règles de répartition allumées, étiquettes et entrées du catalogue en service.
    pub rules: i64,
    pub tags: i64,
    pub catalogue: i64,
}

pub async fn overview(db: impl PgExecutor<'_>) -> Result<Overview, RepoError> {
    let (routing_on, policy, signatures, people, rules, tags, catalogue): (bool, bool, i64, i64, i64, i64, i64) =
        sqlx::query_as(
            "SELECT routing_on, org_name IS NOT NULL,
                    num_nonnulls(signature_fr, signature_ar, signature_en)::bigint,
                    (SELECT count(*) FROM agents WHERE disabled_at IS NULL),
                    (SELECT count(*) FROM routing_rules WHERE enabled),
                    (SELECT count(*) FROM tags WHERE archived_at IS NULL),
                    (SELECT count(*) FROM catalogue_items WHERE NOT retired)
             FROM service_settings",
        )
        .fetch_one(db)
        .await?;
    let routing = if routing_on { Routing::On } else { Routing::Off };
    Ok(Overview { routing, policy, signatures, people, rules, tags, catalogue })
}

/// Les quatre groupes, en tableaux dans l'ordre de `FIELDS`, et leurs versions. Les deux derniers ont toujours une valeur.
type Row = (i64, Vec<Option<i32>>, i64, Vec<Option<i32>>, i64, Vec<Option<i32>>, i64, Vec<Option<i32>>);

/// Les réglages en vigueur : ceux de la base, sinon ceux du serveur.
pub async fn load(db: impl PgExecutor<'_>, server: &ServiceSettings) -> Result<Loaded, RepoError> {
    let row: Row = sqlx::query_as(
        "SELECT everyday_version, ARRAY[auto_resolve_hours, reply_cancel_secs, sla_low_first_hours,
                sla_low_resolution_hours, sla_normal_first_hours, sla_normal_resolution_hours, sla_high_first_hours,
                sla_high_resolution_hours, sla_urgent_first_hours, sla_urgent_resolution_hours],
                lasting_version, ARRAY[auto_close_hours, raw_days, sent_file_days, received_file_days, bot_list_email_months,
                bot_list_settled_months, bot_report_days, article_feedback_days, mailbox_archive_months,
                anonymise_months], reminders_version,
                ARRAY[sla_soon_hours, article_review_days, answer_review_days, translation_late_days, notice_keep_hours], pauses_version,
                ARRAY[pause_usual_hours, pause_2_hours, pause_3_hours, pause_4_hours, pause_5_hours] FROM service_settings",
    )
    .fetch_one(db)
    .await?;
    read(row, server)
}

/// Comme `load`, dans la transaction d'un enregistrement : la ligne reste verrouillée jusqu'à sa fin.
async fn load_locked(tx: &mut Transaction<'_, Postgres>, server: &ServiceSettings) -> Result<Loaded, RepoError> {
    let row: Row = sqlx::query_as(
        "SELECT everyday_version, ARRAY[auto_resolve_hours, reply_cancel_secs, sla_low_first_hours,
                sla_low_resolution_hours, sla_normal_first_hours, sla_normal_resolution_hours, sla_high_first_hours,
                sla_high_resolution_hours, sla_urgent_first_hours, sla_urgent_resolution_hours],
                lasting_version, ARRAY[auto_close_hours, raw_days, sent_file_days, received_file_days, bot_list_email_months,
                bot_list_settled_months, bot_report_days, article_feedback_days, mailbox_archive_months,
                anonymise_months], reminders_version,
                ARRAY[sla_soon_hours, article_review_days, answer_review_days, translation_late_days, notice_keep_hours], pauses_version,
                ARRAY[pause_usual_hours, pause_2_hours, pause_3_hours, pause_4_hours, pause_5_hours] FROM service_settings
         FOR UPDATE",
    )
    .fetch_one(&mut **tx)
    .await?;
    read(row, server)
}

fn read(
    (everyday_version, everyday, lasting_version, lasting, reminders_version, reminders, pauses_version, pauses): Row,
    server: &ServiceSettings,
) -> Result<Loaded, RepoError> {
    let mut settings = *server;
    if let Some(values) = group(everyday)? {
        let everyday = Everyday::from_values(values).map_err(|_| RepoError::Corrupt)?;
        settings = settings.with_everyday(everyday).map_err(|_| RepoError::Corrupt)?;
    }
    if let Some(values) = group(lasting)? {
        let lasting = Lasting::from_values(values).map_err(|_| RepoError::Corrupt)?;
        settings = settings.with_lasting(lasting).map_err(|_| RepoError::Corrupt)?;
    }
    let reminders = group(reminders)?.ok_or(RepoError::Corrupt)?;
    settings.reminders = Reminders::from_values(reminders).map_err(|_| RepoError::Corrupt)?;
    let pauses = group(pauses)?.ok_or(RepoError::Corrupt)?;
    settings.pauses = Pauses::from_values(pauses).map_err(|_| RepoError::Corrupt)?;
    Ok(Loaded { settings, versions: (everyday_version, lasting_version), reminders_version, pauses_version })
}

/// Un groupe entier, ou `None` s'il n'a jamais été enregistré.
fn group<const N: usize>(values: Vec<Option<i32>>) -> Result<Option<[u32; N]>, RepoError> {
    let Some(values) = values.into_iter().collect::<Option<Vec<i32>>>() else { return Ok(None) };
    let values =
        values.into_iter().map(u32::try_from).collect::<Result<Vec<_>, _>>().map_err(|_| RepoError::Corrupt)?;
    values.try_into().map(Some).map_err(|_| RepoError::Corrupt)
}

fn ints(values: &[u32]) -> Result<Vec<i32>, RepoError> {
    values.iter().map(|value| i32::try_from(*value).map_err(|_| RepoError::Corrupt)).collect()
}

/// Enregistre le quotidien (D17), si la page montrait encore la version en vigueur (`seen`). Les mêmes valeurs
/// n'écrivent rien, sauf la première fois : le groupe cesse alors de suivre la configuration du serveur.
pub async fn save_everyday(
    conn: &mut PgConnection,
    cap: &CanChangeSettings,
    live: &Live,
    new: Everyday,
    seen: i64,
) -> Result<Saved, SaveError> {
    let mut tx = conn.begin().await?;
    let old = load_locked(&mut tx, &live.server).await?;
    if old.versions.0 != seen {
        return Err(SaveError::Stale);
    }
    let settings = old.settings.with_everyday(new).map_err(|_| RepoError::Corrupt)?;
    let (from, to) = (old.settings.everyday().values(), new.values());
    if from == to && seen > 0 {
        return Ok(Saved::Unchanged);
    }
    let version = write_everyday(&mut tx, cap.agent(), seen == 0, (from, to)).await?;
    tx.commit().await?;
    live.publish(Loaded { settings, versions: (version, old.versions.1), ..old });
    Ok(Saved::Changed)
}

async fn write_everyday(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    first: bool,
    (from, to): ([u32; 10], [u32; 10]),
) -> Result<i64, SaveError> {
    let version: i64 = sqlx::query_scalar(
        "UPDATE service_settings SET everyday_version = everyday_version + 1,
           auto_resolve_hours = ($1::int[])[1], reply_cancel_secs = ($1::int[])[2],
           sla_low_first_hours = ($1::int[])[3], sla_low_resolution_hours = ($1::int[])[4],
           sla_normal_first_hours = ($1::int[])[5], sla_normal_resolution_hours = ($1::int[])[6],
           sla_high_first_hours = ($1::int[])[7], sla_high_resolution_hours = ($1::int[])[8],
           sla_urgent_first_hours = ($1::int[])[9], sla_urgent_resolution_hours = ($1::int[])[10]
         RETURNING everyday_version",
    )
    .bind(ints(&to)?)
    .fetch_one(&mut **tx)
    .await?;
    audit_changes(tx, agent, &Everyday::FIELDS, first, &from, &to).await?;
    Ok(version)
}

/// Consomme la ré-authentification d'un propriétaire. Le compte est verrouillé : un propriétaire retiré entre-temps
/// n'enregistre plus rien.
async fn owner_confirmed(
    tx: &mut Transaction<'_, Postgres>,
    cap: &CanChangeSensitiveSettings,
    reauth: SettingsReauth<'_>,
    now: Timestamp,
) -> Result<(), SaveError> {
    if !sessions::consume_reauth(tx, reauth.session, cap.agent(), reauth.token, now).await? {
        return Err(SaveError::Reauth);
    }
    let owner: bool = sqlx::query_scalar("SELECT role = 'owner' FROM agents WHERE id = $1::uuid")
        .bind(cap.agent().to_string())
        .fetch_one(&mut **tx)
        .await?;
    if owner { Ok(()) } else { Err(SaveError::Reauth) }
}

/// Enregistre ce qui ferme ou supprime pour toujours (D20) : comme `save_everyday`, avec la ré-authentification de
/// l'agent, consommée dans la même transaction. La base recalcule l'échéance des pièces reçues (migration 0171).
pub async fn save_lasting(
    conn: &mut PgConnection,
    cap: &CanChangeSensitiveSettings,
    reauth: SettingsReauth<'_>,
    live: &Live,
    new: Lasting,
    seen: i64,
    now: Timestamp,
) -> Result<Saved, SaveError> {
    let mut tx = conn.begin().await?;
    owner_confirmed(&mut tx, cap, reauth, now).await?;
    let old = load_locked(&mut tx, &live.server).await?;
    if old.versions.1 != seen {
        return Err(SaveError::Stale);
    }
    let settings = old.settings.with_lasting(new).map_err(|_| RepoError::Corrupt)?;
    let (from, to) = (old.settings.lasting().values(), new.values());
    if from == to && seen > 0 {
        // Le geste a été confirmé : sa ré-authentification est consommée quand même.
        tx.commit().await?;
        return Ok(Saved::Unchanged);
    }
    let version = write_lasting(&mut tx, cap.agent(), seen == 0, (from, to), now).await?;
    tx.commit().await?;
    live.publish(Loaded { settings, versions: (old.versions.0, version), ..old });
    Ok(Saved::Changed)
}

async fn write_lasting(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    first: bool,
    (from, to): ([u32; 10], [u32; 10]),
    now: Timestamp,
) -> Result<i64, SaveError> {
    let version: i64 = sqlx::query_scalar(
        "UPDATE service_settings SET lasting_version = lasting_version + 1, auto_close_hours = ($1::int[])[1],
           raw_days = ($1::int[])[2], sent_file_days = ($1::int[])[3], received_file_days = ($1::int[])[4],
           bot_list_email_months = ($1::int[])[5], bot_list_settled_months = ($1::int[])[6],
           bot_report_days = ($1::int[])[7], article_feedback_days = ($1::int[])[8],
           mailbox_archive_months = ($1::int[])[9], anonymise_months = ($1::int[])[10],
           privacy_updated_at = to_timestamp($2::bigint / 1000000.0) RETURNING lasting_version",
    )
    .bind(ints(&to)?)
    .bind(now.as_unix_micros())
    .fetch_one(&mut **tx)
    .await?;
    audit_changes(tx, agent, &Lasting::FIELDS, first, &from, &to).await?;
    Ok(version)
}

/// Enregistre les rappels (P2-T40a, D17), si la page montrait encore la version en vigueur (`seen`).
pub async fn save_reminders(
    conn: &mut PgConnection,
    cap: &CanChangeSettings,
    live: &Live,
    new: Reminders,
    seen: i64,
) -> Result<Saved, SaveError> {
    let mut tx = conn.begin().await?;
    let old = load_locked(&mut tx, &live.server).await?;
    if old.reminders_version != seen {
        return Err(SaveError::Stale);
    }
    let (from, to) = (old.settings.reminders.values(), new.values());
    if from == to {
        return Ok(Saved::Unchanged);
    }
    let reminders_version = write_reminders(&mut tx, cap.agent(), (from, to)).await?;
    tx.commit().await?;
    live.publish(Loaded { settings: ServiceSettings { reminders: new, ..old.settings }, reminders_version, ..old });
    Ok(Saved::Changed)
}

async fn write_reminders(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    (from, to): ([u32; 5], [u32; 5]),
) -> Result<i64, SaveError> {
    let version: i64 = sqlx::query_scalar(
        "UPDATE service_settings SET reminders_version = reminders_version + 1, sla_soon_hours = ($1::int[])[1],
           article_review_days = ($1::int[])[2], answer_review_days = ($1::int[])[3], translation_late_days = ($1::int[])[4],
           notice_keep_hours = ($1::int[])[5]
         RETURNING reminders_version",
    )
    .bind(ints(&to)?)
    .fetch_one(&mut **tx)
    .await?;
    audit_changes(tx, agent, &Reminders::FIELDS, false, &from, &to).await?;
    Ok(version)
}

/// Enregistre les durées de pause (P2-T40a, D17), comme `save_reminders`.
pub async fn save_pauses(
    conn: &mut PgConnection,
    cap: &CanChangeSettings,
    live: &Live,
    new: Pauses,
    seen: i64,
) -> Result<Saved, SaveError> {
    let mut tx = conn.begin().await?;
    let old = load_locked(&mut tx, &live.server).await?;
    if old.pauses_version != seen {
        return Err(SaveError::Stale);
    }
    let (from, to) = (old.settings.pauses.values(), new.values());
    if from == to {
        return Ok(Saved::Unchanged);
    }
    let pauses_version = write_pauses(&mut tx, cap.agent(), (from, to)).await?;
    tx.commit().await?;
    live.publish(Loaded { settings: ServiceSettings { pauses: new, ..old.settings }, pauses_version, ..old });
    Ok(Saved::Changed)
}

async fn write_pauses(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    (from, to): ([u32; 5], [u32; 5]),
) -> Result<i64, SaveError> {
    let version: i64 = sqlx::query_scalar(
        "UPDATE service_settings SET pauses_version = pauses_version + 1, pause_usual_hours = ($1::int[])[1],
           pause_2_hours = ($1::int[])[2], pause_3_hours = ($1::int[])[3], pause_4_hours = ($1::int[])[4],
           pause_5_hours = ($1::int[])[5]
         RETURNING pauses_version",
    )
    .bind(ints(&to)?)
    .fetch_one(&mut **tx)
    .await?;
    audit_changes(tx, agent, &Pauses::FIELDS, false, &from, &to).await?;
    Ok(version)
}

/// Signatures gardées en base (ou figées sur une ligne d'outbox) : aucune valeur, ou les trois langues.
pub(crate) fn parsed(texts: Vec<Option<String>>) -> Result<Signatures, RepoError> {
    if texts.is_empty() {
        return Ok(Signatures::default());
    }
    let texts: [Option<String>; 3] = texts.try_into().map_err(|_| RepoError::Corrupt)?;
    Signatures::parse(texts.each_ref().map(|text| text.as_deref().unwrap_or_default())).map_err(|_| RepoError::Corrupt)
}

/// La signature en vigueur (P2-T32b) et la version de ce groupe, que la page renvoie.
pub async fn signatures(conn: &mut PgConnection) -> Result<(Signatures, i64), RepoError> {
    let (version, texts): (i64, Vec<Option<String>>) = sqlx::query_as(
        "SELECT signature_version, ARRAY[signature_fr, signature_ar, signature_en]::text[] FROM service_settings",
    )
    .fetch_one(conn)
    .await?;
    Ok((parsed(texts)?, version))
}

/// Enregistre la signature (quotidien, D17), si la page montrait encore la version en vigueur (`seen`). Une ligne
/// `settings.changed` par langue changée, sans le texte. Les réponses déjà en file gardent la leur.
pub async fn save_signatures(
    conn: &mut PgConnection,
    cap: &CanChangeSettings,
    new: &Signatures,
    seen: i64,
) -> Result<Saved, SaveError> {
    let mut tx = conn.begin().await?;
    let (version, texts): (i64, Vec<Option<String>>) = sqlx::query_as(
        "SELECT signature_version, ARRAY[signature_fr, signature_ar, signature_en]::text[] FROM service_settings
         FOR UPDATE",
    )
    .fetch_one(&mut *tx)
    .await?;
    if version != seen {
        return Err(SaveError::Stale);
    }
    let old = parsed(texts)?;
    if old == *new {
        return Ok(Saved::Unchanged);
    }
    write_signatures(&mut tx, cap.agent(), (&old, new)).await?;
    tx.commit().await?;
    Ok(Saved::Changed)
}

async fn write_signatures(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    (old, new): (&Signatures, &Signatures),
) -> Result<(), SaveError> {
    let [fr, ar, en] = new.texts();
    sqlx::query(
        "UPDATE service_settings SET signature_version = signature_version + 1, signature_fr = $1, signature_ar = $2,
           signature_en = $3",
    )
    .bind(fr)
    .bind(ar)
    .bind(en)
    .execute(&mut **tx)
    .await?;
    let names = ["signature_fr", "signature_ar", "signature_en"];
    for (name, (from, to)) in names.into_iter().zip(old.texts().into_iter().zip(new.texts())) {
        if from != to {
            let mut details = AuditDetails::new();
            details.insert(AuditCode::from_static("setting")?, AuditValue::Code(AuditCode::from_static(name)?))?;
            append_change(tx, agent, details).await?;
        }
    }
    Ok(())
}

/// Le nom de l'outil (P2-T35a) et la version de ce groupe.
pub async fn tool_name(db: impl PgExecutor<'_>) -> Result<(ToolName, i64), RepoError> {
    let (name, version): (Option<String>, i64) =
        sqlx::query_as("SELECT tool_name::text, tool_version FROM service_settings").fetch_one(db).await?;
    Ok((ToolName::parse(&name.unwrap_or_default()).map_err(|_| RepoError::Corrupt)?, version))
}

/// Enregistre le nom de l'outil (quotidien, D17), si la page montrait encore la version en vigueur (`seen`), et le met en
/// service. Une ligne `settings.changed`, sans le nom. Les réponses déjà en file gardent le leur.
pub async fn save_tool_name(
    conn: &mut PgConnection,
    cap: &CanChangeSettings,
    live: &Live,
    new: ToolName,
    seen: i64,
) -> Result<Saved, SaveError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SELECT 1 FROM service_settings FOR UPDATE").execute(&mut *tx).await?;
    let (old, version) = tool_name(&mut *tx).await?;
    if version != seen {
        return Err(SaveError::Stale);
    }
    if old == new {
        return Ok(Saved::Unchanged);
    }
    let version = write_tool_name(&mut tx, cap.agent(), &new).await?;
    tx.commit().await?;
    live.publish_tool(new, version);
    Ok(Saved::Changed)
}

async fn write_tool_name(tx: &mut Transaction<'_, Postgres>, agent: AgentId, new: &ToolName) -> Result<i64, SaveError> {
    let version: i64 = sqlx::query_scalar(
        "UPDATE service_settings SET tool_version = tool_version + 1, tool_name = $1 RETURNING tool_version",
    )
    .bind(new.chosen())
    .fetch_one(&mut **tx)
    .await?;
    let mut details = AuditDetails::new();
    details.insert(AuditCode::from_static("setting")?, AuditValue::Code(AuditCode::from_static("tool_name")?))?;
    append_change(tx, agent, details).await?;
    Ok(version)
}

/// La couleur de l'organisation (P2-T35b) et la version de ce groupe.
pub async fn accent(db: impl PgExecutor<'_>) -> Result<(Option<Accent>, i64), RepoError> {
    let (colour, version): (Option<String>, i64) =
        sqlx::query_as("SELECT accent, accent_version FROM service_settings").fetch_one(db).await?;
    // Une version suivante peut demander plus de contraste : la couleur d'origine plutôt qu'un outil arrêté.
    Ok((colour.and_then(|colour| Accent::parse(&colour).ok()), version))
}

/// Enregistre la couleur (quotidien, D17), comme `save_tool_name` ; `None` : celle d'origine revient.
pub async fn save_accent(
    conn: &mut PgConnection,
    cap: &CanChangeSettings,
    live: &Live,
    new: Option<Accent>,
    seen: i64,
) -> Result<Saved, SaveError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SELECT 1 FROM service_settings FOR UPDATE").execute(&mut *tx).await?;
    let (old, version) = accent(&mut *tx).await?;
    if version != seen {
        return Err(SaveError::Stale);
    }
    // Une couleur gardée mais devenue illisible se lit `None` : revenir à celle d'origine l'efface vraiment.
    let kept: bool = sqlx::query_scalar("SELECT accent IS NOT NULL FROM service_settings").fetch_one(&mut *tx).await?;
    if old == new && kept == new.is_some() {
        return Ok(Saved::Unchanged);
    }
    let version = write_accent(&mut tx, cap.agent(), new).await?;
    tx.commit().await?;
    live.publish_accent(new, version);
    Ok(Saved::Changed)
}

async fn write_accent(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    new: Option<Accent>,
) -> Result<i64, SaveError> {
    let version: i64 = sqlx::query_scalar(
        "UPDATE service_settings SET accent_version = accent_version + 1, accent = $1 RETURNING accent_version",
    )
    .bind(new.map(Accent::hex))
    .fetch_one(&mut **tx)
    .await?;
    let mut details = AuditDetails::new();
    details.insert(AuditCode::from_static("setting")?, AuditValue::Code(AuditCode::from_static("accent")?))?;
    append_change(tx, agent, details).await?;
    Ok(version)
}

/// Les langues proposées (P2-T41) et la version de ce groupe.
pub async fn languages(db: impl PgExecutor<'_>) -> Result<(Languages, i64), RepoError> {
    let (offered, default, version): (Vec<String>, String, i64) =
        sqlx::query_as("SELECT languages, default_language, languages_version FROM service_settings")
            .fetch_one(db)
            .await?;
    // Une image plus ancienne peut lire une langue ajoutée depuis : toutes les siennes plutôt qu'un outil arrêté.
    Ok((Languages::new(&offered, &default).unwrap_or_default(), version))
}

/// Enregistre les langues proposées (quotidien, D17), si la page montrait encore la version en vigueur (`seen`), et les met en
/// service. Une ligne `settings.changed`, sans les langues.
pub async fn save_languages(
    conn: &mut PgConnection,
    cap: &CanChangeSettings,
    live: &Live,
    new: Languages,
    seen: i64,
) -> Result<Saved, SaveError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SELECT 1 FROM service_settings FOR UPDATE").execute(&mut *tx).await?;
    let (old, version) = languages(&mut *tx).await?;
    if version != seen {
        return Err(SaveError::Stale);
    }
    if old == new {
        return Ok(Saved::Unchanged);
    }
    let version = write_languages(&mut tx, cap.agent(), &new).await?;
    tx.commit().await?;
    live.publish_languages(new, version);
    Ok(Saved::Changed)
}

async fn write_languages(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    new: &Languages,
) -> Result<i64, SaveError> {
    let version: i64 = sqlx::query_scalar(
        "UPDATE service_settings SET languages_version = languages_version + 1, languages = $1, default_language = $2
         RETURNING languages_version",
    )
    .bind(new.codes())
    .bind(new.default_code())
    .fetch_one(&mut **tx)
    .await?;
    let mut details = AuditDetails::new();
    details.insert(AuditCode::from_static("setting")?, AuditValue::Code(AuditCode::from_static("languages")?))?;
    append_change(tx, agent, details).await?;
    Ok(version)
}

/// Le fuseau de l'organisation (P2-T40a) et la version de ce groupe.
pub async fn time_zone(db: impl PgExecutor<'_>) -> Result<(TimeZone, i64), RepoError> {
    let (zone, version): (String, i64) =
        sqlx::query_as("SELECT time_zone, zone_version FROM service_settings").fetch_one(db).await?;
    Ok((TimeZone::parse(&zone).map_err(|_| RepoError::Corrupt)?, version))
}

/// Enregistre le fuseau (quotidien, D17), comme `save_tool_name` : au journal, le nom du réglage seul. La base doit le connaître.
pub async fn save_time_zone(
    conn: &mut PgConnection,
    cap: &CanChangeSettings,
    live: &Live,
    new: &TimeZone,
    seen: i64,
) -> Result<Saved, SaveError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SELECT 1 FROM service_settings FOR UPDATE").execute(&mut *tx).await?;
    let (old, version) = time_zone(&mut *tx).await?;
    if version != seen {
        return Err(SaveError::Stale);
    }
    if old == *new {
        return Ok(Saved::Unchanged);
    }
    write_time_zone(&mut tx, cap.agent(), new).await?;
    let (hours, versions) = team_hours::team_hours(&mut *tx).await?;
    tx.commit().await?;
    live.publish_hours(hours, versions);
    Ok(Saved::Changed)
}

async fn write_time_zone(tx: &mut Transaction<'_, Postgres>, agent: AgentId, new: &TimeZone) -> Result<(), SaveError> {
    let known = sqlx::query(
        "UPDATE service_settings SET zone_version = zone_version + 1, time_zone = $1
         WHERE EXISTS (SELECT 1 FROM pg_timezone_names WHERE name = $1)",
    )
    .bind(new.as_str())
    .execute(&mut **tx)
    .await?;
    if known.rows_affected() == 0 {
        return Err(SaveError::Zone);
    }
    let mut details = AuditDetails::new();
    details.insert(AuditCode::from_static("setting")?, AuditValue::Code(AuditCode::from_static("time_zone")?))?;
    append_change(tx, agent, details).await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct SiteRow {
    help_center: Option<String>,
    help_version: i64,
    public_bot: Option<String>,
    public_bot_version: i64,
    form_version: i64,
    form_on: bool,
    form_sites: Vec<String>,
    form_disposable: Vec<String>,
    mailbox: Option<String>,
}

pub async fn public_site(conn: &mut PgConnection) -> Result<PublicSite, RepoError> {
    let row: SiteRow = sqlx::query_as(
        "SELECT s.help_center, s.help_version, s.public_bot, s.public_bot_version, s.form_version, s.form_on, s.form_sites,
                s.form_disposable, b.address::text AS mailbox
         FROM service_settings s LEFT JOIN mailboxes b ON b.id = s.form_mailbox",
    )
    .fetch_one(conn)
    .await?;
    let help = row.help_center.map(|mode| HelpCenter::parse(&mode).ok_or(RepoError::Corrupt)).transpose()?;
    let bot = row.public_bot.map(|mode| PublicBot::parse(&mode).ok_or(RepoError::Corrupt)).transpose()?;
    let mailbox = row.mailbox.map(|address| EmailAddress::parse(&address)).transpose();
    let state = match (row.form_on, mailbox.map_err(|_| RepoError::Corrupt)?) {
        (true, mailbox) => FormState::Open(mailbox.ok_or(RepoError::Corrupt)?),
        (false, mailbox) => FormState::Closed(mailbox),
    };
    let form = FormSettings { state, sites: row.form_sites, disposable: row.form_disposable };
    Ok(PublicSite {
        help,
        help_version: row.help_version,
        bot,
        bot_version: row.public_bot_version,
        form: (row.form_version > 0).then(|| Arc::new(form)),
        form_version: row.form_version,
        unread: false,
    })
}

/// Enregistre l'état du centre d'aide, si la page montrait encore la version en vigueur (`seen`), et le met en service.
/// `server` : la valeur du serveur, tant que rien n'est enregistré. L'ouvrir à tous demande le propriétaire (`owner`).
pub async fn save_help_center(
    conn: &mut PgConnection,
    (cap, owner): (&CanChangeSettings, Option<&CanChangeSensitiveSettings>),
    live: &Live,
    (server, to): (HelpCenter, HelpCenter),
    seen: i64,
) -> Result<Saved, SaveError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SELECT 1 FROM service_settings FOR UPDATE").execute(&mut *tx).await?;
    let mut site = public_site(&mut tx).await?;
    if site.help_version != seen {
        return Err(SaveError::Stale);
    }
    let old = site.help.unwrap_or(server);
    // Un premier enregistrement compte même à valeur égale : ensuite, le fichier du serveur ne change plus rien.
    if old == to && seen > 0 {
        return Ok(Saved::Unchanged);
    }
    if to == HelpCenter::Public && old != to && owner.is_none() {
        return Err(SaveError::OwnerOnly);
    }
    let update = "UPDATE service_settings SET help_version = help_version + 1, help_center = $1 RETURNING help_version";
    site.help_version = sqlx::query_scalar(update).bind(to.as_str()).fetch_one(&mut *tx).await?;
    site.help = Some(to);
    append_switch(&mut tx, cap.agent(), "help_center", [old.as_str(), to.as_str()], &[]).await?;
    tx.commit().await?;
    live.publish_site(site);
    Ok(Saved::Changed)
}

/// De même, pour le bot montré au public (P2-T37d).
pub async fn save_public_bot(
    conn: &mut PgConnection,
    (cap, owner): (&CanChangeSettings, Option<&CanChangeSensitiveSettings>),
    live: &Live,
    (server, to): (PublicBot, PublicBot),
    seen: i64,
) -> Result<Saved, SaveError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SELECT 1 FROM service_settings FOR UPDATE").execute(&mut *tx).await?;
    let mut site = public_site(&mut tx).await?;
    if site.bot_version != seen {
        return Err(SaveError::Stale);
    }
    let old = site.bot.unwrap_or(server);
    if old == to && seen > 0 {
        return Ok(Saved::Unchanged);
    }
    if to == PublicBot::Live && old != to && owner.is_none() {
        return Err(SaveError::OwnerOnly);
    }
    let update = "UPDATE service_settings SET public_bot_version = public_bot_version + 1, public_bot = $1
                  RETURNING public_bot_version";
    site.bot_version = sqlx::query_scalar(update).bind(to.as_str()).fetch_one(&mut *tx).await?;
    site.bot = Some(to);
    append_switch(&mut tx, cap.agent(), "public_bot", [old.as_str(), to.as_str()], &[]).await?;
    tx.commit().await?;
    live.publish_site(site);
    Ok(Saved::Changed)
}

/// De même, pour le formulaire de contact. Ouvert, sa boîte doit être en service, et la politique à laquelle il mène, publiée.
pub async fn save_contact_form(
    conn: &mut PgConnection,
    (cap, owner): (&CanChangeSettings, Option<&CanChangeSensitiveSettings>),
    live: &Live,
    (server, new): (&ServerForm, FormSettings),
    seen: i64,
) -> Result<Saved, SaveError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SELECT 1 FROM service_settings FOR UPDATE").execute(&mut *tx).await?;
    let mut site = public_site(&mut tx).await?;
    if site.form_version != seen {
        return Err(SaveError::Stale);
    }
    if site.form.as_deref() == Some(&new) {
        return Ok(Saved::Unchanged);
    }
    let old = site.form.as_deref().unwrap_or(&server.form);
    if new.state.is_open() && !old.state.is_open() && owner.is_none() {
        return Err(SaveError::OwnerOnly);
    }
    if new.state.is_open() && server.our_policy && organisation(&mut tx).await?.organisation.is_none() {
        return Err(SaveError::Policy);
    }
    let mailbox = match new.state.mailbox() {
        Some(address) => Some(form_mailbox(&mut tx, address, &new.state).await?.ok_or(SaveError::Mailbox)?),
        None => None,
    };
    site.form_version = sqlx::query_scalar(
        "UPDATE service_settings SET form_version = form_version + 1, form_on = $1, form_sites = $2,
                form_disposable = $3, form_mailbox = $4::uuid RETURNING form_version",
    )
    .bind(new.state.is_open())
    .bind(&new.sites)
    .bind(&new.disposable)
    .bind(mailbox)
    .fetch_one(&mut *tx)
    .await?;
    let changed = [
        ("mailbox", old.state.mailbox() != new.state.mailbox()),
        ("sites", old.sites != new.sites),
        ("disposable", old.disposable != new.disposable),
    ];
    let changed: Vec<_> = changed.into_iter().filter(|(_, changed)| *changed).map(|(name, _)| name).collect();
    let states = [on_off(old.state.is_open()), on_off(new.state.is_open())];
    append_switch(&mut tx, cap.agent(), "contact_form", states, &changed).await?;
    tx.commit().await?;
    site.form = Some(Arc::new(new));
    live.publish_site(site);
    Ok(Saved::Changed)
}

/// L'identifiant de la boîte `address` ; pour un formulaire ouvert, elle doit être activée et envoyer ses emails.
async fn form_mailbox(
    conn: &mut PgConnection,
    address: &EmailAddress,
    state: &FormState,
) -> Result<Option<String>, RepoError> {
    let id = sqlx::query_scalar(
        "SELECT id::text FROM mailboxes WHERE address = $1::citext AND (NOT $2 OR (enabled AND send_mode = 'live'))",
    )
    .bind(address.as_str())
    .bind(state.is_open())
    .fetch_optional(conn)
    .await?;
    Ok(id)
}

/// Ce qui est enregistré de l'envoi des emails (P2-T37b), et la version de ce groupe.
async fn decided(db: impl PgExecutor<'_>) -> Result<(Option<Chosen>, i64), RepoError> {
    let (sending, canary, origin, version): (Option<String>, bool, Option<String>, i64) =
        sqlx::query_as("SELECT mail_sending, mail_canary, mail_origin, mail_version FROM service_settings")
            .fetch_one(db)
            .await?;
    let sending = sending.map(|mode| Sending::parse(&mode).ok_or(RepoError::Corrupt)).transpose()?;
    let outgoing = sending.map(|sending| Outgoing { sending, canary });
    Ok((outgoing.zip(origin).map(|(outgoing, origin)| Chosen { outgoing, origin }), version))
}

/// Enregistre ce que l'outil envoie, si la page montrait encore la version en vigueur (`seen`), et le met en service. Envoyer
/// plus demande le propriétaire (`owner`), y compris pour confirmer à une nouvelle adresse, même « rien » : les annonces à
/// l'équipe partiraient. Sous un verrou, ce qui était choisi pour les personnes est gardé.
pub async fn save_outgoing(
    conn: &mut PgConnection,
    (cap, owner): (&CanChangeSettings, Option<&CanChangeSensitiveSettings>),
    live: &Live,
    new: Outgoing,
    seen: i64,
) -> Result<Saved, SaveError> {
    let ground = live.ground().ok_or(SaveError::Locked)?;
    let mut tx = conn.begin().await?;
    sqlx::query("SELECT 1 FROM service_settings FOR UPDATE").execute(&mut *tx).await?;
    let (stored, version) = decided(&mut *tx).await?;
    if version != seen {
        return Err(SaveError::Stale);
    }
    let mut decided = Chosen { outgoing: new, origin: ground.origin.clone() };
    if ground.in_force(Some(&decided)) != new {
        return Err(SaveError::Locked);
    }
    if let Some(kept) = stored.as_ref().filter(|kept| ground.lock.is_some() && !ground.is_elsewhere(Some(kept))) {
        decided.outgoing.sending = kept.outgoing.sending;
    }
    if stored.as_ref() == Some(&decided) {
        return Ok(Saved::Unchanged);
    }
    let old = ground.in_force(stored.as_ref());
    let team = ground.serves_team(Some(&decided)) && !ground.serves_team(stored.as_ref());
    if (team || new.sends_more_than(old)) && owner.is_none() {
        return Err(SaveError::OwnerOnly);
    }
    let version: i64 = sqlx::query_scalar(
        "UPDATE service_settings SET mail_version = mail_version + 1, mail_sending = $1, mail_canary = $2, mail_origin = $3
         RETURNING mail_version",
    )
    .bind(decided.outgoing.sending.as_str())
    .bind(new.canary)
    .bind(&decided.origin)
    .fetch_one(&mut *tx)
    .await?;
    if new.sending != old.sending || new.canary == old.canary {
        append_switch(&mut tx, cap.agent(), "mail_sending", [old.sending.as_str(), new.sending.as_str()], &[]).await?;
    }
    if new.canary != old.canary {
        append_switch(&mut tx, cap.agent(), "mail_canary", [on_off(old.canary), on_off(new.canary)], &[]).await?;
    }
    tx.commit().await?;
    live.publish_mail(Some(decided), version);
    Ok(Saved::Changed)
}

/// Emails qui partiraient dès l'envoi allumé : les réponses que `send::claim_except` prendrait (une boîte coupée mais
/// en service pour l'envoi compte aussi), et au plus combien d'annonces à l'équipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::FromRow)]
pub struct Waiting {
    pub replies: i64,
    pub notices: i64,
}

pub async fn waiting(db: impl PgExecutor<'_>, now: Timestamp) -> Result<Waiting, RepoError> {
    let grouped = Notice::GROUPED.map(Notice::as_str).to_vec();
    let request = Notice::FOR_AGENT.map(Notice::as_str).to_vec();
    let secs = |age: std::time::Duration| i64::try_from(age.as_secs()).map_err(|_| RepoError::Corrupt);
    let waiting = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE o.kind = 'send_email' AND b.send_mode = 'live' AND m.delivery = 'queued') AS replies,
                count(*) FILTER (WHERE o.kind = 'notify_agent'
                                 AND (o.created_at <= 'epoch'::timestamptz + interval '1 microsecond' * $1 - interval '1 second' *
                                     CASE WHEN o.payload->>'template' = ANY($3) THEN CASE WHEN s.notice_keep_hours > 0
                                              THEN greatest(s.notice_keep_hours * 3600, CASE WHEN o.payload->>'template' = ANY($4) THEN $5 END) END
                                          WHEN o.payload->>'template' = $6 THEN $2
                                          ELSE $2 + greatest(0, coalesce((SELECT extract(epoch FROM 'epoch'::timestamptz + interval '1 microsecond' * $1 - min(n.sent_at))
                                                   FROM outbox n WHERE n.kind = 'notify_agent'), 0)) END) IS NOT TRUE) AS notices
         FROM outbox o CROSS JOIN service_settings s
         LEFT JOIN messages m ON m.id = o.message_id
         LEFT JOIN conversations c ON c.id = m.conversation_id
         LEFT JOIN mailboxes b ON b.id = c.mailbox_id
         WHERE o.sent_at IS NULL AND o.dead_at IS NULL AND o.cancelled_at IS NULL AND o.lease_until IS NULL",
    )
    .bind(now.as_unix_micros())
    .bind(secs(limits::NOTICE_MAX_AGE)?)
    .bind(request)
    .bind(grouped)
    .bind(secs(limits::NOTICE_LATE_AFTER)?)
    .bind(Notice::ArticlesToReview.as_str())
    .fetch_one(db)
    .await?;
    Ok(waiting)
}

/// L'association (P2-T34), la version de ce groupe, et le jour (UTC) du dernier changement de la politique.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredOrganisation {
    pub organisation: Option<Organisation>,
    pub version: i64,
    pub updated: Option<String>,
}

#[derive(sqlx::FromRow)]
struct OrganisationRow {
    org_version: i64,
    /// Vides quand il n'y a pas d'association.
    texts: Vec<String>,
    org_outside_eu: bool,
    updated: Option<String>,
}

/// L'association en base.
pub async fn organisation(conn: &mut PgConnection) -> Result<StoredOrganisation, RepoError> {
    let row: OrganisationRow = sqlx::query_as(
        "SELECT org_version, coalesce(org_outside_eu, false) AS org_outside_eu,
                to_char(privacy_updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD') AS updated,
                array_replace(ARRAY[org_name, org_address, org_contact, org_host, org_mail_host, org_backup_days::text]::text[],
                              NULL, '') AS texts
         FROM service_settings",
    )
    .fetch_one(conn)
    .await?;
    let [name, address, contact, host, mail_host, backup_days] =
        <[String; 6]>::try_from(row.texts).map_err(|_| RepoError::Corrupt)?;
    let typed = Typed { name, address, contact, host, mail_host, backup_days, outside_eu: row.org_outside_eu };
    let organisation = Organisation::parse(&typed).map_err(|_| RepoError::Corrupt)?;
    Ok(StoredOrganisation { organisation, version: row.org_version, updated: row.updated })
}

/// Ce que montre la politique de confidentialité, lu en base.
pub struct Privacy {
    pub organisation: StoredOrganisation,
    /// Les réglages en vigueur.
    pub settings: ServiceSettings,
    pub ai_on: bool,
    /// Elle lit chaque nouvelle demande dès son arrivée (P6-T4a).
    pub ai_arrivals: bool,
    /// Des textes proposés par l'IA sont encore gardés, même si elle vient d'être éteinte.
    pub ai_kept: bool,
}

pub async fn privacy(conn: &mut PgConnection, live: &Live) -> Result<Privacy, RepoError> {
    let organisation = organisation(conn).await?;
    let (ai_on, ai_arrivals, ai_kept) = sqlx::query_as(
        "SELECT ai_on, ai_on AND 'tags:server' = ANY (ai_uses), EXISTS (SELECT 1 FROM ai_drafts) OR EXISTS (SELECT 1 FROM ai_texts)
                  OR EXISTS (SELECT 1 FROM ai_tags) FROM service_settings",
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(Privacy { organisation, settings: load(conn, &live.server).await?.settings, ai_on, ai_arrivals, ai_kept })
}

/// Les brouillons de l'IA (P6-T5b2), et la version de ce groupe.
pub async fn ai_drafts(conn: &mut PgConnection) -> Result<(AiDrafts, i64), RepoError> {
    let (on, calls, days, uses, version): (bool, i32, i32, Vec<String>, i64) =
        sqlx::query_as("SELECT ai_on, ai_calls_a_day, ai_fresh_days, ai_uses, ai_version FROM service_settings")
            .fetch_one(conn)
            .await?;
    let whole = |value: i32| u32::try_from(value).map_err(|_| RepoError::Corrupt);
    let drafts = AiDrafts::new(on, [whole(calls)?, whole(days)?]).map_err(|_| RepoError::Corrupt)?;
    let uses = AiUses::parse(&uses).map_err(|_| RepoError::Corrupt)?;
    Ok((drafts.with_uses(uses), version))
}

/// Enregistre les réglages de l'IA (P6-T5b2d, D20), si la page montrait encore la version en vigueur (`seen`). Ce qui
/// change la politique de confidentialité (`AiDrafts::moves_policy`) fait avancer sa date.
pub async fn save_ai_drafts(
    conn: &mut PgConnection,
    cap: &CanChangeSensitiveSettings,
    reauth: SettingsReauth<'_>,
    new: AiDrafts,
    seen: i64,
    now: Timestamp,
) -> Result<Saved, SaveError> {
    let mut tx = conn.begin().await?;
    owner_confirmed(&mut tx, cap, reauth, now).await?;
    sqlx::query("SELECT 1 FROM service_settings FOR UPDATE").execute(&mut *tx).await?;
    let (old, version) = ai_drafts(&mut tx).await?;
    if version != seen {
        return Err(SaveError::Stale);
    }
    if old == new {
        // Le geste a été confirmé : sa ré-authentification est consommée quand même.
        tx.commit().await?;
        return Ok(Saved::Unchanged);
    }
    let to = new.values();
    sqlx::query(
        "UPDATE service_settings SET ai_version = ai_version + 1, ai_on = $1, ai_calls_a_day = ($2::int[])[1],
           ai_fresh_days = ($2::int[])[2], ai_uses = $4,
           privacy_updated_at = CASE WHEN $5 THEN to_timestamp($3::bigint / 1000000.0) ELSE privacy_updated_at END",
    )
    .bind(new.on())
    .bind(ints(&to)?)
    .bind(now.as_unix_micros())
    .bind(new.uses().lines())
    .bind(old.moves_policy(new))
    .execute(&mut *tx)
    .await?;
    if old.on() != new.on() {
        append_switch(&mut tx, cap.agent(), "ai_drafts", [on_off(old.on()), on_off(new.on())], &[]).await?;
    }
    for of in AiUse::ALL {
        let [from, to] = [old, new].map(|set| set.uses().get(of));
        if from != to {
            let event = append_switch(&mut tx, cap.agent(), of.setting(), [from.code(), to.code()], &[]).await?;
            if to == UseModel::Service {
                // Les responsables le savent aussi par email (ADR 0031 §1).
                alert(&mut tx, "ai_service_changed", event).await?;
            }
        }
    }
    audit_changes(&mut tx, cap.agent(), &AI_DRAFTS, false, &old.values(), &to).await?;
    tx.commit().await?;
    Ok(Saved::Changed)
}

/// Durée des connexions (P2-T40c), et la version de ce groupe.
pub async fn session_rule(conn: &mut PgConnection) -> Result<(SessionRule, i64), RepoError> {
    let (idle, days, version): (i32, i32, i64) =
        sqlx::query_as("SELECT signed_in_idle_hours, signed_in_max_days, signed_in_version FROM service_settings")
            .fetch_one(conn)
            .await?;
    let whole = |value: i32| u32::try_from(value).map_err(|_| RepoError::Corrupt);
    let rule = SessionRule::from_values([whole(idle)?, whole(days)?]).map_err(|_| RepoError::Corrupt)?;
    Ok((rule, version))
}

/// Connexions ouvertes que `rule` arrêterait tout de suite.
pub async fn sessions_ended(conn: &mut PgConnection, rule: SessionRule, now: Timestamp) -> Result<i64, RepoError> {
    let ended = sqlx::query_scalar(
        "SELECT count(*) FROM sessions s, (SELECT 'epoch'::timestamptz + $1 * interval '1 microsecond' AS at) n
         WHERE s.revoked_at IS NULL AND session_usable(s, n.at)
           AND NOT session_usable_under(s, n.at, ($2::int[])[1], ($2::int[])[2])",
    )
    .bind(now.as_unix_micros())
    .bind(ints(&rule.values())?)
    .fetch_one(conn)
    .await?;
    Ok(ended)
}

/// Enregistre la durée des connexions (P2-T40c, D20), si la page montrait encore la version en vigueur (`seen`). Elle vaut tout
/// de suite pour les sessions ouvertes. Celles que l'ancienne durée avait déjà arrêtées sont révoquées d'abord : une durée
/// rallongée n'en rouvre aucune.
pub async fn save_session_rule(
    conn: &mut PgConnection,
    cap: &CanChangeSensitiveSettings,
    reauth: SettingsReauth<'_>,
    new: SessionRule,
    seen: i64,
    now: Timestamp,
) -> Result<Saved, SaveError> {
    let mut tx = conn.begin().await?;
    owner_confirmed(&mut tx, cap, reauth, now).await?;
    sqlx::query("SELECT 1 FROM service_settings FOR UPDATE").execute(&mut *tx).await?;
    let (old, version) = session_rule(&mut tx).await?;
    if version != seen {
        return Err(SaveError::Stale);
    }
    if old == new {
        // Le geste a été confirmé : sa ré-authentification est consommée quand même.
        tx.commit().await?;
        return Ok(Saved::Unchanged);
    }
    write_session_rule(&mut tx, cap.agent(), (old, new), now).await?;
    tx.commit().await?;
    Ok(Saved::Changed)
}

async fn write_session_rule(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    (old, new): (SessionRule, SessionRule),
    now: Timestamp,
) -> Result<(), SaveError> {
    // Une session tenue par une autre action (presque toujours sa révocation) est sautée : l'attendre pourrait bloquer les deux.
    sqlx::query(
        "WITH n AS (SELECT 'epoch'::timestamptz + $1 * interval '1 microsecond' AS at),
              ended AS (SELECT s.id_hash FROM sessions s, n WHERE s.revoked_at IS NULL AND NOT session_usable(s, n.at)
                        FOR UPDATE OF s SKIP LOCKED)
         UPDATE sessions SET revoked_at = n.at FROM n WHERE id_hash IN (SELECT id_hash FROM ended)",
    )
    .bind(now.as_unix_micros())
    .execute(&mut **tx)
    .await?;
    let to = new.values();
    sqlx::query(
        "UPDATE service_settings SET signed_in_version = signed_in_version + 1, signed_in_idle_hours = ($1::int[])[1],
           signed_in_max_days = ($1::int[])[2]",
    )
    .bind(ints(&to)?)
    .execute(&mut **tx)
    .await?;
    audit_changes(tx, agent, &SessionRule::FIELDS, false, &old.values(), &to).await?;
    Ok(())
}

/// Enregistre l'association (quotidien, D17) ou la retire (`None`), si la page montrait encore la version en vigueur
/// (`seen`). Une ligne `settings.changed`, sans les textes.
pub async fn save_organisation(
    conn: &mut PgConnection,
    cap: &CanChangeSettings,
    (new, server): (Option<&Organisation>, &ServerForm),
    seen: i64,
    now: Timestamp,
) -> Result<Saved, SaveError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SELECT 1 FROM service_settings FOR UPDATE").execute(&mut *tx).await?;
    let old = organisation(&mut tx).await?;
    if old.version != seen {
        return Err(SaveError::Stale);
    }
    if old.organisation.as_ref() == new {
        return Ok(Saved::Unchanged);
    }
    if new.is_none() && server.our_policy {
        let form = public_site(&mut tx).await?.form;
        if form.as_deref().unwrap_or(&server.form).state.is_open() {
            return Err(SaveError::Policy);
        }
    }
    write_organisation(&mut tx, cap.agent(), new, now).await?;
    tx.commit().await?;
    Ok(Saved::Changed)
}

async fn write_organisation(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    new: Option<&Organisation>,
    now: Timestamp,
) -> Result<(), SaveError> {
    let days = new.map(|new| i32::from(new.backup_days()));
    let typed = new.map(Organisation::typed);
    let typed = typed.as_ref();
    sqlx::query(
        "UPDATE service_settings SET org_version = org_version + 1, org_name = $1, org_address = $2, org_contact = $3,
           org_host = $4, org_mail_host = $5, org_backup_days = $6, org_outside_eu = $7,
           privacy_updated_at = to_timestamp($8::bigint / 1000000.0)",
    )
    .bind(typed.map(|t| &t.name))
    .bind(typed.map(|t| &t.address))
    .bind(typed.map(|t| &t.contact))
    .bind(typed.map(|t| &t.host))
    .bind(typed.map(|t| &t.mail_host))
    .bind(days)
    .bind(typed.map(|t| t.outside_eu))
    .bind(now.as_unix_micros())
    .execute(&mut **tx)
    .await?;
    let mut details = AuditDetails::new();
    details.insert(AuditCode::from_static("setting")?, AuditValue::Code(AuditCode::from_static("organisation")?))?;
    append_change(tx, agent, details).await?;
    Ok(())
}

/// Allume ou coupe la répartition des nouvelles demandes (quotidien, D17), avec sa ligne au journal. Le choix est le même
/// que celui en vigueur : rien n'est écrit. Les demandes déjà données ne bougent pas.
pub async fn save_routing(conn: &mut PgConnection, cap: &CanChangeSettings, to: Routing) -> Result<Saved, SaveError> {
    let mut tx = conn.begin().await?;
    let saved = write_routing(&mut tx, cap.agent(), to).await?;
    tx.commit().await?;
    Ok(saved)
}

pub(crate) async fn write_routing(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    to: Routing,
) -> Result<Saved, SaveError> {
    let changed = sqlx::query("UPDATE service_settings SET routing_on = $1 WHERE routing_on <> $1")
        .bind(to == Routing::On)
        .execute(&mut **tx)
        .await?;
    if changed.rows_affected() == 0 {
        return Ok(Saved::Unchanged);
    }
    let mut details = AuditDetails::new();
    details.insert(AuditCode::from_static("setting")?, AuditValue::Code(AuditCode::from_static("routing")?))?;
    details.insert(AuditCode::from_static("to")?, AuditValue::Code(AuditCode::from_static(to.as_str())?))?;
    append_change(tx, agent, details).await?;
    Ok(Saved::Changed)
}

/// À qui va la suite d'une demande fermée (P1-T24, quotidien, D17), avec sa ligne au journal. Le même choix n'écrit rien.
pub async fn save_follow_ups(
    conn: &mut PgConnection,
    cap: &CanChangeSettings,
    to: FollowUps,
) -> Result<Saved, SaveError> {
    let mut tx = conn.begin().await?;
    let saved = write_follow_ups(&mut tx, cap.agent(), to).await?;
    tx.commit().await?;
    Ok(saved)
}

pub(crate) async fn write_follow_ups(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    to: FollowUps,
) -> Result<Saved, SaveError> {
    let changed =
        sqlx::query("UPDATE service_settings SET follow_up_same_person = $1 WHERE follow_up_same_person <> $1")
            .bind(to == FollowUps::SamePerson)
            .execute(&mut **tx)
            .await?;
    if changed.rows_affected() == 0 {
        return Ok(Saved::Unchanged);
    }
    let mut details = AuditDetails::new();
    details.insert(AuditCode::from_static("setting")?, AuditValue::Code(AuditCode::from_static("follow_ups")?))?;
    details.insert(AuditCode::from_static("to")?, AuditValue::Code(AuditCode::from_static(to.as_str())?))?;
    append_change(tx, agent, details).await?;
    Ok(Saved::Changed)
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

/// Place des images gardées (P2-T58), et la version de ce groupe.
pub async fn image_room(db: impl PgExecutor<'_>) -> Result<(ImageRoom, i64), RepoError> {
    let (total, person, version): (i32, i32, i64) =
        sqlx::query_as("SELECT library_images, person_images, images_version FROM service_settings")
            .fetch_one(db)
            .await?;
    let whole = |value: i32| u32::try_from(value).map_err(|_| RepoError::Corrupt);
    let room = ImageRoom::from_values([whole(total)?, whole(person)?]).map_err(|_| RepoError::Corrupt)?;
    Ok((room, version))
}

/// Enregistre la place des images (quotidien, D17), si la page montrait encore la version en vigueur (`seen`). Une limite plus
/// basse que ce qui est déjà gardé n'efface rien : elle refuse les envois suivants.
pub async fn save_image_room(
    conn: &mut PgConnection,
    cap: &CanChangeSettings,
    new: ImageRoom,
    seen: i64,
) -> Result<Saved, SaveError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SELECT 1 FROM service_settings FOR UPDATE").execute(&mut *tx).await?;
    let (old, version) = image_room(&mut *tx).await?;
    if version != seen {
        return Err(SaveError::Stale);
    }
    if old == new {
        return Ok(Saved::Unchanged);
    }
    write_image_room(&mut tx, cap.agent(), (old, new)).await?;
    tx.commit().await?;
    Ok(Saved::Changed)
}

async fn write_image_room(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    (from, to): (ImageRoom, ImageRoom),
) -> Result<(), SaveError> {
    sqlx::query(
        "UPDATE service_settings SET images_version = images_version + 1, library_images = ($1::int[])[1],
           person_images = ($1::int[])[2]",
    )
    .bind(ints(&to.values())?)
    .execute(&mut **tx)
    .await?;
    audit_changes(tx, agent, &ImageRoom::FIELDS, false, &from.values(), &to.values()).await
}

/// Jours entre deux revues du bot (P5-T8b3b, quotidien, D17), avec sa ligne au journal. Le même choix n'écrit rien.
pub async fn save_bot_review(
    conn: &mut PgConnection,
    cap: &CanChangeSettings,
    to: ReviewEvery,
) -> Result<Saved, SaveError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SELECT FROM service_settings FOR UPDATE").execute(&mut *tx).await?;
    let from = crate::bot_reviews::every(&mut tx).await?;
    if from == to {
        return Ok(Saved::Unchanged);
    }
    write_bot_review(&mut tx, cap.agent(), (from, to)).await?;
    tx.commit().await?;
    Ok(Saved::Changed)
}

async fn write_bot_review(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    (from, to): (ReviewEvery, ReviewEvery),
) -> Result<(), SaveError> {
    let days = i32::try_from(to.days()).map_err(|_| RepoError::Corrupt)?;
    sqlx::query("UPDATE service_settings SET bot_review_days = $1").bind(days).execute(&mut **tx).await?;
    audit_changes(tx, agent, &[BOT_REVIEW], false, &[from.days()], &[to.days()]).await?;
    Ok(())
}

/// Une ligne pour un interrupteur : son nom, son état avant et après, et le nom de ce qui change d'autre, sans valeur.
async fn append_switch(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    setting: &'static str,
    [from, to]: [&'static str; 2],
    changed: &[&'static str],
) -> Result<i64, SaveError> {
    let mut details = AuditDetails::new();
    let states = [("setting", setting), ("from", from), ("to", to)];
    for (key, value) in states.into_iter().chain(changed.iter().map(|name| (*name, "changed"))) {
        details.insert(AuditCode::from_static(key)?, AuditValue::Code(AuditCode::from_static(value)?))?;
    }
    append_change(tx, agent, details).await
}

/// Une ligne `settings.changed` au journal ; rend son numéro.
async fn append_change(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    details: AuditDetails,
) -> Result<i64, SaveError> {
    let entry = AuditEntry {
        actor: AuditActor::Agent(agent),
        action: AuditCode::from_static("settings.changed")?,
        target: None,
        ip_hash: None,
        details,
    };
    Ok(audit::append(tx, &entry).await?)
}

/// Une ligne `settings.changed` par réglage dont la valeur change, et par réglage du groupe à son premier
/// enregistrement (`first` : il ne suit plus la configuration du serveur) ; aucune donnée personnelle.
async fn audit_changes(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    fields: &'static [Field],
    first: bool,
    from: &[u32],
    to: &[u32],
) -> Result<(), SaveError> {
    for (field, (from, to)) in fields.iter().zip(from.iter().zip(to)).filter(|(_, (from, to))| first || from != to) {
        let mut details = AuditDetails::new();
        details.insert(AuditCode::from_static("setting")?, AuditValue::Code(AuditCode::from_static(field.name)?))?;
        details.insert(AuditCode::from_static("from")?, AuditValue::Int(i64::from(*from)))?;
        details.insert(AuditCode::from_static("to")?, AuditValue::Int(i64::from(*to)))?;
        append_change(tx, agent, details).await?;
    }
    Ok(())
}
