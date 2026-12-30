//! Le logo de l'organisation (P2-T35b, SPEC F-ADMIN-3). Le fichier envoyé passe par la file des images (`store::article_images`) :
//! le service `render` en fait une copie, l'original est effacé. Montrée à qui l'a envoyée, cette copie n'est gardée ici, et
//! publique, qu'une fois choisie ; celle de la file est purgée comme une image que rien ne cite.

use domain::article_image::{ArticleImageFile, Refusal};
use domain::audit::{AuditCode, AuditDetails, AuditValue};
use domain::authz::CanChangeSettings;
use domain::{ArticleImageId, Timestamp, limits};
use sqlx::{Connection, PgConnection, PgExecutor};

use super::{Live, SaveError, Saved, append_change};
use crate::article_images;
use crate::articles::ArticlesError;
use crate::conversation::RepoError;

/// Où en est un logo envoyé, pour qui l'a envoyé.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Candidate {
    Pending,
    /// La copie PNG, à montrer avant de choisir.
    Ready(Vec<u8>),
    /// `TooHeavy` aussi quand la copie dépasse `LOGO_MAX_BYTES`.
    Refused(Refusal),
}

/// Range un fichier envoyé ; sa copie suit en tâche de fond.
pub async fn add_logo(
    conn: &mut PgConnection,
    cap: &CanChangeSettings,
    file: &ArticleImageFile,
    now: Timestamp,
) -> Result<ArticleImageId, ArticlesError> {
    article_images::add_by(conn, cap.agent(), file, now).await
}

/// `None` : image inconnue, effacée ou envoyée par une autre personne (l'image d'un brouillon ne devient pas publique ainsi).
pub async fn logo_candidate(
    db: impl PgExecutor<'_>,
    cap: &CanChangeSettings,
    id: ArticleImageId,
) -> Result<Option<Candidate>, RepoError> {
    let row: Option<(Option<String>, bool, Option<Vec<u8>>)> = sqlx::query_as(
        "SELECT refusal::text, coalesce(octet_length(png) > $3, false), CASE WHEN octet_length(png) <= $3 THEN png END
         FROM article_images WHERE id = $1::uuid AND author_id = $2::uuid",
    )
    .bind(id.as_uuid().to_string())
    .bind(cap.agent().as_uuid().to_string())
    .bind(i32::try_from(limits::LOGO_MAX_BYTES).unwrap_or(i32::MAX))
    .fetch_optional(db)
    .await?;
    Ok(match row {
        None => None,
        Some((Some(refusal), ..)) => Some(Candidate::Refused(Refusal::parse(&refusal).ok_or(RepoError::Corrupt)?)),
        Some((None, true, _)) => Some(Candidate::Refused(Refusal::TooHeavy)),
        Some((None, false, Some(png))) => Some(Candidate::Ready(png)),
        Some((None, false, None)) => Some(Candidate::Pending),
    })
}

/// Il y a un logo, et la version de ce groupe.
pub async fn logo(db: impl PgExecutor<'_>) -> Result<(bool, i64), RepoError> {
    Ok(sqlx::query_as("SELECT logo IS NOT NULL, logo_version FROM service_settings").fetch_one(db).await?)
}

/// La copie en service sous cette version, pour tous ; `None` : retirée ou remplacée.
pub async fn logo_png(db: impl PgExecutor<'_>, version: i64) -> Result<Option<Vec<u8>>, RepoError> {
    let png: Option<Option<Vec<u8>>> = sqlx::query_scalar("SELECT logo FROM service_settings WHERE logo_version = $1")
        .bind(version)
        .fetch_optional(db)
        .await?;
    Ok(png.flatten())
}

/// Choisit un logo envoyé (quotidien, D17), ou le retire (`None`). Un envoi qui n'est pas prêt est tenu pour périmé.
pub async fn save_logo(
    conn: &mut PgConnection,
    cap: &CanChangeSettings,
    live: &Live,
    new: Option<ArticleImageId>,
    seen: i64,
) -> Result<Saved, SaveError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SELECT 1 FROM service_settings FOR UPDATE").execute(&mut *tx).await?;
    let (shown, version) = logo(&mut *tx).await?;
    if version != seen {
        return Err(SaveError::Stale);
    }
    let png = match new {
        None if !shown => return Ok(Saved::Unchanged),
        None => None,
        Some(id) => match logo_candidate(&mut *tx, cap, id).await? {
            Some(Candidate::Ready(png)) => Some(png),
            _ => return Err(SaveError::Stale),
        },
    };
    let shown = png.is_some();
    let version: i64 = sqlx::query_scalar(
        "UPDATE service_settings SET logo_version = logo_version + 1, logo = $1 RETURNING logo_version",
    )
    .bind(png)
    .fetch_one(&mut *tx)
    .await?;
    let mut details = AuditDetails::new();
    details.insert(AuditCode::from_static("setting")?, AuditValue::Code(AuditCode::from_static("logo")?))?;
    append_change(&mut tx, cap.agent(), details).await?;
    tx.commit().await?;
    live.publish_logo(shown, version);
    Ok(Saved::Changed)
}
