//! Catalogue des étiquettes (P1-T11b1b, SPEC F-COLLAB-3) : création, archivage et restauration réservés à `CanManageTags` (D6),
//! chacun inscrit à l'audit dans la même transaction. Un tag ne se supprime jamais : il s'archive.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditError, AuditTarget, AuditValue};
use domain::authz::CanManageTags;
use domain::tag::{TagColor, TagDescription, TagError, TagLabels, TagSlug};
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
    #[error("une étiquette porte déjà ce libellé")]
    DuplicateTag,
    #[error("ce libellé est déjà proposé")]
    DuplicateProposal,
    #[error("trop de propositions en attente pour cet agent")]
    TooManyMine,
    #[error("trop de propositions en attente")]
    TooMany,
    /// Acceptée, refusée ou retirée entre-temps.
    #[error("proposition absente")]
    ProposalGone,
    #[error("tag inconnu")]
    UnknownTag,
    #[error("tag archivé")]
    NotActive,
    #[error("page périmée")]
    Stale,
    #[error("un tag ne se fusionne pas dans lui-même")]
    SameTag,
    #[error("trop de demandes à fusionner")]
    MergeTooLarge,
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
        crate::tally::note_error(&error);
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

/// Ligne lue du catalogue.
type ListRow = (String, String, String, String, String, String, bool, String, i64, Option<String>);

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
    pub description: TagDescription,
    /// Numéro de modification : une page qui n'a pas le dernier est refusée.
    pub version: i64,
    /// Étiquette qui a reçu les demandes de celle-ci (fusion) ; elle ne se restaure pas.
    pub merged_into: Option<TagId>,
}

/// Ce qu'une fusion touche (ou a touché).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MergeCounts {
    pub conversations: i64,
    /// Réponses types dont les actions citent l'étiquette.
    pub responses: i64,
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
    lock_catalogue(&mut tx).await?;
    let id = insert(&mut tx, admin, slug, labels, color, now).await?;
    tx.commit().await?;
    Ok(id)
}

/// Sérialise, jusqu'à la fin de la transaction, les créations d'étiquettes et de propositions : les plafonds et les
/// doublons se jugent ensuite sur un état qui ne bouge plus.
pub(crate) async fn lock_catalogue(tx: &mut PgConnection) -> Result<(), TagCatalogueError> {
    sqlx::query(LOCK_TIMEOUT).execute(&mut *tx).await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(CREATE_LOCK).execute(&mut *tx).await?;
    Ok(())
}

