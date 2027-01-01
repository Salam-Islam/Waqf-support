//! Changer les règles des nouvelles demandes (P1-T13f, P2-T23, F-COLLAB-6, F-CONV-3) : ajouter, modifier, ordonner, couper. Chaque geste exige
//! `CanChangeSettings` (D17) et laisse une ligne d'audit, dans la même transaction. Leur lecture est dans `routing`.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditError, AuditTarget, AuditValue};
use domain::authz::CanChangeSettings;
use domain::conversation::Priority;
use domain::routing::{Destination, Effect, Filters, RoutingName};
use domain::{RuleId, limits};
use sqlx::{Connection, PgConnection, Postgres, Transaction};

use crate::audit::{self, AuditStoreError};

/// Sérialise les changements : l'ordre et le plafond se jugent sur un état qui ne bouge plus.
const LOCK: &str = "SELECT pg_advisory_xact_lock(hashtextextended('routing_rules', 0))";

#[derive(Debug, thiserror::Error)]
pub enum RuleError {
    #[error("trop de règles")]
    Full,
    /// Modifiée depuis l'ouverture de la page, ou inconnue.
    #[error("page périmée")]
    Stale,
    /// Une destination, l'étiquette ou le produit choisi n'est plus en service.
    #[error("choix indisponible")]
    Unavailable,
    #[error("entrée d'audit invalide")]
    AuditEntry(#[from] AuditError),
    #[error(transparent)]
    Audit(#[from] AuditStoreError),
    #[error("règle illisible en base")]
    Corrupt,
    /// Seul le code SQLSTATE est gardé : le détail de PostgreSQL peut citer une valeur.
    #[error("erreur de base de données (SQLSTATE {code:?})")]
    Database { code: Option<String> },
}

impl From<sqlx::Error> for RuleError {
    fn from(error: sqlx::Error) -> Self {
        crate::tally::note_error(&error);
        let code = error.as_database_error().and_then(|e| e.code()).map(|code| code.into_owned());
        Self::Database { code }
    }
}

/// Ce qu'un formulaire enregistre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleDraft {
    pub name: RoutingName,
    pub filters: Filters,
    pub effect: Effect,
}

/// Déplacement d'un rang dans l'ordre de lecture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    Up,
    Down,
}

/// Ajoute une règle allumée, lue après les autres ; `ROUTING_RULES_MAX` au plus, coupées comprises.
pub async fn create(conn: &mut PgConnection, cap: &CanChangeSettings, new: &RuleDraft) -> Result<(), RuleError> {
    let mut tx = conn.begin().await?;
    sqlx::query(LOCK).execute(&mut *tx).await?;
    let (total, last): (i64, i32) =
        sqlx::query_as("SELECT count(*), coalesce(max(position), 0) FROM routing_rules").fetch_one(&mut *tx).await?;
    if total >= i64::try_from(limits::ROUTING_RULES_MAX).unwrap_or(i64::MAX) {
        return Err(RuleError::Full);
    }
    let insert = "INSERT INTO routing_rules (name, position) VALUES ($1, $2) RETURNING id::text";
    let id: String =
        sqlx::query_scalar(insert).bind(new.name.as_str()).bind(last.saturating_add(1)).fetch_one(&mut *tx).await?;
    let id = RuleId::parse(&id).map_err(|_| RuleError::Corrupt)?;
    write(&mut tx, id, new).await?;
    audit(&mut tx, cap, "settings.rule.created", id, content(new)?).await?;
    tx.commit().await?;
    Ok(())
}

/// Remplace le nom, les filtres et les destinations ; `seen` : la version que la page montrait.
pub async fn update(
    conn: &mut PgConnection,
    cap: &CanChangeSettings,
    (id, seen): (RuleId, i64),
    new: &RuleDraft,
) -> Result<(), RuleError> {
    let mut tx = conn.begin().await?;
    bump(&mut tx, id, seen).await?;
    write(&mut tx, id, new).await?;
    audit(&mut tx, cap, "settings.rule.updated", id, content(new)?).await?;
    tx.commit().await?;
    Ok(())
}

