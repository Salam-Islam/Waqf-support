//! Propositions d'étiquettes (P2-T26b, SPEC F-COLLAB-3) : qui peut poser une étiquette en propose une (`CanProposeTags`),
//! qui a le catalogue l'accepte ou la refuse (`CanManageTags`). La table ne garde que les propositions en attente ; l'audit
//! garde qui a proposé, accepté, refusé ou retiré, jamais les libellés.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditError, AuditTarget, AuditValue};
use domain::authz::{CanManageTags, CanProposeTags};
use domain::tag::{TagColor, TagLabels, TagSlug};
use domain::{AgentId, TagId, TagProposalId, Timestamp, limits};
use sqlx::{Connection, PgConnection};

use crate::audit;
use crate::tags::{self, TagCatalogueError};

/// Proposition en attente, avec le nom de qui l'a faite.
#[derive(Debug, Clone)]
pub struct Proposal {
    pub id: TagProposalId,
    pub labels: TagLabels,
    pub author: String,
}

type Row = (String, String, String, String, String);

fn proposal((id, fr, ar, en, author): Row) -> Result<Proposal, TagCatalogueError> {
    Ok(Proposal { id: TagProposalId::parse(&id)?, labels: TagLabels::parse(&fr, &ar, &en)?, author })
}

/// Les propositions en attente, les plus anciennes d'abord ; `only` : celles d'un seul agent.
async fn listed(conn: &mut PgConnection, only: Option<AgentId>) -> Result<Vec<Proposal>, TagCatalogueError> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT p.id::text, p.label_fr, p.label_ar, p.label_en, a.display_name
         FROM tag_proposals p JOIN agents a ON a.id = p.proposed_by
         WHERE $1::uuid IS NULL OR p.proposed_by = $1::uuid
         ORDER BY p.created_at, p.id LIMIT $2",
    )
    .bind(only.map(|agent| agent.to_string()))
    .bind(i64::try_from(limits::TAG_PROPOSALS_MAX).unwrap_or(i64::MAX))
    .fetch_all(conn)
    .await?;
    rows.into_iter().map(proposal).collect()
}

/// Toutes les propositions en attente.
pub async fn pending(conn: &mut PgConnection, _admin: &CanManageTags) -> Result<Vec<Proposal>, TagCatalogueError> {
    listed(conn, None).await
}

/// Celles de l'agent.
pub async fn mine(conn: &mut PgConnection, cap: &CanProposeTags) -> Result<Vec<Proposal>, TagCatalogueError> {
    listed(conn, Some(cap.agent())).await
}

/// Entrée d'audit : des identifiants seulement, jamais un libellé.
fn entry(
    actor: AgentId,
    action: &'static str,
    target: AuditTarget,
    details: AuditDetails,
) -> Result<AuditEntry, AuditError> {
    let (actor, action) = (AuditActor::Agent(actor), AuditCode::from_static(action)?);
    Ok(AuditEntry { actor, action, target: Some(target), ip_hash: None, details })
}

fn of_proposal(id: TagProposalId) -> Result<AuditTarget, AuditError> {
    AuditTarget::new("tag_proposal", id.as_uuid())
}

/// Qui avait proposé.
fn proposer(by: AgentId) -> Result<AuditDetails, AuditError> {
    let mut details = AuditDetails::new();
    details.insert(AuditCode::from_static("proposer")?, AuditValue::Id(by.as_uuid()))?;
    Ok(details)
}

