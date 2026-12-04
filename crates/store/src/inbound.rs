//! Registre de réception `inbound_emails` (P1-T2, migration 0013) et curseurs de relève des boîtes. Un lot relevé
//! s'inscrit dans **une** transaction de l'appelant : lignes (stockées ou rejetées), puis curseur du dossier. `\Seen`
//! ne se pose qu'après son COMMIT (job de réception). Rôle `app_rw`.

use domain::ids::MailboxId;
use domain::limits;
use domain::mailbox::{ImapUid, MailCursor, MailFolder, RejectReason, UidValidity};
use domain::ports::RawSha256;
use sqlx::{Connection, PgConnection, PgPool, Postgres, Transaction};

#[derive(Debug, thiserror::Error)]
pub enum InboundError {
    #[error("boîte mail introuvable")]
    MailboxMissing,
    #[error("lot plus grand que la limite")]
    BatchTooLarge,
    /// Un curseur lu viole un invariant du domaine : alerte, jamais de panique.
    #[error("curseur de relève incohérent en base")]
    Corrupt,
    /// Seul le SQLSTATE est gardé : le DETAIL de PostgreSQL peut répéter une donnée.
    #[error("base de données (SQLSTATE {})", sqlstate.as_deref().unwrap_or("inconnu"))]
    Database { sqlstate: Option<String> },
}

impl From<sqlx::Error> for InboundError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database { sqlstate: error.as_database_error().and_then(|e| e.code()).map(|c| c.into_owned()) }
    }
}

/// Sort d'un email relevé.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Brut écrit dans le stockage des blobs sous cette empreinte.
    Stored(RawSha256),
    /// Rejeté avant stockage : rien n'est écrit dans les blobs.
    Rejected(RejectReason),
}

/// Un email du lot : son UID, sa taille (réelle, ou annoncée par le serveur pour un trop gros) et son sort.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recorded {
    pub uid: ImapUid,
    pub size: u64,
    pub outcome: Outcome,
}

const LOCK_INBOX: &str = "SELECT uid_validity, last_uid FROM mailboxes WHERE id = $1::uuid FOR UPDATE";
const LOCK_JUNK: &str = "SELECT junk_uid_validity, junk_last_uid FROM mailboxes WHERE id = $1::uuid FOR UPDATE";
const READ_INBOX: &str = "SELECT uid_validity, last_uid FROM mailboxes WHERE id = $1::uuid";
const READ_JUNK: &str = "SELECT junk_uid_validity, junk_last_uid FROM mailboxes WHERE id = $1::uuid";
const SET_INBOX: &str = "UPDATE mailboxes SET uid_validity = $2, last_uid = $3 WHERE id = $1::uuid";
const SET_JUNK: &str = "UPDATE mailboxes SET junk_uid_validity = $2, junk_last_uid = $3 WHERE id = $1::uuid";
const INSERT: &str =
    "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, reject_reason, raw_sha256, size_bytes)
     VALUES ($1::uuid, $2, $3, $4, $5, $6, $7, $8) ON CONFLICT DO NOTHING";

fn folder_name(folder: MailFolder) -> &'static str {
    match folder {
        MailFolder::Inbox => "inbox",
        MailFolder::Junk => "junk",
    }
}

async fn read_cursor(
    conn: &mut PgConnection,
    sql: &'static str,
    id: MailboxId,
) -> Result<Option<MailCursor>, InboundError> {
    let row: Option<(Option<i64>, Option<i64>)> = sqlx::query_as(sql).bind(id.to_string()).fetch_optional(conn).await?;
    match row.ok_or(InboundError::MailboxMissing)? {
        (None, None) => Ok(None),
        (Some(validity), Some(last_uid)) => {
            let uid_validity = u32::try_from(validity).ok().and_then(UidValidity::new).ok_or(InboundError::Corrupt)?;
            let last_uid = u32::try_from(last_uid).map_err(|_| InboundError::Corrupt)?;
            Ok(Some(MailCursor { uid_validity, last_uid }))
        }
        _ => Err(InboundError::Corrupt),
    }
}

