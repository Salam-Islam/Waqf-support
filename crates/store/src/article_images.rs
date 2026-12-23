//! Images du centre d'aide (P4-T1e, SPEC F-KB-1), en base (migration 0107). Une image envoyée attend sa copie PNG
//! (service `render`, tâche P4-T1e2) ; l'original est alors effacé et seule la copie est servie. Le public ne reçoit que les
//! images d'une version en ligne ; publier lie les images citées à la version, et la base refuse ensuite de les effacer.

use domain::article::{ArticleBody, ArticleVersion};
use domain::article_image::{ArticleImageFile, Refusal, cited};
use domain::audit::{AuditTarget, AuditValue};
use domain::authz::CanEditHelpCenter;
use domain::{ArticleId, ArticleImageId, Timestamp, limits};
use sqlx::{Connection, PgConnection};

use crate::articles::{ArticlesError, record, room};

/// Où en est une image, pour son auteur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageState {
    Pending,
    Ready { width: u32, height: u32 },
    Refused(Refusal),
}

/// Range une image envoyée (`article_image.added`) ; sa copie suit en tâche de fond. `TooMany` : la place manque.
pub async fn add(
    conn: &mut PgConnection,
    editor: &CanEditHelpCenter,
    file: &ArticleImageFile,
    now: Timestamp,
) -> Result<ArticleImageId, ArticlesError> {
    let mut tx = conn.begin().await?;
    room(&mut tx, "SELECT count(*) FROM article_images", limits::ARTICLE_IMAGES_STORED_MAX).await?;
    // Une image en attente compte pour sa plus grande copie possible : la copie ne fera jamais dépasser la borne.
    let fits: bool = sqlx::query_scalar(
        "SELECT coalesce(sum(CASE WHEN state = 'pending' THEN greatest(octet_length(source), $2)
                                  ELSE coalesce(octet_length(png), 0) END), 0) + greatest($1, $2) <= $3
         FROM article_images",
    )
    .bind(i64::try_from(file.as_bytes().len()).unwrap_or(i64::MAX))
    .bind(i64::try_from(limits::ARTICLE_IMAGE_COPY_MAX_BYTES).unwrap_or(i64::MAX))
    .bind(limits::ARTICLE_IMAGES_STORED_MAX_BYTES)
    .fetch_one(&mut *tx)
    .await?;
    if !fits {
        return Err(ArticlesError::TooMany);
    }
    let id: String = sqlx::query_scalar(
        "INSERT INTO article_images (source, author_id, created_at)
         VALUES ($1, $2::uuid, 'epoch'::timestamptz + $3 * interval '1 microsecond') RETURNING id::text",
    )
    .bind(file.as_bytes())
    .bind(editor.agent().as_uuid().to_string())
    .bind(now.as_unix_micros())
    .fetch_one(&mut *tx)
    .await?;
    let id = ArticleImageId::parse(&id)?;
    let detail = ("bytes", AuditValue::Int(i64::try_from(file.as_bytes().len()).unwrap_or(i64::MAX)));
    let target = AuditTarget::new("article_image", id.as_uuid());
    record(&mut tx, editor.agent(), "article_image.added", Some(target), Some(detail)).await?;
    tx.commit().await?;
    Ok(id)
}

/// État, largeur, hauteur, raison du refus.
type StateRow = (String, Option<i32>, Option<i32>, Option<String>);

/// `None` : image inconnue ou effacée.
pub async fn state(
    conn: &mut PgConnection,
    _editor: &CanEditHelpCenter,
    id: ArticleImageId,
) -> Result<Option<ImageState>, ArticlesError> {
    let row: Option<StateRow> =
        sqlx::query_as("SELECT state::text, width, height, refusal::text FROM article_images WHERE id = $1::uuid")
            .bind(id.as_uuid().to_string())
            .fetch_optional(conn)
            .await?;
    let Some((state, width, height, refusal)) = row else { return Ok(None) };
    let side = |n: Option<i32>| n.and_then(|n| u32::try_from(n).ok()).ok_or(ArticlesError::Corrupt);
    Ok(Some(match state.as_str() {
        "pending" => ImageState::Pending,
        "ready" => ImageState::Ready { width: side(width)?, height: side(height)? },
        _ => ImageState::Refused(refusal.as_deref().and_then(Refusal::parse).ok_or(ArticlesError::Corrupt)?),
    }))
}

/// La copie PNG, pour l'aperçu d'un brouillon ; `None` tant qu'elle n'est pas prête.
pub async fn for_editor(
    conn: &mut PgConnection,
    _editor: &CanEditHelpCenter,
    id: ArticleImageId,
) -> Result<Option<Vec<u8>>, ArticlesError> {
    let png: Option<Option<Vec<u8>>> = sqlx::query_scalar("SELECT png FROM article_images WHERE id = $1::uuid")
        .bind(id.as_uuid().to_string())
        .fetch_optional(conn)
        .await?;
    Ok(png.flatten())
}

/// La copie PNG, pour le public : seulement si une version en ligne cite l'image. Dépublier l'article la cache.
pub async fn for_public(conn: &mut PgConnection, id: ArticleImageId) -> Result<Option<Vec<u8>>, ArticlesError> {
    let png: Option<Option<Vec<u8>>> = sqlx::query_scalar(
        "SELECT png FROM article_images i WHERE id = $1::uuid AND EXISTS (
           SELECT 1 FROM article_version_images v JOIN articles a ON a.id = v.article_id AND a.live_version = v.number
           WHERE v.image_id = i.id)",
    )
    .bind(id.as_uuid().to_string())
    .fetch_optional(conn)
    .await?;
    Ok(png.flatten())
}

/// Lie à une version qui vient d'être écrite les images que cite son texte ; toutes doivent être prêtes (`Image`).
pub(crate) async fn link(
    tx: &mut PgConnection,
    (id, version): (ArticleId, ArticleVersion),
    body: &str,
) -> Result<(), ArticlesError> {
    let body = ArticleBody::parse(body).map_err(|_| ArticlesError::Corrupt)?;
    let images = cited(&body).map_err(ArticlesError::Refused)?;
    let linked = sqlx::query(
        "INSERT INTO article_version_images (article_id, number, image_id)
         SELECT $1::uuid, $2, id FROM article_images WHERE id = ANY($3::text[]::uuid[]) AND state = 'ready'",
    )
    .bind(id.as_uuid().to_string())
    .bind(version.get())
    .bind(images.iter().map(|image| image.as_uuid().to_string()).collect::<Vec<_>>())
    .execute(tx)
    .await?;
    if usize::try_from(linked.rows_affected()) == Ok(images.len()) { Ok(()) } else { Err(ArticlesError::Image) }
}
