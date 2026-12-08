//! Pièces jointes des emails reçus (P1-T7a, EMAIL §2 étape 8). `insert` s'exécute dans la transaction de
//! `commit_inbound` ; le contenu est déjà rangé dans le stockage des blobs. La purge (`due`, `needed`, `mark_purged`)
//! garde la ligne (nom, taille) et ne concerne jamais la copie brute de l'email. Rôle `app_rw`.

use domain::attachment::{FileKind, FileName};
use domain::limits;
use domain::ports::RawSha256;
use domain::timestamp::Timestamp;
use sqlx::{PgConnection, PgPool};

use crate::conversation::RepoError;

/// Une pièce jointe dont le contenu est rangé.
#[derive(Debug, Clone)]
pub struct StoredFile {
    pub name: FileName,
    pub kind: FileKind,
    /// Type annoncé par l'expéditeur : gardé pour mémoire, jamais servi.
    pub declared_mime: String,
    pub size: usize,
    pub sha: RawSha256,
}

/// Une pièce jointe dont la garde est finie.
#[derive(Debug, Clone)]
pub struct Expired {
    pub id: String,
    pub sha: RawSha256,
}

pub(crate) async fn insert(
    tx: &mut PgConnection,
    message: &str,
    files: &[StoredFile],
    received: Timestamp,
) -> Result<(), RepoError> {
    let expires = received.checked_add(limits::ATTACHMENT_RETENTION).map_err(|_| RepoError::Corrupt)?;
    for file in files.iter().take(limits::MAX_MIME_PARTS) {
        let size = i64::try_from(file.size).map_err(|_| RepoError::Corrupt)?;
        // Un format hors de la liste fermée n'ira jamais à l'écran : refusé d'emblée (quarantaine).
        let scan = if file.kind == FileKind::Other { "rejected" } else { "pending" };
        sqlx::query(
            "INSERT INTO attachments (message_id, blob_sha256, filename, declared_mime, sniffed_mime, size_bytes, scan,
                                      expires_at)
             VALUES ($1::uuid, $2, $3, $4, $5, $6, $7::scan_status, 'epoch'::timestamptz + $8 * interval '1 microsecond')",
        )
        .bind(message)
        .bind(&file.sha.as_bytes()[..])
        .bind(file.name.as_str())
        .bind(file.declared_mime.chars().take(255).collect::<String>())
        .bind(file.kind.mime())
        .bind(size)
        .bind(scan)
        .bind(expires.as_unix_micros())
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

/// Les plus anciennes pièces jointes expirées à `now` et pas encore purgées, au plus `limit`.
pub async fn due(pool: &PgPool, now: Timestamp, limit: u16) -> Result<Vec<Expired>, RepoError> {
    let rows: Vec<(String, Vec<u8>)> = sqlx::query_as(
        "SELECT id::text, blob_sha256 FROM attachments
         WHERE purged_at IS NULL AND expires_at <= 'epoch'::timestamptz + $1 * interval '1 microsecond'
         ORDER BY expires_at, id LIMIT $2",
    )
    .bind(now.as_unix_micros())
    .bind(i64::from(limit))
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|(id, sha)| {
            Ok(Expired { id, sha: RawSha256::from_bytes(sha.try_into().map_err(|_| RepoError::Corrupt)?) })
        })
        .collect()
}

/// Le contenu de `file` doit-il rester sur le disque ? Oui si une autre pièce non expirée le référence, ou si c'est
/// la copie brute d'un email (jamais supprimée ici).
pub async fn needed(pool: &PgPool, file: &Expired, now: Timestamp) -> Result<bool, RepoError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM attachments WHERE blob_sha256 = $1 AND id <> $2::uuid AND purged_at IS NULL
                        AND expires_at > 'epoch'::timestamptz + $3 * interval '1 microsecond')
             OR EXISTS (SELECT 1 FROM messages WHERE raw_blob_sha256 = $1)
             OR EXISTS (SELECT 1 FROM inbound_emails WHERE raw_sha256 = $1)",
    )
    .bind(&file.sha.as_bytes()[..])
    .bind(&file.id)
    .bind(now.as_unix_micros())
    .fetch_one(pool)
    .await?)
}

pub async fn mark_purged(pool: &PgPool, file: &Expired, now: Timestamp) -> Result<(), RepoError> {
    sqlx::query(
        "UPDATE attachments SET purged_at = 'epoch'::timestamptz + $2 * interval '1 microsecond'
         WHERE id = $1::uuid AND purged_at IS NULL",
    )
    .bind(&file.id)
    .bind(now.as_unix_micros())
    .execute(pool)
    .await?;
    Ok(())
}
