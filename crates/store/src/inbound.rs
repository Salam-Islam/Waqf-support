//! Registre de réception `inbound_emails` (P1-T2, migration 0013) et curseurs de relève des boîtes. Un lot relevé
//! s'inscrit dans **une** transaction de l'appelant : lignes (stockées ou rejetées), puis curseur du dossier. `\Seen`
//! ne se pose qu'après son COMMIT (job de réception). Rôle `app_rw`.

use domain::authz::CanReception;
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
    /// Une valeur lue (curseur, statut, motif) viole un invariant du domaine : alerte, jamais de panique.
    #[error("valeur de relève incohérente en base")]
    Corrupt,
    /// Seul le SQLSTATE est gardé : le DETAIL de PostgreSQL peut répéter une donnée.
    #[error("base de données (SQLSTATE {})", sqlstate.as_deref().unwrap_or("inconnu"))]
    Database { sqlstate: Option<String> },
}

impl From<sqlx::Error> for InboundError {
    fn from(error: sqlx::Error) -> Self {
        crate::tally::note_error(&error);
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
    /// Présent dans la boîte mais jamais rendu par le serveur : aucune ligne (rien n'a été reçu), mais le curseur le
    /// dépasse. Le rapprochement quotidien le compte alors parmi les emails absents du registre (EMAIL §4.7).
    Unreadable,
}

/// Un email du lot : son UID, sa taille (réelle, ou annoncée par le serveur pour un trop gros) et son sort.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recorded {
    pub uid: ImapUid,
    pub size: u64,
    pub outcome: Outcome,
}

// `FOR NO KEY UPDATE` suffit à sérialiser deux relèves (il s'exclut lui-même) et laisse passer le verrou partagé
// `FOR KEY SHARE` que le travailleur d'envoi prend sur chaque boîte (marche parallèle, P2-T10a).
const LOCK_INBOX: &str = "SELECT uid_validity, last_uid FROM mailboxes WHERE id = $1::uuid FOR NO KEY UPDATE";
const LOCK_JUNK: &str = "SELECT junk_uid_validity, junk_last_uid FROM mailboxes WHERE id = $1::uuid FOR NO KEY UPDATE";
const READ_INBOX: &str = "SELECT uid_validity, last_uid FROM mailboxes WHERE id = $1::uuid";
const READ_JUNK: &str = "SELECT junk_uid_validity, junk_last_uid FROM mailboxes WHERE id = $1::uuid";
const SET_INBOX: &str = "UPDATE mailboxes SET uid_validity = $2, last_uid = $3 WHERE id = $1::uuid";
const SET_JUNK: &str = "UPDATE mailboxes SET junk_uid_validity = $2, junk_last_uid = $3 WHERE id = $1::uuid";
const INSERT: &str =
    "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, reject_reason, raw_sha256, size_bytes)
     VALUES ($1::uuid, $2, $3, $4, $5, $6, $7, $8) ON CONFLICT DO NOTHING";

const COPY: &str = "INSERT INTO inbound_copies (mailbox_id, folder, uid_validity, uid, inbound_id)
     SELECT $1::uuid, $2, $3, $4, i.id FROM inbound_emails i
      WHERE i.raw_sha256 = $5 AND i.mailbox_id = $1::uuid
        AND NOT EXISTS (SELECT 1 FROM inbound_emails k WHERE k.mailbox_id = $1::uuid AND k.folder = $2
                          AND k.uid_validity = $3 AND k.uid = $4)
     ON CONFLICT DO NOTHING";

// Un brut purgé (effacement, rétention) que la relève vient de réécrire sur le disque en relisant la boîte : la tâche
// `effacement` le supprime de nouveau. Rien si l'email est encore gardé.
const PURGED_AGAIN: &str = "INSERT INTO erasure_blobs (blob_sha256, queued_at)
     SELECT i.raw_sha256, now() FROM inbound_emails i JOIN inbound_purges p ON p.inbound_id = i.id WHERE i.raw_sha256 = $1
     ON CONFLICT DO NOTHING";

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
            Outcome::Unreadable => continue,
        };
        let added = sqlx::query(INSERT)
            .bind(id.to_string())
            .bind(folder_name(folder))
            .bind(i64::from(uid_validity.get()))
            .bind(i64::from(record.uid.get()))
            .bind(status)
            .bind(reason)
            .bind(&sha)
            .bind(i64::try_from(record.size).unwrap_or(i64::MAX))
            .execute(&mut **tx)
            .await?
            .rows_affected();
        inserted += added;
        // Brut déjà connu sous un autre UID (dossier renuméroté, copie dans l'autre dossier) : ignoré, mais inscrit comme
        // copie pour le rapprochement (P2-T10b), qui sinon le prendrait pour un email perdu.
        if let (0, Some(sha)) = (added, &sha) {
            sqlx::query(COPY)
                .bind(id.to_string())
                .bind(folder_name(folder))
                .bind(i64::from(uid_validity.get()))
                .bind(i64::from(record.uid.get()))
                .bind(sha)
                .execute(&mut **tx)
                .await?;
            sqlx::query(PURGED_AGAIN).bind(sha).execute(&mut **tx).await?;
        }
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

