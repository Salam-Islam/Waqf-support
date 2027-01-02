//! Fichiers joints à une réponse pas encore envoyée (P1-T7d1, SPEC F-MAIL-OUT-7) : un lot par agent et par demande,
//! privé à son auteur (la capacité `CanReply` désigne l'agent). Le contenu est rangé sous son empreinte, sous le même
//! verrou que les pièces jointes reçues (`attachments::lock`) : la purge ne peut pas le supprimer entre son rangement
//! et notre ligne, et un retrait ne le supprime que si plus rien ne l'utilise. Rôle `app_rw`.

use domain::attachment::{FileKind, FileName};
use domain::authz::CanReply;
use domain::ports::RawSha256;
use domain::{AgentId, ConversationId, MessageId, Timestamp, limits};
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
    /// Ce contenu est déjà joint (`add_once` seulement).
    Already,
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
async fn lock_batch(conn: &mut PgConnection, agent: AgentId, conversation: ConversationId) -> Result<(), RepoError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1), hashtext($2))")
        .bind(conversation.to_string())
        .bind(agent.to_string())
        .execute(conn)
        .await?;
    Ok(())
}

/// Annonce un contenu qui va être rangé : écrite avant le rangement, hors de la transaction. Si la ligne du fichier n'est
/// jamais écrite (échec, arrêt), la purge vérifiera ce contenu après le délai de grâce. Rend de quoi l'effacer
/// (`kept`) avec l'écriture de la ligne.
pub(crate) async fn announce(pool: &PgPool, sha: RawSha256, now: Timestamp) -> Result<String, RepoError> {
    let grace = now.checked_add(limits::REPLY_FILE_ORPHAN_GRACE).map_err(|_| RepoError::Corrupt)?;
    Ok(sqlx::query_scalar(
        "INSERT INTO reply_file_cleanups (blob_sha256, not_before)
         VALUES ($1, 'epoch'::timestamptz + $2 * interval '1 microsecond') RETURNING id::text",
    )
    .bind(&sha.as_bytes()[..])
    .bind(grace.as_unix_micros())
    .fetch_one(pool)
    .await?)
}

/// Le contenu annoncé a maintenant sa ligne : plus rien à vérifier.
pub(crate) async fn kept(conn: &mut PgConnection, announced: &str) -> Result<(), RepoError> {
    sqlx::query("DELETE FROM reply_file_cleanups WHERE id = $1::uuid").bind(announced).execute(conn).await?;
    Ok(())
}

/// Joint un fichier : sous les verrous de la demande, du lot puis de l'empreinte (cet ordre partout), vérifie les bornes, range le contenu (`put`),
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
    add_with(pool, cap, conversation, file, now, Twice::Allowed, put).await
}

/// Comme `add`, mais `Already` si l'agent a déjà joint ce contenu (capture d'une réponse type insérée deux fois, P1-T21f6).
pub async fn add_once<F, E>(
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
    add_with(pool, cap, conversation, file, now, Twice::Skipped, put).await
}

/// Ce qu'un ajout fait d'un contenu déjà joint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Twice {
    Allowed,
    Skipped,
}

async fn add_with<F, E>(
    pool: &PgPool,
    cap: &CanReply,
    conversation: ConversationId,
    file: NewFile<'_>,
    now: Timestamp,
    twice: Twice,
    put: F,
) -> Result<Added, E>
where
    F: AsyncFnOnce() -> Result<(), E>,
    E: From<RepoError>,
{
    let size = i64::try_from(file.size).map_err(|_| RepoError::Corrupt)?;
    let announced = announce(pool, file.sha, now).await?;
    let mut tx = pool.begin().await.map_err(RepoError::from)?;
    // La demande avant le lot : la clé étrangère de la ligne la verrouillerait de toute façon, mais après, et un échec
    // d'envoi au même moment (demande puis lot) finirait en interblocage.
    let exists: Option<i32> = sqlx::query_scalar("SELECT 1 FROM conversations WHERE id = $1::uuid FOR KEY SHARE")
        .bind(conversation.to_string())
        .fetch_optional(&mut *tx)
        .await
        .map_err(RepoError::from)?;
    if exists.is_none() {
        return Err(RepoError::NotFound.into());
    }
    lock_batch(&mut tx, cap.agent(), conversation).await?;
    if twice == Twice::Skipped && holds(&mut tx, cap, conversation, file.sha).await? {
        return Ok(Added::Already);
    }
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
    kept(&mut tx, &announced).await?;
    tx.commit().await.map_err(RepoError::from)?;
    Ok(Added::Added { id })
}

