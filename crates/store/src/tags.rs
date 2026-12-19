//! Catalogue des étiquettes (P1-T11b1b, SPEC F-COLLAB-3) : création, archivage et restauration réservés à `CanManageTags` (D6),
//! chacun inscrit à l'audit dans la même transaction. Un tag ne se supprime jamais : il s'archive.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditError, AuditTarget};
use domain::authz::CanManageTags;
use domain::tag::{TagColor, TagError, TagLabels, TagSlug};
use domain::{IdError, TagId, Timestamp, limits};
use sqlx::{Connection, PgConnection};

use crate::audit::{self, AuditStoreError};

/// Attente bornée d'un verrou (création ou ligne d'un tag), comme pour la chaîne d'audit.
const LOCK_TIMEOUT: &str = "SET LOCAL lock_timeout = '2s'";

/// Plafond du catalogue dans le type des compteurs SQL.
fn catalogue_max() -> i64 {
    i64::try_from(limits::TAG_CATALOGUE_MAX).unwrap_or(i64::MAX)
}

/// Clé du verrou consultatif (transactionnel) qui sérialise les créations de tags.
const CREATE_LOCK: i64 = 0x7773_5f74_6167; // « ws_tag » en ASCII

#[derive(Debug, thiserror::Error)]
pub enum TagCatalogueError {
    #[error("slug déjà pris")]
    SlugTaken,
    #[error("catalogue plein")]
    CatalogueFull,
    #[error("tag inconnu")]
    UnknownTag,
    #[error("entrée d'audit invalide")]
    AuditEntry(#[from] AuditError),
    #[error(transparent)]
    Audit(#[from] AuditStoreError),
    /// Une valeur lue en base ne passe pas les constructeurs du domaine.
    #[error("tag illisible en base")]
    Corrupt,
    /// Seul le code SQLSTATE est gardé : le détail de PostgreSQL peut citer une valeur.
    #[error("erreur de base de données (SQLSTATE {code:?})")]
    Database { code: Option<String> },
}

impl From<sqlx::Error> for TagCatalogueError {
    fn from(error: sqlx::Error) -> Self {
        let code = error.as_database_error().and_then(|e| e.code()).map(|code| code.into_owned());
        TagCatalogueError::Database { code }
    }
}

impl From<TagError> for TagCatalogueError {
    fn from(_: TagError) -> Self {
        TagCatalogueError::Corrupt
    }
}

impl From<IdError> for TagCatalogueError {
    fn from(_: IdError) -> Self {
        TagCatalogueError::Corrupt
    }
}

/// Résultat d'un archivage ou d'une restauration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogueChange {
    Changed,
    /// Le tag était déjà dans l'état demandé : rien n'a changé, rien n'est journalisé.
    Unchanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagState {
    Active,
    Archived,
}

#[derive(Debug, Clone)]
pub struct CatalogueTag {
    pub id: TagId,
    pub slug: TagSlug,
    pub labels: TagLabels,
    pub color: TagColor,
    pub state: TagState,
}

/// Entrée d'audit d'une action sur un tag : l'admin agit, le tag est la cible, aucun détail.
fn entry(admin: &CanManageTags, action: &'static str, tag: TagId) -> Result<AuditEntry, AuditError> {
    Ok(AuditEntry {
        actor: AuditActor::Agent(admin.agent()),
        action: AuditCode::from_static(action)?,
        target: Some(AuditTarget::new("tag", tag.as_uuid())?),
        ip_hash: None,
        details: AuditDetails::new(),
    })
}

/// Ajoute un tag au catalogue (au plus `limits::TAG_CATALOGUE_MAX`, archivés compris) et l'audite (`tag.created`).
/// À appeler hors transaction (ou en READ COMMITTED) : le plafond se compte après la prise du verrou.
pub async fn create(
    conn: &mut PgConnection,
    admin: &CanManageTags,
    slug: &TagSlug,
    labels: &TagLabels,
    color: &TagColor,
    now: Timestamp,
) -> Result<TagId, TagCatalogueError> {
    let mut tx = conn.begin().await?;
    sqlx::query(LOCK_TIMEOUT).execute(&mut *tx).await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(CREATE_LOCK).execute(&mut *tx).await?;
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM tags").fetch_one(&mut *tx).await?;
    if total >= catalogue_max() {
        return Err(TagCatalogueError::CatalogueFull);
    }
    // Instant exact à la microseconde depuis un `bigint` (comme dans `invitations`).
    let id: String = sqlx::query_scalar(
        "INSERT INTO tags (slug, label, color, created_at)
         VALUES ($2, jsonb_build_object('fr', $3::text, 'ar', $4::text, 'en', $5::text), $6,
                 to_timestamp(0) + ($1 / 1000000) * interval '1 second' + ($1 % 1000000) * interval '1 microsecond')
         RETURNING id::text",
    )
    .bind(now.as_unix_micros())
    .bind(slug.as_str())
    .bind(labels.fr())
    .bind(labels.ar())
    .bind(labels.en())
    .bind(color.as_str())
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| match TagCatalogueError::from(error) {
        // Contrainte `tags_slug_key`.
        TagCatalogueError::Database { code: Some(code) } if code == "23505" => TagCatalogueError::SlugTaken,
        other => other,
    })?;
    let id = TagId::parse(&id)?;
    audit::append(&mut tx, &entry(admin, "tag.created", id)?).await?;
    tx.commit().await?;
    Ok(id)
}

/// Archive un tag : il ne s'ajoute plus, il reste sur les conversations qui l'ont (`tag.archived`).
pub async fn archive(
    conn: &mut PgConnection,
    admin: &CanManageTags,
    tag: TagId,
    now: Timestamp,
) -> Result<CatalogueChange, TagCatalogueError> {
    set_state(conn, admin, tag, TagState::Archived, now).await
}

/// Remet un tag archivé dans le catalogue actif (`tag.restored`).
pub async fn restore(
    conn: &mut PgConnection,
    admin: &CanManageTags,
    tag: TagId,
    now: Timestamp,
) -> Result<CatalogueChange, TagCatalogueError> {
    set_state(conn, admin, tag, TagState::Active, now).await
}

async fn set_state(
    conn: &mut PgConnection,
    admin: &CanManageTags,
    tag: TagId,
    wanted: TagState,
    now: Timestamp,
) -> Result<CatalogueChange, TagCatalogueError> {
    let archived = wanted == TagState::Archived;
    let mut tx = conn.begin().await?;
    sqlx::query(LOCK_TIMEOUT).execute(&mut *tx).await?;
    let current: Option<bool> =
        sqlx::query_scalar("SELECT archived_at IS NOT NULL FROM tags WHERE id = $1::uuid FOR UPDATE")
            .bind(tag.as_uuid().to_string())
            .fetch_optional(&mut *tx)
            .await?;
    match current {
        None => return Err(TagCatalogueError::UnknownTag),
        Some(is_archived) if is_archived == archived => return Ok(CatalogueChange::Unchanged),
        Some(_) => {}
    }
    sqlx::query(
        "UPDATE tags SET archived_at = CASE WHEN $3 THEN
             to_timestamp(0) + ($1 / 1000000) * interval '1 second' + ($1 % 1000000) * interval '1 microsecond' END
         WHERE id = $2::uuid",
    )
    .bind(now.as_unix_micros())
    .bind(tag.as_uuid().to_string())
    .bind(archived)
    .execute(&mut *tx)
    .await?;
    let action = if archived { "tag.archived" } else { "tag.restored" };
    audit::append(&mut tx, &entry(admin, action, tag)?).await?;
    tx.commit().await?;
    Ok(CatalogueChange::Changed)
}

/// Tout le catalogue, archivés compris, trié par slug, au plus `limits::TAG_CATALOGUE_MAX` lignes.
pub async fn list(conn: &mut PgConnection) -> Result<Vec<CatalogueTag>, TagCatalogueError> {
    let rows: Vec<(String, String, String, String, String, String, bool)> = sqlx::query_as(
        "SELECT id::text, slug, label->>'fr', label->>'ar', label->>'en', color, archived_at IS NOT NULL
         FROM tags ORDER BY slug LIMIT $1",
    )
    .bind(catalogue_max())
    .fetch_all(conn)
    .await?;
    rows.into_iter()
        .map(|(id, slug, fr, ar, en, color, archived)| {
            Ok(CatalogueTag {
                id: TagId::parse(&id)?,
                slug: TagSlug::parse(&slug)?,
                labels: TagLabels::parse(&fr, &ar, &en)?,
                color: TagColor::parse(&color)?,
                state: if archived { TagState::Archived } else { TagState::Active },
            })
        })
        .collect()
}

/// Identifiant du tag de ce slug, archivé ou non ; `None` s'il n'existe pas.
pub async fn id_of(conn: &mut PgConnection, slug: &TagSlug) -> Result<Option<TagId>, TagCatalogueError> {
    let id: Option<String> = sqlx::query_scalar("SELECT id::text FROM tags WHERE slug = $1")
        .bind(slug.as_str())
        .fetch_optional(conn)
        .await?;
    Ok(id.map(|id| TagId::parse(&id)).transpose()?)
}