/// Allume ou coupe une règle ; déjà ainsi : rien n'est écrit.
pub async fn set_enabled(
    conn: &mut PgConnection,
    cap: &CanChangeSettings,
    (id, seen): (RuleId, i64),
    on: bool,
) -> Result<(), RuleError> {
    let mut tx = conn.begin().await?;
    bump(&mut tx, id, seen).await?;
    let changed = sqlx::query("UPDATE routing_rules SET enabled = $2 WHERE id = $1::uuid AND enabled <> $2")
        .bind(id.as_uuid().to_string())
        .bind(on)
        .execute(&mut *tx)
        .await?;
    if changed.rows_affected() == 0 {
        return Ok(());
    }
    let action = if on { "settings.rule.enabled" } else { "settings.rule.disabled" };
    audit(&mut tx, cap, action, id, AuditDetails::new()).await?;
    tx.commit().await?;
    Ok(())
}

/// Échange la règle avec sa voisine ; au bout de la liste : rien n'est écrit.
pub async fn shift(
    conn: &mut PgConnection,
    cap: &CanChangeSettings,
    (id, seen): (RuleId, i64),
    way: Move,
) -> Result<(), RuleError> {
    let mut tx = conn.begin().await?;
    sqlx::query(LOCK).execute(&mut *tx).await?;
    bump(&mut tx, id, seen).await?;
    // Les rangs sont réécrits de 1 à n : deux règles de même `position` ne se bloquent pas.
    let moved = sqlx::query(
        "WITH ranked AS (SELECT id, row_number() OVER (ORDER BY position, id) AS rank FROM routing_rules),
              here AS (SELECT rank, rank + $2 AS goal FROM ranked WHERE id = $1::uuid)
         UPDATE routing_rules r
         SET position = CASE WHEN k.rank = h.rank THEN h.goal WHEN k.rank = h.goal THEN h.rank ELSE k.rank END
         FROM ranked k, here h WHERE k.id = r.id AND h.goal BETWEEN 1 AND (SELECT count(*) FROM ranked)",
    )
    .bind(id.as_uuid().to_string())
    .bind(if way == Move::Up { -1_i64 } else { 1 })
    .execute(&mut *tx)
    .await?;
    if moved.rows_affected() == 0 {
        return Ok(());
    }
    let mut details = AuditDetails::new();
    let way = if way == Move::Up { "up" } else { "down" };
    details.insert(AuditCode::from_static("to")?, AuditValue::Code(AuditCode::from_static(way)?))?;
    audit(&mut tx, cap, "settings.rule.moved", id, details).await?;
    tx.commit().await?;
    Ok(())
}

/// La règle passe à la version suivante, si la page montrait la dernière.
async fn bump(tx: &mut PgConnection, id: RuleId, seen: i64) -> Result<(), RuleError> {
    let done = sqlx::query("UPDATE routing_rules SET version = version + 1 WHERE id = $1::uuid AND version = $2")
        .bind(id.as_uuid().to_string())
        .bind(seen)
        .execute(tx)
        .await?;
    if done.rows_affected() == 1 { Ok(()) } else { Err(RuleError::Stale) }
}