/// Pourquoi un email reçu n'a pas été traité : rejeté avant stockage, refusé par l'analyse, ou en échec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnprocessedIssue {
    TooLarge,
    HeadersTooLarge,
    MimeTooDeep,
    TooManyParts,
    Unparsable,
    /// Traitement en échec : rejouable (voir `docs/OPERATIONS.md`).
    Failed,
    /// Combinaison que la base ne devrait pas contenir : affichée plutôt que de faire tomber la page.
    Unknown,
}

/// Un email non traité, sans aucune donnée personnelle : ni expéditeur, ni sujet, ni empreinte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unprocessed {
    /// 8 derniers caractères de l'identifiant du registre (la tête d'un UUID v7 est l'horodatage, la fin est aléatoire),
    /// pour que l'exploitation retrouve la ligne.
    pub id_tail: String,
    /// `AAAA-MM-JJ HH:MI`, UTC.
    pub received_at: String,
    /// Adresse de la boîte de support (la nôtre).
    pub mailbox: String,
    pub folder: MailFolder,
    pub issue: UnprocessedIssue,
    pub size_bytes: u64,
}

const UNPROCESSED: &str =
    "SELECT right(e.id::text, 8), to_char(e.received_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'),
            m.address, e.folder, e.status, e.reject_reason, o.outcome, o.refuse_reason, e.size_bytes
     FROM inbound_emails e
     JOIN mailboxes m ON m.id = e.mailbox_id
     LEFT JOIN inbound_outcomes o ON o.inbound_id = e.id
     WHERE (e.status = 'rejected' OR o.outcome IN ('refused', 'failed'))
       AND NOT EXISTS (SELECT 1 FROM inbound_purges p WHERE p.inbound_id = e.id)
     ORDER BY e.received_at DESC, e.id DESC
     LIMIT $1";

type UnprocessedRow = (String, String, String, String, String, Option<String>, Option<String>, Option<String>, i64);

fn unprocessed_row(row: UnprocessedRow) -> Result<Unprocessed, InboundError> {
    let (id_tail, received_at, mailbox, folder, status, reject, outcome, refuse, size) = row;
    let folder = match folder.as_str() {
        "inbox" => MailFolder::Inbox,
        "junk" => MailFolder::Junk,
        _ => return Err(InboundError::Corrupt),
    };
    let issue = match (status.as_str(), reject.as_deref(), outcome.as_deref(), refuse.as_deref()) {
        ("rejected", Some("too_large"), _, _) => UnprocessedIssue::TooLarge,
        ("rejected", Some("headers_too_large"), _, _) => UnprocessedIssue::HeadersTooLarge,
        (_, _, Some("refused"), Some("mime_too_deep")) => UnprocessedIssue::MimeTooDeep,
        (_, _, Some("refused"), Some("too_many_parts")) => UnprocessedIssue::TooManyParts,
        (_, _, Some("refused"), Some("unparsable")) => UnprocessedIssue::Unparsable,
        (_, _, Some("failed"), _) => UnprocessedIssue::Failed,
        // Page de diagnostic : une combinaison imprévue s'affiche « inconnue », elle ne fait jamais tomber la page.
        _ => UnprocessedIssue::Unknown,
    };
    let size_bytes = u64::try_from(size).map_err(|_| InboundError::Corrupt)?;
    Ok(Unprocessed { id_tail, received_at, mailbox, folder, issue, size_bytes })
}

/// Emails reçus que l'outil n'a pas pu traiter (rejetés, refusés, en échec), les plus récents d'abord, au plus `limit`
/// (borné à `UNPROCESSED_EMAILS_PAGE_MAX`). Lecture seule, réservée à `CanReception` (D23).
pub async fn unprocessed(
    pool: &PgPool,
    _reception: &CanReception,
    limit: u16,
) -> Result<Vec<Unprocessed>, InboundError> {
    let limit = i64::from(limit.min(limits::UNPROCESSED_EMAILS_PAGE_MAX));
    let rows: Vec<UnprocessedRow> = sqlx::query_as(UNPROCESSED).bind(limit).fetch_all(pool).await?;
    rows.into_iter().map(unprocessed_row).collect()
}
