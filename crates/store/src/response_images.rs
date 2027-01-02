//! Captures d'écran d'une réponse type (P1-T21f6, SPEC F-MACRO-7, migration 0218). Une capture envoyée passe par la file des
//! images (`store::article_images`) : le service `render` en fait une copie PNG sans métadonnées, l'original est effacé.
//! Prête, elle s'attache à la réponse ; insérer la réponse dans une demande joint cette copie (`store::reply_files`).

use domain::article_image::{ArticleImageFile, Refusal};
use domain::attachment::{FileKind, FileName};
use domain::audit::AuditValue;
use domain::{ArticleImageId, ResponseId, Timestamp, limits};
use sqlx::{Connection, PgConnection};

use crate::article_images;
use crate::articles::ArticlesError;
use crate::audit;
use crate::responses::{Editor, ResponseState, ResponsesError, entry_with, lock};

/// Une capture attachée : son nom de fichier (déjà nettoyé, toujours en `.png`) et son poids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseImage {
    pub id: ArticleImageId,
    pub name: String,
    pub size: u64,
}

/// Où en est une capture envoyée, pour qui l'a envoyée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sent {
    Pending,
    Ready,
    Refused(Refusal),
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ImagesError {
    #[error(transparent)]
    Response(#[from] ResponsesError),
    #[error(transparent)]
    Library(#[from] ArticlesError),
    /// Déjà `RESPONSE_IMAGES_MAX` captures sur cette réponse.
    #[error("trop de captures")]
    TooMany,
    /// Les captures de la réponse ne tiendraient plus dans un email.
    #[error("captures trop lourdes")]
    TooHeavy,
    /// Envoi inconnu, d'une autre personne, ou dont la copie n'est pas prête.
    #[error("capture pas prête")]
    NotReady,
}

impl From<sqlx::Error> for ImagesError {
    fn from(error: sqlx::Error) -> Self {
        Self::Response(error.into())
    }
}

/// Verrouille la réponse que `editor` peut modifier ; `Archived` si elle est archivée.
async fn open(tx: &mut PgConnection, editor: Editor<'_>, response: ResponseId) -> Result<(), ResponsesError> {
    if lock(tx, editor, response).await? == ResponseState::Archived { Err(ResponsesError::Archived) } else { Ok(()) }
}

/// Nombre et poids des captures de la réponse, sous son verrou.
async fn held(tx: &mut PgConnection, response: ResponseId) -> Result<(usize, u64), ImagesError> {
    let images = list(tx, response).await?;
    Ok((images.len(), images.iter().map(|image| image.size).sum()))
}

/// Range une capture envoyée par qui peut modifier la réponse ; sa copie suit en tâche de fond. Elle n'est pas encore
/// attachée : sans `attach`, la file l'efface comme une image que rien ne cite.
pub async fn add(
    conn: &mut PgConnection,
    editor: Editor<'_>,
    response: ResponseId,
    file: &ArticleImageFile,
    now: Timestamp,
) -> Result<ArticleImageId, ImagesError> {
    let mut tx = conn.begin().await?;
    open(&mut tx, editor, response).await?;
    if held(&mut tx, response).await?.0 >= limits::RESPONSE_IMAGES_MAX {
        return Err(ImagesError::TooMany);
    }
    let id = article_images::add_by(&mut tx, editor.agent(), file, now).await?;
    tx.commit().await?;
    Ok(id)
}

/// `None` : image inconnue, effacée ou envoyée par une autre personne.
pub async fn sent(
    conn: &mut PgConnection,
    editor: Editor<'_>,
    id: ArticleImageId,
) -> Result<Option<Sent>, ResponsesError> {
    let row: Option<(bool, Option<String>)> = sqlx::query_as(
        "SELECT png IS NOT NULL, refusal::text FROM article_images WHERE id = $1::uuid AND author_id = $2::uuid",
    )
    .bind(id.as_uuid().to_string())
    .bind(editor.agent().as_uuid().to_string())
    .fetch_optional(conn)
    .await?;
    Ok(match row {
        None => None,
        Some((_, Some(refusal))) => Some(Sent::Refused(Refusal::parse(&refusal).ok_or(ResponsesError::Corrupt)?)),
        Some((true, None)) => Some(Sent::Ready),
        Some((false, None)) => Some(Sent::Pending),
    })
}

/// Attache à la réponse une capture prête que l'auteur a envoyée (`response.image_added`). Déjà attachée : rien ne change.
pub async fn attach(
    conn: &mut PgConnection,
    editor: Editor<'_>,
    response: ResponseId,
    id: ArticleImageId,
    name: &str,
) -> Result<(), ImagesError> {
    let mut tx = conn.begin().await?;
    open(&mut tx, editor, response).await?;
    if sent(&mut tx, editor, id).await? != Some(Sent::Ready) {
        return Err(ImagesError::NotReady);
    }
    let images = list(&mut tx, response).await?;
    if images.iter().any(|image| image.id == id) {
        return Ok(());
    }
    if images.len() >= limits::RESPONSE_IMAGES_MAX {
        return Err(ImagesError::TooMany);
    }
    sqlx::query("INSERT INTO response_images (response_id, image_id, filename) VALUES ($1::uuid, $2::uuid, $3)")
        .bind(response.as_uuid().to_string())
        .bind(id.as_uuid().to_string())
        .bind(FileName::clean(Some(stem(name)), FileKind::Png).as_str())
        .execute(&mut *tx)
        .await?;
    // Une réponse doit toujours pouvoir partir avec toutes ses captures.
    if usize::try_from(held(&mut tx, response).await?.1).map_or(true, |all| all > limits::REPLY_FILES_TOTAL_MAX_BYTES) {
        return Err(ImagesError::TooHeavy);
    }
    record(&mut tx, editor, "response.image_added", response).await?;
    tx.commit().await?;
    Ok(())
}

/// Le nom sans l'extension de l'image d'origine : la copie est un PNG, et `photo.jpg.png` inquiéterait qui le reçoit.
fn stem(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((stem, kind)) if ["jpg", "jpeg", "gif", "webp"].contains(&kind.to_lowercase().as_str()) => stem,
        _ => name,
    }
}

/// Retire une capture (`response.image_removed`) ; rien si elle n'y est plus. Les emails déjà préparés gardent la leur.
pub async fn detach(
    conn: &mut PgConnection,
    editor: Editor<'_>,
    response: ResponseId,
    id: ArticleImageId,
) -> Result<(), ResponsesError> {
    let mut tx = conn.begin().await?;
    open(&mut tx, editor, response).await?;
    let gone = sqlx::query("DELETE FROM response_images WHERE response_id = $1::uuid AND image_id = $2::uuid")
        .bind(response.as_uuid().to_string())
        .bind(id.as_uuid().to_string())
        .execute(&mut *tx)
        .await?;
    if gone.rows_affected() > 0 {
        record(&mut tx, editor, "response.image_removed", response).await?;
        tx.commit().await?;
    }
    Ok(())
}

/// Au journal : le nombre de captures après le geste, jamais un nom de fichier.
async fn record(
    tx: &mut PgConnection,
    editor: Editor<'_>,
    action: &'static str,
    response: ResponseId,
) -> Result<(), ResponsesError> {
    let count = list(tx, response).await?.len();
    let count = AuditValue::Int(i64::try_from(count).unwrap_or(i64::MAX));
    audit::append(tx, &entry_with(editor, action, response, &[("images", count)])?).await?;
    Ok(())
}

/// Les captures de la réponse, dans l'ordre d'envoi (identifiants UUIDv7).
pub async fn list(conn: &mut PgConnection, response: ResponseId) -> Result<Vec<ResponseImage>, ResponsesError> {
    let rows: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT i.id::text, r.filename, octet_length(i.png)::bigint
         FROM response_images r JOIN article_images i ON i.id = r.image_id
         WHERE r.response_id = $1::uuid AND i.png IS NOT NULL ORDER BY i.id",
    )
    .bind(response.as_uuid().to_string())
    .fetch_all(conn)
    .await?;
    rows.into_iter()
        .map(|(id, name, size)| {
            let size = u64::try_from(size).map_err(|_| ResponsesError::Corrupt)?;
            Ok(ResponseImage { id: ArticleImageId::parse(&id)?, name, size })
        })
        .collect()
}

/// Nom et copie PNG d'une capture de cette réponse ; `None` si elle n'y est pas.
pub async fn read(
    conn: &mut PgConnection,
    response: ResponseId,
    id: ArticleImageId,
) -> Result<Option<(String, Vec<u8>)>, ResponsesError> {
    Ok(sqlx::query_as(
        "SELECT r.filename, i.png FROM response_images r JOIN article_images i ON i.id = r.image_id
         WHERE r.response_id = $1::uuid AND r.image_id = $2::uuid AND i.png IS NOT NULL",
    )
    .bind(response.as_uuid().to_string())
    .bind(id.as_uuid().to_string())
    .fetch_optional(conn)
    .await?)
}
