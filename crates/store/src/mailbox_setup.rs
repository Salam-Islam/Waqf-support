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
    /// Elle a déjà reçu des emails : ceux d'un autre serveur ou dossier pourraient porter les mêmes numéros (UID), et ne
    /// seraient jamais lus. Le changement se fait sur le serveur, après contrôle (OPERATIONS §2).
    #[error("boîte déjà relevée à un autre endroit")]
    Received,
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
        crate::tally::note_error(&error);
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
    /// Port de réception, 993 sauf réglage fait sur le serveur.
    pub imap_port: u16,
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
    imap_port: i32,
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
            imap_port: u16::try_from(row.imap_port).map_err(|_| BotStoreError::Corrupt)?,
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

/// Toutes les boîtes, en service ou non, par adresse ; celle de `only` s'il est donné. Pas celles en XOAUTH2, réglées en SQL : la
/// relève ne sait pas les lire, une seule en service arrêterait les autres.
pub async fn list(db: impl PgExecutor<'_>, only: Option<MailboxId>) -> Result<Vec<Mailbox>, BotStoreError> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id::text, address::text, imap_host, imap_port, smtp_host, smtp_port, secret_ref, smtp_user, smtp_secret_ref, junk_folder,
                sent_folder, authserv_id, sent_copy = 'server' AS server_copies, plus_addressing, enabled,
                send_mode <> 'live' AS held, setup_version
         FROM mailboxes WHERE imap_auth = 'password' AND ($1::uuid IS NULL OR id = $1::uuid) ORDER BY address LIMIT $2",
    )
    .bind(only.map(|id| id.to_string()))
    .bind(i64::try_from(limits::MAILBOX_LIST_MAX).unwrap_or(i64::MAX))
    .fetch_all(db)
    .await?;
    rows.into_iter().map(Mailbox::try_from).collect()
}

/// Dernier email reçu et dernière réponse partie d'une boîte, s'il y en a.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Activity {
    pub received: Option<Timestamp>,
    pub sent: Option<Timestamp>,
}

/// L'activité des boîtes de `list`, par numéro (P2-T38b).
pub async fn activity(db: impl PgExecutor<'_>) -> Result<Vec<(MailboxId, Activity)>, BotStoreError> {
    let rows: Vec<(String, Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT b.id::text, (extract(epoch FROM i.at) * 1000000)::bigint, (extract(epoch FROM o.at) * 1000000)::bigint
         FROM mailboxes b
         LEFT JOIN (SELECT mailbox_id, max(received_at) AS at FROM inbound_emails GROUP BY mailbox_id) i ON i.mailbox_id = b.id
         LEFT JOIN (SELECT c.mailbox_id, max(o.sent_at) AS at
                    FROM outbox o JOIN messages m ON m.id = o.message_id JOIN conversations c ON c.id = m.conversation_id
                    WHERE o.kind = 'send_email' AND o.sent_at IS NOT NULL GROUP BY c.mailbox_id) o ON o.mailbox_id = b.id
         ORDER BY b.address LIMIT $1",
    )
    .bind(i64::try_from(limits::MAILBOX_LIST_MAX).unwrap_or(i64::MAX))
    .fetch_all(db)
    .await?;
    let at =
        |micros: Option<i64>| micros.map(Timestamp::from_unix_micros).transpose().map_err(|_| BotStoreError::Corrupt);
    rows.into_iter()
        .map(|(id, received, sent)| {
            let id = MailboxId::parse(&id).map_err(|_| BotStoreError::Corrupt)?;
            Ok((id, Activity { received: at(received)?, sent: at(sent)? }))
        })
        .collect()
}

/// Un nom de mot de passe encore lié à aucun serveur, à proposer pour une boîte neuve (P1-T27e) : `mailbox-support`, puis
/// `mailbox-support2`… Jamais tiré de l'adresse, car ce nom va dans les journaux. `None` : tous pris.
pub async fn free_secret(db: impl PgExecutor<'_>) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT name FROM (SELECT n, 'mailbox-support' || CASE n WHEN 1 THEN '' ELSE n::text END AS name FROM generate_series(1, 99) AS n) AS s
         WHERE NOT EXISTS (SELECT 1 FROM mailbox_servers p WHERE p.name = s.name) ORDER BY n LIMIT 1",
    )
    .fetch_optional(db)
    .await
}

