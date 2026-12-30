//! Boîtes mail réglées à l'écran (P2-T38c, SECURITY §8) : ajoutées et changées par un propriétaire avec sa clé d'accès,
//! jamais depuis un compte bloqué. Un changement vaut au prochain passage des tâches, sans redémarrer ; il laisse une ligne au
//! journal, sans adresse ni serveur, et prévient chaque administrateur et propriétaire. Un secret ne sert qu'à ses premiers
//! serveurs : la base le garantit (`mailbox_servers`, migration 0193).

use domain::audit::{AuditActor, AuditCode, AuditTarget, AuditValue};
use domain::authz::CanChangeSensitiveSettings;
use domain::ids::MailboxId;
use domain::mailbox_setup::{IMAP_PORT, MailboxSettings, Typed, reply_domain};
use domain::{EmailAddress, Timestamp, limits};
use sqlx::{Connection, PgConnection, PgExecutor, Postgres, Transaction};

use crate::bot::BotStoreError;
use crate::bot_key;
use crate::bot_live::{alert, record_on};
use crate::bot_rules::{RulesError, owner_confirmed};
use crate::service_settings::{Saved, SettingsReauth};

#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    #[error(transparent)]
    Rules(#[from] RulesError),
    #[error("cette adresse a déjà sa boîte")]
    Taken,
    /// Le mot de passe partirait vers un autre serveur que celui de sa première fois.
    #[error("secret déjà lié à un autre serveur")]
    OtherServer,
    /// Le formulaire de contact ouvert répond par cette boîte : elle ne s'arrête pas avant lui.
    #[error("boîte du formulaire de contact ouvert")]
    FormUses,
    #[error("trop de boîtes en service")]
    TooMany,
    #[error("boîte inconnue")]
    Unknown,
}

impl From<BotStoreError> for SetupError {
    fn from(error: BotStoreError) -> Self {
        Self::Rules(error.into())
    }
}

impl From<sqlx::Error> for SetupError {
    fn from(error: sqlx::Error) -> Self {
        match error.as_database_error() {
            Some(e) if e.constraint() == Some("mailbox_servers_pinned") => Self::OtherServer,
            Some(e) if e.constraint() == Some("mailboxes_address_key") => Self::Taken,
            _ => Self::Rules(error.into()),
        }
    }
}

/// Une boîte et ses réglages, tels que le formulaire les montre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mailbox {
    pub id: MailboxId,
    pub address: String,
    pub settings: Typed,
    /// Marche parallèle : ses réponses sont retenues (EMAIL §4.6), réglé sur le serveur.
    pub held: bool,
    pub version: i64,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: String,
    address: String,
    imap_host: String,
    smtp_host: String,
    smtp_port: i32,
    secret_ref: String,
    smtp_user: Option<String>,
    smtp_secret_ref: Option<String>,
    junk_folder: Option<String>,
    sent_folder: Option<String>,
    authserv_id: Option<String>,
    server_copies: bool,
    plus_addressing: bool,
    enabled: bool,
    held: bool,
    setup_version: i64,
}

impl TryFrom<Row> for Mailbox {
    type Error = BotStoreError;

    fn try_from(row: Row) -> Result<Self, BotStoreError> {
        Ok(Self {
            id: MailboxId::parse(&row.id).map_err(|_| BotStoreError::Corrupt)?,
            address: row.address,
            held: row.held,
            version: row.setup_version,
            settings: Typed {
                imap_host: row.imap_host,
                smtp_host: row.smtp_host,
                smtp_port: row.smtp_port.to_string(),
                secret: row.secret_ref,
                send_user: row.smtp_user.unwrap_or_default(),
                send_secret: row.smtp_secret_ref.unwrap_or_default(),
                junk_folder: row.junk_folder.unwrap_or_default(),
                sent_folder: row.sent_folder.unwrap_or_default(),
                authserv_id: row.authserv_id.unwrap_or_default(),
                server_copies: row.server_copies,
                plus_addressing: row.plus_addressing,
                enabled: row.enabled,
            },
        })
    }
}

/// Toutes les boîtes, en service ou non, par adresse ; celle de `only` s'il est donné.
pub async fn list(db: impl PgExecutor<'_>, only: Option<MailboxId>) -> Result<Vec<Mailbox>, BotStoreError> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id::text, address::text, imap_host, smtp_host, smtp_port, secret_ref, smtp_user, smtp_secret_ref, junk_folder,
                sent_folder, authserv_id, sent_copy = 'server' AS server_copies, plus_addressing, enabled,
                send_mode <> 'live' AS held, setup_version
         FROM mailboxes WHERE $1::uuid IS NULL OR id = $1::uuid ORDER BY address LIMIT $2",
    )
    .bind(only.map(|id| id.to_string()))
    .bind(i64::try_from(limits::MAILBOX_LIST_MAX).unwrap_or(i64::MAX))
    .fetch_all(db)
    .await?;
    rows.into_iter().map(Mailbox::try_from).collect()
}