/// Ce contenu est-il déjà joint par l'agent à sa réponse sur cette demande ?
async fn holds(
    conn: &mut PgConnection,
    cap: &CanReply,
    conversation: ConversationId,
    sha: RawSha256,
) -> Result<bool, RepoError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM reply_files WHERE conversation_id = $1::uuid AND agent_id = $2::uuid
                          AND message_id IS NULL AND blob_sha256 = $3)",
    )
    .bind(conversation.to_string())
    .bind(cap.agent().to_string())
    .bind(&sha.as_bytes()[..])
    .fetch_one(conn)
    .await?)
}

/// Les fichiers que l'agent a joints à sa réponse sur cette demande, dans l'ordre d'ajout : au plus
/// `REPLY_FILES_MAX + 1`, pour dire qu'il y en a trop (fichiers rendus par une annulation pendant un nouvel ajout).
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
    .bind(i64::try_from(limits::REPLY_FILES_MAX + 1).map_err(|_| RepoError::Corrupt)?)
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
    lock_batch(&mut tx, cap.agent(), conversation).await?;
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
    if !needed(&mut tx, sha).await? {
        delete(sha).await?;
    }
    tx.commit().await.map_err(RepoError::from)?;
    Ok(Removed::Removed)
}

/// Le contenu sert-il encore : fichier joint (brouillon ou envoyé, non purgé), pièce reçue non purgée ou sa copie, copie
/// brute non purgée d'un email. À appeler sous le verrou de l'empreinte.
async fn needed(conn: &mut PgConnection, sha: RawSha256) -> Result<bool, RepoError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM reply_files WHERE blob_sha256 = $1 AND purged_at IS NULL) OR raw_in_use($1)
             OR EXISTS (SELECT 1 FROM attachments WHERE (blob_sha256 = $1 OR rendered_sha256 = $1) AND purged_at IS NULL)",
    )
    .bind(&sha.as_bytes()[..])
    .fetch_one(conn)
    .await?)
}

/// À la mise en file d'une réponse (P1-T7d2), dans sa transaction : les fichiers que l'auteur a joints sur cette demande
/// partent avec le message `message`. Sous le verrou du lot, le lot trouvé doit être exactement `seen`, celui que
/// l'agent a vu (`FilesChanged` sinon : ajout dans un autre onglet, retrait, purge) et tenir dans les bornes
/// (`FilesTooLarge` : fichiers rendus par une annulation pendant que l'agent en joignait d'autres).
pub(crate) async fn attach(
    conn: &mut PgConnection,
    author: AgentId,
    conversation: ConversationId,
    message: MessageId,
    seen: &[String],
) -> Result<(), RepoError> {
    lock_batch(conn, author, conversation).await?;
    let found: Vec<(String, i64)> = sqlx::query_as(
        "SELECT id::text, size_bytes FROM reply_files
          WHERE conversation_id = $1::uuid AND agent_id = $2::uuid AND message_id IS NULL",
    )
    .bind(conversation.to_string())
    .bind(author.to_string())
    .fetch_all(&mut *conn)
    .await?;
    // Les bornes d'abord : au-delà, la page ne montre pas tout le lot, et la comparaison refuserait en boucle.
    let total = found.iter().map(|(_, size)| *size).sum::<i64>();
    let max_total = i64::try_from(limits::REPLY_FILES_TOTAL_MAX_BYTES).map_err(|_| RepoError::Corrupt)?;
    if found.len() > limits::REPLY_FILES_MAX || total > max_total {
        return Err(RepoError::FilesTooLarge);
    }
    let mut ids: Vec<&str> = found.iter().map(|(id, _)| id.as_str()).collect();
    let mut seen: Vec<&str> = seen.iter().map(String::as_str).collect();
    ids.sort_unstable();
    seen.sort_unstable();
    seen.dedup();
    if ids != seen {
        return Err(RepoError::FilesChanged);
    }
    sqlx::query(
        "UPDATE reply_files SET message_id = $3::uuid
          WHERE conversation_id = $1::uuid AND agent_id = $2::uuid AND message_id IS NULL",
    )
    .bind(conversation.to_string())
    .bind(author.to_string())
    .bind(message.to_string())
    .execute(conn)
    .await?;
    Ok(())
}