/// L'étiquette et sa ligne d'audit, dans la transaction de l'appelant, qui tient [`lock_catalogue`].
pub(crate) async fn insert(
    tx: &mut PgConnection,
    admin: &CanManageTags,
    slug: &TagSlug,
    labels: &TagLabels,
    color: &TagColor,
    now: Timestamp,
) -> Result<TagId, TagCatalogueError> {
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
    audit::append(tx, &entry(admin, "tag.created", id)?).await?;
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
    let current: Option<(bool, bool)> = sqlx::query_as(
        "SELECT archived_at IS NOT NULL, merged_into IS NOT NULL FROM tags WHERE id = $1::uuid FOR UPDATE",
    )
    .bind(tag.as_uuid().to_string())
    .fetch_optional(&mut *tx)
    .await?;
    match current {
        None => return Err(TagCatalogueError::UnknownTag),
        Some((is_archived, _)) if is_archived == archived => return Ok(CatalogueChange::Unchanged),
        Some((_, true)) => return Err(TagCatalogueError::NotActive),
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

/// Verrouille la ligne et vérifie qu'elle est active et à la version lue par la page.
async fn lock_current(tx: &mut PgConnection, tag: TagId, version: i64) -> Result<(), TagCatalogueError> {
    let row: Option<(bool, i64)> =
        sqlx::query_as("SELECT archived_at IS NOT NULL, version FROM tags WHERE id = $1::uuid FOR UPDATE")
            .bind(tag.as_uuid().to_string())
            .fetch_optional(tx)
            .await?;
    match row {
        None => Err(TagCatalogueError::UnknownTag),
        Some((true, _)) => Err(TagCatalogueError::NotActive),
        Some((false, current)) if current != version => Err(TagCatalogueError::Stale),
        Some(_) => Ok(()),
    }
}

/// Modifie les libellés, la couleur et la description d'un tag actif (`tag.updated`) ; le slug ne change jamais.
/// `version` est celle de la page : une autre modification entre-temps est `Stale` et rien n'est écrit.
pub async fn update(
    conn: &mut PgConnection,
    admin: &CanManageTags,
    tag: TagId,
    version: i64,
    labels: &TagLabels,
    color: &TagColor,
    description: &TagDescription,
) -> Result<(), TagCatalogueError> {
    let mut tx = conn.begin().await?;
    sqlx::query(LOCK_TIMEOUT).execute(&mut *tx).await?;
    lock_current(&mut tx, tag, version).await?;
    sqlx::query(
        "UPDATE tags SET label = jsonb_build_object('fr', $2::text, 'ar', $3::text, 'en', $4::text), color = $5,
             description = $6, version = version + 1
         WHERE id = $1::uuid",
    )
    .bind(tag.as_uuid().to_string())
    .bind(labels.fr())
    .bind(labels.ar())
    .bind(labels.en())
    .bind(color.as_str())
    .bind(description.as_str())
    .execute(&mut *tx)
    .await?;
    audit::append(&mut tx, &entry(admin, "tag.updated", tag)?).await?;
    tx.commit().await?;
    Ok(())
}

/// Demandes et réponses types qui portent `tag` : ce qu'une fusion toucherait.
pub async fn merge_counts(conn: &mut PgConnection, tag: TagId) -> Result<MergeCounts, TagCatalogueError> {
    let (conversations, responses): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM conversation_tags WHERE tag_id = $1::uuid),
                (SELECT count(*) FROM responses WHERE action_tags @> ARRAY[$1::uuid])",
    )
    .bind(tag.as_uuid().to_string())
    .fetch_one(conn)
    .await?;
    Ok(MergeCounts { conversations, responses })
}

