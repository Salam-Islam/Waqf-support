//! Fichiers joints à une réponse pas encore envoyée (P1-T7d1, SPEC F-MAIL-OUT-7) : un lot par agent et par demande,
//! privé à son auteur (la capacité `CanReply` désigne l'agent). Le contenu est rangé sous son empreinte, sous le même
//! verrou que les pièces jointes reçues (`attachments::lock`) : la purge ne peut pas le supprimer entre son rangement
//! et notre ligne, et un retrait ne le supprime que si plus rien ne l'utilise. Rôle `app_rw`.

use domain::attachment::{FileKind, FileName};
use domain::authz::CanReply;
use domain::ports::RawSha256;
use domain::{ConversationId, Timestamp, limits};
use sqlx::{PgConnection, PgPool};

use crate::attachments::{lock, sha_of};
use crate::conversation::RepoError;

/// Un fichier à joindre : contenu déjà lu, type vérifié (`domain::attachment::outgoing_kind`), nom nettoyé.
#[derive(Debug, Clone)]
pub struct NewFile<'a> {
    pub sha: RawSha256,
    pub name: &'a FileName,
    pub kind: FileKind,
    pub size: u64,
}

/// Issue d'un ajout. Les refus ne rangent rien.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Added {
    Added {
        id: String,
    },
    /// Déjà `REPLY_FILES_MAX` fichiers joints.
    TooMany,
    /// Le total dépasserait `REPLY_FILES_TOTAL_MAX_BYTES`.
    TooLarge,
}

/// Issue d'un retrait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removed {
    Removed,
    /// Pas de tel fichier de cet agent sur cette demande (ou déjà parti avec la réponse).
    Missing,
}

/// Un fichier joint, tel que la liste sous le champ le montre. Le nom est celui rangé (déjà nettoyé).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyFile {
    pub id: String,
    pub name: String,
    pub size: u64,
}

/// Forme textuelle d'un UUID (8-4-4-4-12 chiffres hexadécimaux) : un identifiant venu de l'URL qui ne l'a pas est
/// introuvable, sans requête qui échouerait sur la conversion.
fn is_uuid(id: &str) -> bool {
    id.len() == 36
        && id.char_indices().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == '-' } else { c.is_ascii_hexdigit() })
}

/// Verrou du lot de l'agent sur la demande (deux clés de 32 bits : espace distinct du verrou des empreintes).
async fn lock_batch(conn: &mut PgConnection, cap: &CanReply, conversation: ConversationId) -> Result<(), RepoError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1), hashtext($2))")
        .bind(conversation.to_string())
        .bind(cap.agent().to_string())
        .execute(conn)
        .await?;
    Ok(())
}

/// Joint un fichier : sous le verrou du lot puis celui de l'empreinte, vérifie les bornes, range le contenu (`put`),
/// puis écrit la ligne. `NotFound` si la demande n'existe pas ; `put` échoue ⇒ rien n'est écrit.
pub async fn add<F, E>(
    pool: &PgPool,
    cap: &CanReply,
    conversation: ConversationId,
    file: NewFile<'_>,
    now: Timestamp,
    put: F,
) -> Result<Added, E>
where
    F: AsyncFnOnce() -> Result<(), E>,
    E: From<RepoError>,
{
    let size = i64::try_from(file.size).map_err(|_| RepoError::Corrupt)?;
    let mut tx = pool.begin().await.map_err(RepoError::from)?;
    let exists: Option<i32> = sqlx::query_scalar("SELECT 1 FROM conversations WHERE id = $1::uuid")
        .bind(conversation.to_string())
        .fetch_optional(&mut *tx)
        .await
        .map_err(RepoError::from)?;
    if exists.is_none() {
        return Err(RepoError::NotFound.into());
    }
    lock_batch(&mut tx, cap, conversation).await?;
    let (count, total): (i64, i64) = sqlx::query_as(
        "SELECT count(*), coalesce(sum(size_bytes), 0)::bigint FROM reply_files
          WHERE conversation_id = $1::uuid AND agent_id = $2::uuid AND message_id IS NULL",
    )
    .bind(conversation.to_string())
    .bind(cap.agent().to_string())
    .fetch_one(&mut *tx)
    .await
    .map_err(RepoError::from)?;
    let max_count = i64::try_from(limits::REPLY_FILES_MAX).map_err(|_| RepoError::Corrupt)?;
    let max_total = i64::try_from(limits::REPLY_FILES_TOTAL_MAX_BYTES).map_err(|_| RepoError::Corrupt)?;
    if count >= max_count {
        return Ok(Added::TooMany);
    }
    if total.saturating_add(size) > max_total {
        return Ok(Added::TooLarge);
    }
    lock(&mut tx, file.sha.as_bytes()).await?;
    put().await?;
    let id: String = sqlx::query_scalar(
        "INSERT INTO reply_files (conversation_id, agent_id, blob_sha256, filename, sniffed_mime, size_bytes, created_at)
         VALUES ($1::uuid, $2::uuid, $3, $4, $5, $6, 'epoch'::timestamptz + $7 * interval '1 microsecond')
         RETURNING id::text",
    )
    .bind(conversation.to_string())
    .bind(cap.agent().to_string())
    .bind(&file.sha.as_bytes()[..])
    .bind(file.name.as_str())
    .bind(file.kind.mime())
    .bind(size)
    .bind(now.as_unix_micros())
    .fetch_one(&mut *tx)
    .await
    .map_err(RepoError::from)?;
    tx.commit().await.map_err(RepoError::from)?;
    Ok(Added::Added { id })
}