/// Rend au brouillon de son auteur les fichiers du message `message` (annulation, échec définitif ; P1-T7d2), sous le
/// verrou du lot, dans la transaction de l'appelant. Rendus à `now` : le délai de conservation d'un brouillon repart.
pub(crate) async fn release(conn: &mut PgConnection, message: &str, now: Timestamp) -> Result<(), RepoError> {
    let owner: Option<(String, String)> = sqlx::query_as(
        "SELECT author_agent_id::text, conversation_id::text FROM messages
          WHERE id = $1::uuid AND author_agent_id IS NOT NULL",
    )
    .bind(message)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((author, conversation)) = owner else { return Ok(()) };
    let author = AgentId::parse(&author).map_err(|_| RepoError::Corrupt)?;
    let conversation = ConversationId::parse(&conversation).map_err(|_| RepoError::Corrupt)?;
    lock_batch(conn, author, conversation).await?;
    sqlx::query(
        "UPDATE reply_files SET message_id = NULL, created_at = 'epoch'::timestamptz + $2 * interval '1 microsecond'
          WHERE message_id = $1::uuid",
    )
    .bind(message)
    .bind(now.as_unix_micros())
    .execute(conn)
    .await?;
    Ok(())
}

/// Un contenu à vérifier (table `reply_file_cleanups`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cleanup {
    pub id: String,
    pub sha: RawSha256,
}

/// Efface au plus `ATTACHMENT_PURGE_BATCH_MAX` fichiers jamais envoyés, ajoutés il y a plus de
/// `REPLY_FILE_DRAFT_RETENTION` ; leur contenu devient à vérifier (déclencheur de 0061). Rend leur nombre.
pub async fn expire_drafts(pool: &PgPool, now: Timestamp) -> Result<u64, RepoError> {
    let before = now.checked_sub(limits::REPLY_FILE_DRAFT_RETENTION).map_err(|_| RepoError::Corrupt)?;
    let done = sqlx::query(
        // Condition répétée dehors : un fichier rattaché pendant le passage (la ligne est relue après le verrou de
        // `attach`) n'est plus un brouillon et reste.
        "DELETE FROM reply_files
          WHERE message_id IS NULL AND created_at < 'epoch'::timestamptz + $1 * interval '1 microsecond'
            AND id IN (SELECT id FROM reply_files
                        WHERE message_id IS NULL AND created_at < 'epoch'::timestamptz + $1 * interval '1 microsecond'
                        ORDER BY created_at, id LIMIT $2)",
    )
    .bind(before.as_unix_micros())
    .bind(i64::from(limits::ATTACHMENT_PURGE_BATCH_MAX))
    .execute(pool)
    .await?;
    Ok(done.rows_affected())
}

/// Les contenus à vérifier à `now`, au plus `ATTACHMENT_PURGE_BATCH_MAX`, les plus anciens d'abord.
pub async fn due_cleanups(pool: &PgPool, now: Timestamp) -> Result<Vec<Cleanup>, RepoError> {
    let rows: Vec<(String, Vec<u8>)> = sqlx::query_as(
        "SELECT id::text, blob_sha256 FROM reply_file_cleanups
          WHERE not_before <= 'epoch'::timestamptz + $1 * interval '1 microsecond'
          ORDER BY not_before, id LIMIT $2",
    )
    .bind(now.as_unix_micros())
    .bind(i64::from(limits::ATTACHMENT_PURGE_BATCH_MAX))
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(|(id, sha)| Ok(Cleanup { id, sha: sha_of(sha)? })).collect()
}

/// Vérifie un contenu sous le verrou de son empreinte : supprimé du stockage (`delete`) s'il ne sert plus à rien, puis
/// la vérification est effacée. `delete` échoue ⇒ rien n'est effacé, la vérification sera refaite.
pub async fn clean_one<F, E>(pool: &PgPool, cleanup: &Cleanup, delete: F) -> Result<(), E>
where
    F: AsyncFnOnce(RawSha256) -> Result<(), E>,
    E: From<RepoError>,
{
    let mut tx = pool.begin().await.map_err(RepoError::from)?;
    lock(&mut tx, cleanup.sha.as_bytes()).await?;
    if !needed(&mut tx, cleanup.sha).await? {
        delete(cleanup.sha).await?;
    }
    sqlx::query("DELETE FROM reply_file_cleanups WHERE id = $1::uuid")
        .bind(&cleanup.id)
        .execute(&mut *tx)
        .await
        .map_err(RepoError::from)?;
    tx.commit().await.map_err(RepoError::from)?;
    Ok(())
}