/// Fusionne `source` dans `target`, deux tags actifs et différents, aux versions lues par la page (`tag.merged`) : les
/// demandes et les réponses types qui portent `source` portent `target` (sans doublon, donc sans dépasser le plafond par
/// demande), le fil de chaque demande le dit, `source` est archivé avec `merged_into`. Ni `updated_at` ni la place dans la
/// file ne changent. Les actions de macro déjà en file suivent `merged_into` au moment de s'appliquer. Définitif.
/// Refus sans rien écrire au-delà de `TAG_MERGE_MAX_CONVERSATIONS` demandes.
pub async fn merge(
    conn: &mut PgConnection,
    admin: &CanManageTags,
    source: (TagId, i64),
    target: (TagId, i64),
    now: Timestamp,
) -> Result<MergeCounts, TagCatalogueError> {
    let ((from, from_version), (into, into_version)) = (source, target);
    if from == into {
        return Err(TagCatalogueError::SameTag);
    }
    let (from_id, into_id) = (from.as_uuid().to_string(), into.as_uuid().to_string());
    let mut tx = conn.begin().await?;
    sqlx::query(LOCK_TIMEOUT).execute(&mut *tx).await?;
    // Même ordre que le tri d'une demande et les actions d'une réponse : leurs lignes d'abord, puis les tags.
    sqlx::query(
        "SELECT 1 FROM conversations WHERE id IN (SELECT conversation_id FROM conversation_tags WHERE tag_id = $1::uuid)
         ORDER BY id LIMIT $2 FOR NO KEY UPDATE",
    )
    .bind(&from_id)
    .bind(i64::from(limits::TAG_MERGE_MAX_CONVERSATIONS))
    .execute(&mut *tx)
    .await?;
    sqlx::query("SELECT 1 FROM responses WHERE action_tags @> ARRAY[$1::uuid] ORDER BY id FOR NO KEY UPDATE")
        .bind(&from_id)
        .execute(&mut *tx)
        .await?;
    // Ordre des identifiants : deux fusions croisées ne s'attendent pas l'une l'autre.
    let mut both = [(from, from_version), (into, into_version)];
    both.sort_by_key(|(id, _)| *id);
    for (id, version) in both {
        lock_current(&mut tx, id, version).await?;
    }
    let counts = merge_counts(&mut tx, from).await?;
    if counts.conversations > i64::from(limits::TAG_MERGE_MAX_CONVERSATIONS) {
        return Err(TagCatalogueError::MergeTooLarge);
    }
    // Fil des demandes : retrait de l'ancienne, puis ajout de la nouvelle pour celles qui ne l'avaient pas. `merged`
    // distingue ces retraits de ceux d'un collègue (`store::reply::untagged_since`).
    for (kind, tag, lacking) in [("Untagged", &from_id, false), ("Tagged", &into_id, true)] {
        sqlx::query(
            "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, actor_id, at)
             SELECT c.conversation_id, $1, jsonb_build_object('tag_id', $2::text, 'merged', true), 'agent', $3::uuid,
                    'epoch'::timestamptz + $4 * interval '1 microsecond'
             FROM conversation_tags c WHERE c.tag_id = $5::uuid
               AND (NOT $6 OR NOT EXISTS (SELECT 1 FROM conversation_tags t
                                          WHERE t.conversation_id = c.conversation_id AND t.tag_id = $2::uuid))",
        )
        .bind(kind)
        .bind(tag)
        .bind(admin.agent().to_string())
        .bind(now.as_unix_micros())
        .bind(&from_id)
        .bind(lacking)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "INSERT INTO conversation_tags (conversation_id, tag_id)
         SELECT conversation_id, $2::uuid FROM conversation_tags WHERE tag_id = $1::uuid
         ON CONFLICT DO NOTHING",
    )
    .bind(&from_id)
    .bind(&into_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM conversation_tags WHERE tag_id = $1::uuid").bind(&from_id).execute(&mut *tx).await?;
    // Les règles de répartition suivent l'étiquette gardée (F-COLLAB-6).
    sqlx::query("UPDATE routing_rules SET tag_id = $2::uuid WHERE tag_id = $1::uuid")
        .bind(&from_id)
        .bind(&into_id)
        .execute(&mut *tx)
        .await?;
    // La cible prend la place de l'ancienne, ou disparaît si la réponse la citait déjà.
    sqlx::query(
        "UPDATE responses SET action_tags = CASE WHEN action_tags @> ARRAY[$2::uuid]
             THEN array_remove(action_tags, $1::uuid) ELSE array_replace(action_tags, $1::uuid, $2::uuid) END
         WHERE action_tags @> ARRAY[$1::uuid]",
    )
    .bind(&from_id)
    .bind(&into_id)
    .execute(&mut *tx)
    .await?;
    // Une fusion antérieure vers `source` vise désormais `target` : un seul saut à suivre.
    sqlx::query("UPDATE tags SET merged_into = $2::uuid WHERE merged_into = $1::uuid")
        .bind(&from_id)
        .bind(&into_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE tags SET merged_into = $2::uuid, version = version + 1,
             archived_at = 'epoch'::timestamptz + $3 * interval '1 microsecond'
         WHERE id = $1::uuid",
    )
    .bind(&from_id)
    .bind(&into_id)
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    let mut merged = entry(admin, "tag.merged", from)?;
    merged.details.insert(AuditCode::from_static("into")?, AuditValue::Id(into.as_uuid()))?;
    audit::append(&mut tx, &merged).await?;
    tx.commit().await?;
    Ok(counts)
}

/// Tout le catalogue, archivés compris, trié par slug, au plus `limits::TAG_CATALOGUE_MAX` lignes.
pub async fn list(conn: &mut PgConnection) -> Result<Vec<CatalogueTag>, TagCatalogueError> {
    let rows: Vec<ListRow> = sqlx::query_as(
        "SELECT id::text, slug, label->>'fr', label->>'ar', label->>'en', color, archived_at IS NOT NULL,
                description, version, merged_into::text
         FROM tags ORDER BY slug LIMIT $1",
    )
    .bind(catalogue_max())
    .fetch_all(conn)
    .await?;
    rows.into_iter()
        .map(|(id, slug, fr, ar, en, color, archived, description, version, merged_into)| {
            Ok(CatalogueTag {
                id: TagId::parse(&id)?,
                slug: TagSlug::parse(&slug)?,
                labels: TagLabels::parse(&fr, &ar, &en)?,
                color: TagColor::parse(&color)?,
                state: if archived { TagState::Archived } else { TagState::Active },
                description: TagDescription::parse(&description)?,
                version,
                merged_into: merged_into.map(|id| TagId::parse(&id)).transpose()?,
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