/// Les fichiers que l'agent a joints à sa réponse sur cette demande, dans l'ordre d'ajout.
pub async fn list(
    conn: &mut PgConnection,
    cap: &CanReply,
    conversation: ConversationId,
) -> Result<Vec<ReplyFile>, RepoError> {
    let rows: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT id::text, filename, size_bytes FROM reply_files
          WHERE conversation_id = $1::uuid AND agent_id = $2::uuid AND message_id IS NULL
          ORDER BY created_at, id LIMIT $3",
    )
    .bind(conversation.to_string())
    .bind(cap.agent().to_string())
    .bind(i64::try_from(limits::REPLY_FILES_MAX).map_err(|_| RepoError::Corrupt)?)
    .fetch_all(conn)
    .await?;
    rows.into_iter()
        .map(|(id, name, size)| Ok(ReplyFile { id, name, size: u64::try_from(size).map_err(|_| RepoError::Corrupt)? }))
        .collect()
}

/// Retire un fichier de l'agent. Le retrait de la ligne est validé d'abord ; puis, sous le verrou de l'empreinte, le
/// contenu est supprimé (`delete`) s'il ne sert plus à rien d'autre. Un échec entre les deux laisse au pire un contenu
/// orphelin, jamais une ligne dont le contenu a disparu. `delete` échoue ⇒ l'erreur est rendue, la ligne reste retirée.
pub async fn remove<F, E>(
    pool: &PgPool,
    cap: &CanReply,
    conversation: ConversationId,
    id: &str,
    delete: F,
) -> Result<Removed, E>
where
    F: AsyncFnOnce(RawSha256) -> Result<(), E>,
    E: From<RepoError>,
{
    if !is_uuid(id) {
        return Ok(Removed::Missing);
    }
    let mut tx = pool.begin().await.map_err(RepoError::from)?;
    lock_batch(&mut tx, cap, conversation).await?;
    let sha: Option<Vec<u8>> = sqlx::query_scalar(
        "DELETE FROM reply_files
          WHERE id = $1::uuid AND conversation_id = $2::uuid AND agent_id = $3::uuid AND message_id IS NULL
         RETURNING blob_sha256",
    )
    .bind(id)
    .bind(conversation.to_string())
    .bind(cap.agent().to_string())
    .fetch_optional(&mut *tx)
    .await
    .map_err(RepoError::from)?;
    let Some(sha) = sha.map(sha_of).transpose()? else { return Ok(Removed::Missing) };
    tx.commit().await.map_err(RepoError::from)?;
    let mut tx = pool.begin().await.map_err(RepoError::from)?;
    lock(&mut tx, sha.as_bytes()).await?;
    let needed: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM reply_files WHERE blob_sha256 = $1)
             OR EXISTS (SELECT 1 FROM attachments WHERE (blob_sha256 = $1 OR rendered_sha256 = $1) AND purged_at IS NULL)
             OR EXISTS (SELECT 1 FROM messages WHERE raw_blob_sha256 = $1)
             OR EXISTS (SELECT 1 FROM inbound_emails WHERE raw_sha256 = $1)",
    )
    .bind(&sha.as_bytes()[..])
    .fetch_one(&mut *tx)
    .await
    .map_err(RepoError::from)?;
    if !needed {
        delete(sha).await?;
    }
    tx.commit().await.map_err(RepoError::from)?;
    Ok(Removed::Removed)
}