/// Ce qui ferait refuser ces réglages, à dire avant de demander la clé ; `id` : la boîte changée. L'enregistrement refait
/// ces contrôles sous verrou.
pub async fn check(
    conn: &mut PgConnection,
    id: Option<MailboxId>,
    (address, new): (&EmailAddress, &MailboxSettings),
) -> Result<(), SetupError> {
    let refusal: Option<String> = sqlx::query_scalar(
        "WITH old AS (SELECT * FROM mailboxes WHERE id = $2::uuid),
              kept AS (SELECT 1 FROM old WHERE secret_ref = $3 AND coalesce(smtp_secret_ref, secret_ref) = $5
                                           AND lower(imap_host) = $4 AND lower(smtp_host) = $6)
         SELECT CASE
           WHEN EXISTS (SELECT 1 FROM mailboxes WHERE address = $1::citext AND id IS DISTINCT FROM $2::uuid) THEN 'taken'
           WHEN NOT EXISTS (SELECT 1 FROM kept)
            AND EXISTS (SELECT 1 FROM mailbox_servers p WHERE (p.name = $3 AND p.imap_host IS DISTINCT FROM $4)
                                                           OR (p.name = $5 AND p.smtp_host IS DISTINCT FROM $6)) THEN 'other_server'
           WHEN EXISTS (SELECT 1 FROM old
                        WHERE (lower(imap_host) <> $4 AND (last_uid IS NOT NULL OR junk_last_uid IS NOT NULL))
                           OR (junk_folder IS DISTINCT FROM $9 AND junk_last_uid IS NOT NULL)) THEN 'received'
           WHEN $7 AND (SELECT count(*) FROM mailboxes WHERE enabled AND id IS DISTINCT FROM $2::uuid) >= $8 THEN 'full'
         END",
    )
    .bind(address.as_str())
    .bind(id.map(|id| id.to_string()))
    .bind(new.secret.as_str())
    .bind(new.imap_host.as_str())
    .bind(new.send_login.as_ref().map_or(&new.secret, |login| &login.secret).as_str())
    .bind(new.smtp_host.as_str())
    .bind(new.enabled)
    .bind(i64::try_from(limits::MAX_MAILBOXES).unwrap_or(i64::MAX))
    .bind(new.junk_folder.as_deref())
    .fetch_one(&mut *conn)
    .await?;
    match (refusal.as_deref(), id) {
        (Some("taken"), _) => Err(SetupError::Taken),
        (Some("other_server"), _) => Err(SetupError::OtherServer),
        (Some("received"), _) => Err(SetupError::Received),
        // Au-delà, la relève refuserait toutes les boîtes (`mailboxes::enabled`).
        (Some(_), _) => Err(SetupError::TooMany),
        (None, Some(id)) if !new.enabled && form_uses(conn, id).await? => Err(SetupError::FormUses),
        (None, _) => Ok(()),
    }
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
    check(&mut tx, None, (address, new)).await?;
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
    let address = EmailAddress::parse(&old.address).map_err(|_| BotStoreError::Corrupt)?;
    check(&mut tx, Some(id), (&address, new)).await?;
    sqlx::query(
        "UPDATE mailboxes SET setup_version = setup_version + 1, imap_port = CASE WHEN lower(imap_host) = $2 THEN imap_port ELSE $3 END,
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
    let state = AuditCode::from_static(if new.enabled { "on" } else { "off" }).map_err(RulesError::from)?;
    let target = AuditTarget::new("mailbox", id.as_uuid()).map_err(RulesError::from)?;
    let details = vec![("status", AuditValue::Code(state))];
    let event = record_on(&mut tx, AuditActor::Agent(cap.agent()), action, Some(target), details).await?;
    alert(&mut tx, "mailbox_changed", event).await?;
    tx.commit().await?;
    Ok(())
}