/// Enregistre une proposition (`tag.proposed`). Refusée si un libellé est déjà celui d'une étiquette (archivée comprise)
/// ou d'une proposition en attente, dans la même langue, sans égard à la casse ni aux espaces des bords ; et au-delà de
/// `limits::TAG_PROPOSALS_PER_AGENT` par agent ou `limits::TAG_PROPOSALS_MAX` en tout.
pub async fn propose(
    conn: &mut PgConnection,
    cap: &CanProposeTags,
    labels: &TagLabels,
    now: Timestamp,
) -> Result<TagProposalId, TagCatalogueError> {
    let mut tx = conn.begin().await?;
    tags::lock_catalogue(&mut tx).await?;
    let (tag, pending): (bool, bool) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM tags WHERE lower(btrim(label->>'fr')) = lower(btrim($1))
                        OR lower(btrim(label->>'ar')) = lower(btrim($2))
                        OR lower(btrim(label->>'en')) = lower(btrim($3))),
                EXISTS (SELECT 1 FROM tag_proposals WHERE lower(btrim(label_fr)) = lower(btrim($1))
                        OR lower(btrim(label_ar)) = lower(btrim($2))
                        OR lower(btrim(label_en)) = lower(btrim($3)))",
    )
    .bind(labels.fr())
    .bind(labels.ar())
    .bind(labels.en())
    .fetch_one(&mut *tx)
    .await?;
    if tag {
        return Err(TagCatalogueError::DuplicateTag);
    }
    if pending {
        return Err(TagCatalogueError::DuplicateProposal);
    }
    let (own, all): (i64, i64) =
        sqlx::query_as("SELECT count(*) FILTER (WHERE proposed_by = $1::uuid), count(*) FROM tag_proposals")
            .bind(cap.agent().to_string())
            .fetch_one(&mut *tx)
            .await?;
    if usize::try_from(own).unwrap_or(usize::MAX) >= limits::TAG_PROPOSALS_PER_AGENT {
        return Err(TagCatalogueError::TooManyMine);
    }
    if usize::try_from(all).unwrap_or(usize::MAX) >= limits::TAG_PROPOSALS_MAX {
        return Err(TagCatalogueError::TooMany);
    }
    let id: String = sqlx::query_scalar(
        "INSERT INTO tag_proposals (proposed_by, label_fr, label_ar, label_en, created_at)
         VALUES ($1::uuid, $2, $3, $4, 'epoch'::timestamptz + $5 * interval '1 microsecond') RETURNING id::text",
    )
    .bind(cap.agent().to_string())
    .bind(labels.fr())
    .bind(labels.ar())
    .bind(labels.en())
    .bind(now.as_unix_micros())
    .fetch_one(&mut *tx)
    .await?;
    let id = TagProposalId::parse(&id)?;
    audit::append(&mut tx, &entry(cap.agent(), "tag.proposed", of_proposal(id)?, AuditDetails::new())?).await?;
    tx.commit().await?;
    Ok(id)
}

/// L'agent retire une de ses propositions (`tag.proposal_withdrawn`) ; celle d'un collègue est « absente ».
pub async fn withdraw(
    conn: &mut PgConnection,
    cap: &CanProposeTags,
    id: TagProposalId,
) -> Result<(), TagCatalogueError> {
    let mut tx = conn.begin().await?;
    tags::lock_catalogue(&mut tx).await?;
    let gone = sqlx::query("DELETE FROM tag_proposals WHERE id = $1::uuid AND proposed_by = $2::uuid")
        .bind(id.as_uuid().to_string())
        .bind(cap.agent().to_string())
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if gone == 0 {
        return Err(TagCatalogueError::ProposalGone);
    }
    let entry = entry(cap.agent(), "tag.proposal_withdrawn", of_proposal(id)?, AuditDetails::new())?;
    audit::append(&mut tx, &entry).await?;
    tx.commit().await?;
    Ok(())
}

/// Retire la proposition de la file d'attente et rend ses libellés et son auteur.
async fn take(tx: &mut PgConnection, id: TagProposalId) -> Result<(TagLabels, AgentId), TagCatalogueError> {
    let row: Option<(String, String, String, String)> = sqlx::query_as(
        "DELETE FROM tag_proposals WHERE id = $1::uuid RETURNING label_fr, label_ar, label_en, proposed_by::text",
    )
    .bind(id.as_uuid().to_string())
    .fetch_optional(tx)
    .await?;
    let Some((fr, ar, en, by)) = row else { return Err(TagCatalogueError::ProposalGone) };
    Ok((TagLabels::parse(&fr, &ar, &en)?, AgentId::parse(&by)?))
}

/// Crée l'étiquette comme `tags::create` (mêmes contrôles, même `tag.created`) et retire la proposition, ensemble
/// (`tag.proposal_accepted`). Un refus du catalogue laisse la proposition en attente.
pub async fn accept(
    conn: &mut PgConnection,
    admin: &CanManageTags,
    id: TagProposalId,
    slug: &TagSlug,
    color: &TagColor,
    now: Timestamp,
) -> Result<TagId, TagCatalogueError> {
    let mut tx = conn.begin().await?;
    tags::lock_catalogue(&mut tx).await?;
    let (labels, by) = take(&mut tx, id).await?;
    let tag = tags::insert(&mut tx, admin, slug, &labels, color, now).await?;
    let mut details = proposer(by)?;
    details.insert(AuditCode::from_static("proposal")?, AuditValue::Id(id.as_uuid()))?;
    let target = AuditTarget::new("tag", tag.as_uuid())?;
    let entry = entry(admin.agent(), "tag.proposal_accepted", target, details)?;
    audit::append(&mut tx, &entry).await?;
    tx.commit().await?;
    Ok(tag)
}

/// Retire la proposition sans rien créer (`tag.proposal_refused`).
pub async fn refuse(
    conn: &mut PgConnection,
    admin: &CanManageTags,
    id: TagProposalId,
) -> Result<(), TagCatalogueError> {
    let mut tx = conn.begin().await?;
    tags::lock_catalogue(&mut tx).await?;
    let (_, by) = take(&mut tx, id).await?;
    let entry = entry(admin.agent(), "tag.proposal_refused", of_proposal(id)?, proposer(by)?)?;
    audit::append(&mut tx, &entry).await?;
    tx.commit().await?;
    Ok(())
}