/// Où reprendre la relève d'un dossier ; `None` : depuis le début.
pub async fn cursor(pool: &PgPool, id: MailboxId, folder: MailFolder) -> Result<Option<MailCursor>, InboundError> {
    let sql = match folder {
        MailFolder::Inbox => READ_INBOX,
        MailFolder::Junk => READ_JUNK,
    };
    read_cursor(&mut *pool.acquire().await?, sql, id).await
}

/// Inscrit un lot relevé sous `uid_validity` et renvoie le nombre de lignes nouvelles (une ligne existante, même
/// contenu ou même email IMAP, est ignorée). Le curseur du dossier, verrouillé avec la boîte, n'est écrit que s'il
/// avance sous la même UIDVALIDITY, ou si l'UIDVALIDITY a changé : deux relèves concurrentes ne le font jamais reculer.
pub async fn record_batch(
    tx: &mut Transaction<'_, Postgres>,
    id: MailboxId,
    folder: MailFolder,
    uid_validity: UidValidity,
    records: &[Recorded],
) -> Result<u64, InboundError> {
    if records.len() > limits::INGEST_BATCH_MAX_MESSAGES {
        return Err(InboundError::BatchTooLarge);
    }
    let (lock, set) = match folder {
        MailFolder::Inbox => (LOCK_INBOX, SET_INBOX),
        MailFolder::Junk => (LOCK_JUNK, SET_JUNK),
    };
    let current = read_cursor(tx, lock, id).await?;
    let mut inserted = 0;
    for record in records {
        let (status, reason, sha) = match record.outcome {
            Outcome::Stored(sha) => ("stored", None, Some(sha.as_bytes().to_vec())),
            Outcome::Rejected(RejectReason::TooLarge) => ("rejected", Some("too_large"), None),
            Outcome::Rejected(RejectReason::HeadersTooLarge) => ("rejected", Some("headers_too_large"), None),
        };
        inserted += sqlx::query(INSERT)
            .bind(id.to_string())
            .bind(folder_name(folder))
            .bind(i64::from(uid_validity.get()))
            .bind(i64::from(record.uid.get()))
            .bind(status)
            .bind(reason)
            .bind(sha)
            .bind(i64::try_from(record.size).unwrap_or(i64::MAX))
            .execute(&mut **tx)
            .await?
            .rows_affected();
    }
    let Some(last_uid) = records.iter().map(|r| r.uid.get()).max() else { return Ok(inserted) };
    let advances = current.is_none_or(|c| c.uid_validity != uid_validity || last_uid > c.last_uid);
    if advances {
        sqlx::query(set)
            .bind(id.to_string())
            .bind(i64::from(uid_validity.get()))
            .bind(i64::from(last_uid))
            .execute(&mut **tx)
            .await?;
    }
    Ok(inserted)
}

/// Verrou de relève d'une boîte (verrou consultatif de session) : une seule relève à la fois par boîte, toutes instances
/// confondues. Tenu par une connexion détachée du pool : il tombe quand il est lâché, ou avec le processus.
#[derive(Debug)]
pub struct IngestLock {
    conn: PgConnection,
}

impl IngestLock {
    /// Le verrou est-il encore tenu ? Si la connexion est morte (PostgreSQL redémarré), le serveur l'a déjà lâché.
    pub async fn held(&mut self) -> bool {
        let query =
            "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND pid = pg_backend_pid() AND granted)";
        sqlx::query_scalar(query).fetch_one(&mut self.conn).await.unwrap_or(false)
    }

    /// Lâche le verrou tout de suite, sans attendre que le serveur voie la connexion fermée.
    pub async fn release(mut self) -> Result<(), InboundError> {
        sqlx::query("SELECT pg_advisory_unlock_all()").execute(&mut self.conn).await?;
        Ok(self.conn.close().await?)
    }
}

/// Prend le verrou de relève de la boîte ; `None` si une autre relève le tient.
pub async fn try_lock_ingest(pool: &PgPool, id: MailboxId) -> Result<Option<IngestLock>, InboundError> {
    let mut conn = pool.acquire().await?.detach();
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtextextended('waqf.ingest:' || $1, 0))")
        .bind(id.to_string())
        .fetch_one(&mut conn)
        .await?;
    Ok(locked.then_some(IngestLock { conn }))
}
