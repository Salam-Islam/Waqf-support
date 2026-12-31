//! Catalogue des produits, plateformes et thèmes (P2-T33) : ajout, correction, retrait et remise, réservés à
//! `CanChangeSettings` (D17), chacun inscrit à l'audit dans la même transaction. Une entrée ne se supprime jamais.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditError, AuditTarget};
use domain::authz::CanChangeSettings;
use domain::catalogue::{CatalogueCode, CatalogueError as Invalid, CatalogueKind, CataloguePosition, labels};
use domain::tag::TagLabels;
use domain::{CatalogueItemId, IdError, limits};
use sqlx::{Connection, PgConnection, Row};

use crate::audit::{self, AuditStoreError};

/// Clé du verrou consultatif qui sérialise les ajouts, pour que le plafond tienne.
const ADD_LOCK: i64 = 0x7773_5f63_6174; // « ws_cat » en ASCII

#[derive(Debug, thiserror::Error)]
pub enum CatalogueStoreError {
    #[error("code déjà pris")]
    CodeTaken,
    #[error("catalogue plein")]
    Full,
    #[error("page périmée")]
    Stale,
    #[error("entrée inconnue")]
    Unknown,
    /// Une valeur lue en base ne passe pas les constructeurs du domaine.
    #[error("entrée de catalogue illisible en base")]
    Corrupt(#[from] Invalid),
    #[error("identifiant illisible en base")]
    Id(#[from] IdError),
    #[error("entrée d'audit invalide")]
    AuditEntry(#[from] AuditError),
    #[error(transparent)]
    Audit(#[from] AuditStoreError),
    #[error(transparent)]
    Database(sqlx::Error),
}

impl From<sqlx::Error> for CatalogueStoreError {
    fn from(error: sqlx::Error) -> Self {
        crate::tally::note_error(&error);
        Self::Database(error)
    }
}

/// Une entrée du catalogue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogueItem {
    pub id: CatalogueItemId,
    pub kind: CatalogueKind,
    pub code: CatalogueCode,
    pub labels: TagLabels,
    pub position: CataloguePosition,
    pub retired: bool,
    pub version: i64,
}

fn entry(admin: &CanChangeSettings, action: &'static str, id: CatalogueItemId) -> Result<AuditEntry, AuditError> {
    Ok(AuditEntry {
        actor: AuditActor::Agent(admin.agent()),
        action: AuditCode::from_static(action)?,
        target: Some(AuditTarget::new("catalogue_item", id.as_uuid())?),
        ip_hash: None,
        details: AuditDetails::new(),
    })
}

/// Toutes les entrées, retirées comprises, par sorte, rang puis code. Vide tant que rien n'a été ajouté.
pub async fn list(conn: &mut PgConnection) -> Result<Vec<CatalogueItem>, CatalogueStoreError> {
    let rows = sqlx::query(
        "SELECT id::text AS id, kind, slug, label_fr, label_ar, label_en, position, retired, version
         FROM catalogue_items ORDER BY kind, position, slug",
    )
    .fetch_all(conn)
    .await?;
    rows.iter()
        .map(|row| {
            let position = u16::try_from(row.try_get::<i16, _>("position")?).map_err(|_| Invalid::Position)?;
            Ok(CatalogueItem {
                id: CatalogueItemId::parse(row.try_get("id")?)?,
                kind: CatalogueKind::parse(row.try_get("kind")?)?,
                code: CatalogueCode::parse(row.try_get("slug")?)?,
                labels: labels(row.try_get("label_fr")?, row.try_get("label_ar")?, row.try_get("label_en")?)?,
                position: CataloguePosition::new(position)?,
                retired: row.try_get("retired")?,
                version: row.try_get("version")?,
            })
        })
        .collect()
}

fn smallint(position: CataloguePosition) -> i16 {
    i16::try_from(position.get()).unwrap_or(i16::MAX)
}

/// Ajoute une entrée (`catalogue.added`). Au plus `limits::CATALOGUE_ITEMS_MAX` par sorte, retirées comprises.
pub async fn add(
    conn: &mut PgConnection,
    admin: &CanChangeSettings,
    kind: CatalogueKind,
    code: &CatalogueCode,
    names: &TagLabels,
    position: CataloguePosition,
) -> Result<CatalogueItemId, CatalogueStoreError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SET LOCAL lock_timeout = '2s'").execute(&mut *tx).await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(ADD_LOCK).execute(&mut *tx).await?;
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM catalogue_items WHERE kind = $1")
        .bind(kind.as_str())
        .fetch_one(&mut *tx)
        .await?;
    if usize::try_from(total).map_or(true, |total| total >= limits::CATALOGUE_ITEMS_MAX) {
        return Err(CatalogueStoreError::Full);
    }
    let id: String = sqlx::query_scalar(
        "INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (kind, slug) DO NOTHING RETURNING id::text",
    )
    .bind(kind.as_str())
    .bind(code.as_str())
    .bind(names.fr())
    .bind(names.ar())
    .bind(names.en())
    .bind(smallint(position))
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(CatalogueStoreError::CodeTaken)?;
    let id = CatalogueItemId::parse(&id)?;
    audit::append(&mut tx, &entry(admin, "catalogue.added", id)?).await?;
    tx.commit().await?;
    Ok(id)
}

/// Corrige les libellés et le rang (`catalogue.updated`) ; la sorte et le code restent. `seen` : la version lue par
/// la page ; une autre correction passée entre-temps fait refuser.
pub async fn update(
    conn: &mut PgConnection,
    admin: &CanChangeSettings,
    id: CatalogueItemId,
    names: &TagLabels,
    position: CataloguePosition,
    seen: i64,
) -> Result<(), CatalogueStoreError> {
    let mut tx = conn.begin().await?;
    let done = sqlx::query(
        "UPDATE catalogue_items SET label_fr = $2, label_ar = $3, label_en = $4, position = $5, version = version + 1
         WHERE id = $1::uuid AND version = $6",
    )
    .bind(id.as_uuid().hyphenated().to_string())
    .bind(names.fr())
    .bind(names.ar())
    .bind(names.en())
    .bind(smallint(position))
    .bind(seen)
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() == 0 {
        let known: Option<i32> = sqlx::query_scalar("SELECT 1 FROM catalogue_items WHERE id = $1::uuid")
            .bind(id.as_uuid().hyphenated().to_string())
            .fetch_optional(&mut *tx)
            .await?;
        return Err(if known.is_some() { CatalogueStoreError::Stale } else { CatalogueStoreError::Unknown });
    }
    audit::append(&mut tx, &entry(admin, "catalogue.updated", id)?).await?;
    tx.commit().await?;
    Ok(())
}

/// Retire une entrée ou la remet (`catalogue.retired`, `catalogue.restored`). Déjà dans cet état : rien, pas d'audit.
pub async fn set_retired(
    conn: &mut PgConnection,
    admin: &CanChangeSettings,
    id: CatalogueItemId,
    retired: bool,
) -> Result<(), CatalogueStoreError> {
    let mut tx = conn.begin().await?;
    let was: bool = sqlx::query_scalar("SELECT retired FROM catalogue_items WHERE id = $1::uuid FOR UPDATE")
        .bind(id.as_uuid().hyphenated().to_string())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(CatalogueStoreError::Unknown)?;
    if was == retired {
        return Ok(());
    }
    sqlx::query("UPDATE catalogue_items SET retired = $2 WHERE id = $1::uuid")
        .bind(id.as_uuid().hyphenated().to_string())
        .bind(retired)
        .execute(&mut *tx)
        .await?;
    let action = if retired { "catalogue.retired" } else { "catalogue.restored" };
    audit::append(&mut tx, &entry(admin, action, id)?).await?;
    tx.commit().await?;
    Ok(())
}