/// Ajoute la boîte `address`.
pub async fn add(
    conn: &mut PgConnection,
    cap: &CanChangeSensitiveSettings,
    reauth: SettingsReauth<'_>,
    (address, new): (&EmailAddress, &MailboxSettings),
    now: Timestamp,
) -> Result<MailboxId, SetupError> {
    let mut tx = conn.begin().await?;
    allowed(&mut tx, cap, reauth, now).await?;
    let id: String = sqlx::query_scalar(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, smtp_user,
                                smtp_secret_ref, junk_folder, sent_folder, authserv_id, sent_copy, plus_addressing, enabled)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15) RETURNING id::text",
    )
    .bind(address.as_str())
    .bind(reply_domain(address))
    .bind(new.imap_host.as_str())
    .bind(i32::from(IMAP_PORT))
    .bind(new.smtp_host.as_str())
    .bind(i32::from(new.smtp_port.number()))
    .bind(new.secret.as_str())
    .bind(new.send_login.as_ref().map(|login| login.user.as_str()))
    .bind(new.send_login.as_ref().map(|login| login.secret.as_str()))
    .bind(new.junk_folder.as_deref())
    .bind(new.sent_folder.as_deref())
    .bind(new.authserv_id.as_ref().map(|id| id.as_str()))
    .bind(if new.server_copies { "server" } else { "append" })
    .bind(new.plus_addressing)
    .bind(new.enabled)
    .fetch_one(&mut *tx)
    .await?;
    let id = MailboxId::parse(&id).map_err(|_| BotStoreError::Corrupt)?;
    finish(tx, cap, (id, "mailbox.added"), new).await?;
    Ok(id)
}

/// Change les réglages de la boîte `id`, si la page montrait encore la version en vigueur (`seen`). Les mêmes n'écrivent rien.
pub async fn change(
    conn: &mut PgConnection,
    cap: &CanChangeSensitiveSettings,
    reauth: SettingsReauth<'_>,
    (id, new): (MailboxId, &MailboxSettings),
    seen: i64,
    now: Timestamp,
) -> Result<Saved, SetupError> {
    let mut tx = conn.begin().await?;
    allowed(&mut tx, cap, reauth, now).await?;
    sqlx::query("SELECT 1 FROM mailboxes WHERE id = $1::uuid FOR UPDATE")
        .bind(id.to_string())
        .execute(&mut *tx)
        .await?;
    let old = list(&mut *tx, Some(id)).await?.pop().ok_or(SetupError::Unknown)?;
    if old.version != seen {
        return Err(RulesError::Stale.into());
    }
    if MailboxSettings::parse(&old.settings).as_ref() == Ok(new) {
        // Le geste a été confirmé : sa ré-authentification est consommée quand même.
        tx.commit().await?;
        return Ok(Saved::Unchanged);
    }
    if old.settings.enabled && !new.enabled && form_uses(&mut *tx, id).await? {
        return Err(SetupError::FormUses);
    }
    sqlx::query(
        "UPDATE mailboxes SET setup_version = setup_version + 1, imap_port = CASE WHEN imap_host = $2 THEN imap_port ELSE $3 END,
                imap_host = $2, smtp_host = $4, smtp_port = $5, secret_ref = $6, smtp_user = $7, smtp_secret_ref = $8,
                junk_folder = $9, sent_folder = $10, authserv_id = $11, sent_copy = $12, plus_addressing = $13, enabled = $14
         WHERE id = $1::uuid",
    )
    .bind(id.to_string())
    .bind(new.imap_host.as_str())
    .bind(i32::from(IMAP_PORT))
    .bind(new.smtp_host.as_str())
    .bind(i32::from(new.smtp_port.number()))
    .bind(new.secret.as_str())
    .bind(new.send_login.as_ref().map(|login| login.user.as_str()))
    .bind(new.send_login.as_ref().map(|login| login.secret.as_str()))
    .bind(new.junk_folder.as_deref())
    .bind(new.sent_folder.as_deref())
    .bind(new.authserv_id.as_ref().map(|id| id.as_str()))
    .bind(if new.server_copies { "server" } else { "append" })
    .bind(new.plus_addressing)
    .bind(new.enabled)
    .execute(&mut *tx)
    .await?;
    finish(tx, cap, (id, "mailbox.changed"), new).await?;
    Ok(Saved::Changed)
}

/// Le formulaire de contact ouvert répond-il par cette boîte ?
pub async fn form_uses(db: impl PgExecutor<'_>, id: MailboxId) -> Result<bool, BotStoreError> {
    let used = "SELECT EXISTS (SELECT 1 FROM service_settings WHERE form_on AND form_mailbox = $1::uuid)";
    Ok(sqlx::query_scalar(used).bind(id.to_string()).fetch_one(db).await?)
}

async fn allowed(
    tx: &mut Transaction<'_, Postgres>,
    cap: &CanChangeSensitiveSettings,
    reauth: SettingsReauth<'_>,
    now: Timestamp,
) -> Result<(), SetupError> {
    owner_confirmed(tx, cap, reauth, now).await?;
    if bot_key::locked_until(tx, cap.agent(), now).await?.is_some() {
        return Err(RulesError::Locked.into());
    }
    // Un seul changement de boîte ou de formulaire à la fois : le nombre de boîtes et celle du formulaire restent vrais.
    sqlx::query("SELECT 1 FROM service_settings FOR UPDATE").execute(&mut **tx).await?;
    Ok(())
}

async fn finish(
    mut tx: Transaction<'_, Postgres>,
    cap: &CanChangeSensitiveSettings,
    (id, action): (MailboxId, &'static str),
    new: &MailboxSettings,
) -> Result<(), SetupError> {
    // Au-delà, la relève refuserait toutes les boîtes (`mailboxes::enabled`).
    let on: i64 = sqlx::query_scalar("SELECT count(*) FROM mailboxes WHERE enabled").fetch_one(&mut *tx).await?;
    if usize::try_from(on).map_or(true, |on| on > limits::MAX_MAILBOXES) {
        return Err(SetupError::TooMany);
    }
    let state = AuditCode::from_static(if new.enabled { "on" } else { "off" }).map_err(RulesError::from)?;
    let target = AuditTarget::new("mailbox", id.as_uuid()).map_err(RulesError::from)?;
    let details = vec![("status", AuditValue::Code(state))];
    let event = record_on(&mut tx, AuditActor::Agent(cap.agent()), action, Some(target), details).await?;
    alert(&mut tx, "mailbox_changed", event).await?;
    tx.commit().await?;
    Ok(())
}