async fn write(tx: &mut PgConnection, id: RuleId, new: &RuleDraft) -> Result<(), RuleError> {
    let id = id.as_uuid().to_string();
    // Une étiquette archivée ou un produit retiré n'est pas proposé ; choisi malgré tout, il est refusé.
    let written = sqlx::query(
        "UPDATE routing_rules SET name = $2, language = $3, channel = $4::conv_channel, tag_id = $5::uuid,
                product_id = $6::uuid, priority = $7::conv_priority
         WHERE id = $1::uuid
           AND ($5::uuid IS NULL OR EXISTS (SELECT 1 FROM tags WHERE id = $5::uuid AND archived_at IS NULL))
           AND ($6::uuid IS NULL OR EXISTS (SELECT 1 FROM catalogue_items
                                            WHERE id = $6::uuid AND kind = 'product' AND NOT retired))",
    )
    .bind(&id)
    .bind(new.name.as_str())
    .bind(new.filters.language.as_ref().map(domain::Locale::as_str))
    .bind(new.filters.channel.map(domain::report::Channel::as_str))
    .bind(new.filters.tag.map(|tag| tag.as_uuid().to_string()))
    .bind(new.filters.product.map(|product| product.as_uuid().to_string()))
    .bind(new.effect.priority().map(Priority::as_str))
    .execute(&mut *tx)
    .await?;
    if written.rows_affected() == 0 {
        return Err(RuleError::Unavailable);
    }
    sqlx::query("DELETE FROM routing_shares WHERE rule_id = $1::uuid").bind(&id).execute(&mut *tx).await?;
    for share in new.effect.shares() {
        let (agent, team) = match share.to {
            Destination::Agent(agent) => (Some(agent.to_string()), None),
            Destination::Team(team) => (None, Some(team.as_uuid().to_string())),
        };
        let added = sqlx::query(
            "INSERT INTO routing_shares (rule_id, agent_id, team_id, percent) SELECT $1::uuid, $2::uuid, $3::uuid, $4
             WHERE EXISTS (SELECT 1 FROM agents WHERE id = $2::uuid AND disabled_at IS NULL
                             AND role IN ('owner', 'admin', 'agent', 'kb_editor'))
                OR EXISTS (SELECT 1 FROM teams WHERE id = $3::uuid AND retired_at IS NULL)",
        )
        .bind(&id)
        .bind(agent)
        .bind(team)
        .bind(i16::from(share.percent))
        .execute(&mut *tx)
        .await?;
        if added.rows_affected() == 0 {
            return Err(RuleError::Unavailable);
        }
    }
    Ok(())
}

/// Le contenu de la règle, pour le journal : codes et identifiants, jamais son nom.
fn content(rule: &RuleDraft) -> Result<AuditDetails, AuditError> {
    const TO: [&str; limits::ROUTING_SHARES_MAX] =
        ["to_a", "to_b", "to_c", "to_d", "to_e", "to_f", "to_g", "to_h", "to_i", "to_j"];
    let mut details = AuditDetails::new();
    if let Some(language) = rule.filters.language {
        details.insert(AuditCode::from_static("language")?, AuditValue::Lang(language))?;
    }
    if let Some(channel) = rule.filters.channel {
        details
            .insert(AuditCode::from_static("channel")?, AuditValue::Code(AuditCode::from_static(channel.as_str())?))?;
    }
    if let Some(tag) = rule.filters.tag {
        details.insert(AuditCode::from_static("tag")?, AuditValue::Id(tag.as_uuid()))?;
    }
    if let Some(product) = rule.filters.product {
        details.insert(AuditCode::from_static("product")?, AuditValue::Id(product.as_uuid()))?;
    }
    for (key, share) in TO.into_iter().zip(rule.effect.shares()) {
        let id = match share.to {
            Destination::Agent(agent) => agent.as_uuid(),
            Destination::Team(team) => team.as_uuid(),
        };
        details.insert(AuditCode::from_static(key)?, AuditValue::Id(id))?;
    }
    if !rule.effect.shares().is_empty() {
        let percent = rule.effect.shares().iter().map(|s| i64::from(s.percent)).sum();
        details.insert(AuditCode::from_static("percent")?, AuditValue::Int(percent))?;
    }
    if let Some(priority) = rule.effect.priority() {
        details.insert(
            AuditCode::from_static("priority")?,
            AuditValue::Code(AuditCode::from_static(priority.as_str())?),
        )?;
    }
    Ok(details)
}

async fn audit(
    tx: &mut Transaction<'_, Postgres>,
    cap: &CanChangeSettings,
    action: &'static str,
    rule: RuleId,
    details: AuditDetails,
) -> Result<(), RuleError> {
    let entry = AuditEntry {
        actor: AuditActor::Agent(cap.agent()),
        action: AuditCode::from_static(action)?,
        target: Some(AuditTarget::new("rule", rule.as_uuid())?),
        ip_hash: None,
        details,
    };
    audit::append(tx, &entry).await?;
    Ok(())
}
