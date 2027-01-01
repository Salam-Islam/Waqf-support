//! Équipes (P2-T25a, F-COLLAB-6) : destinations d'une règle de répartition. Créer, modifier et retirer exigent
//! `CanChangeSettings` (D17) et laissent chacun une ligne d'audit, dans la même transaction.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditError, AuditTarget, AuditValue};
use domain::authz::CanChangeSettings;
use domain::routing::RoutingName;
use domain::{AgentId, TeamId, limits};
use sqlx::{Connection, PgConnection};

use crate::audit::{self, AuditStoreError};

/// Sérialise les changements d'équipes : le plafond se juge sur un état qui ne bouge plus.
const LOCK: &str = "SELECT pg_advisory_xact_lock(hashtextextended('teams', 0))";

#[derive(Debug, thiserror::Error)]
pub enum TeamError {
    #[error("nom d'équipe déjà pris")]
    NameTaken,
    #[error("trop d'équipes")]
    Full,
    /// Modifiée ou retirée depuis l'ouverture de la page.
    #[error("page périmée")]
    Stale,
    /// Un membre choisi ne peut plus traiter de demande.
    #[error("membre indisponible")]
    MemberUnavailable,
    #[error("entrée d'audit invalide")]
    AuditEntry(#[from] AuditError),
    #[error(transparent)]
    Audit(#[from] AuditStoreError),
    #[error("équipe illisible en base")]
    Corrupt,
    /// Seul le code SQLSTATE est gardé : le détail de PostgreSQL peut citer une valeur.
    #[error("erreur de base de données (SQLSTATE {code:?})")]
    Database { code: Option<String> },
}

impl From<sqlx::Error> for TeamError {
    fn from(error: sqlx::Error) -> Self {
        crate::tally::note_error(&error);
        let Some(database) = error.as_database_error() else { return Self::Database { code: None } };
        if database.constraint() == Some("teams_active_name") {
            return Self::NameTaken;
        }
        Self::Database { code: database.code().map(|code| code.into_owned()) }
    }
}

/// Une équipe en service, et ses membres.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Team {
    pub id: TeamId,
    pub name: String,
    pub version: i64,
    pub members: Vec<AgentId>,
}

/// Les équipes en service, par nom.
pub async fn list(conn: &mut PgConnection) -> Result<Vec<Team>, TeamError> {
    let rows: Vec<(String, String, i64, Vec<String>)> = sqlx::query_as(
        "SELECT t.id::text, t.name, t.version,
                array(SELECT m.agent_id::text FROM team_members m WHERE m.team_id = t.id ORDER BY m.agent_id)
         FROM teams t WHERE t.retired_at IS NULL ORDER BY lower(t.name), t.id LIMIT $1",
    )
    .bind(teams_max())
    .fetch_all(conn)
    .await?;
    rows.into_iter()
        .map(|(id, name, version, members)| {
            let members = members.iter().map(|m| AgentId::parse(m)).collect::<Result<_, _>>();
            Ok(Team {
                id: TeamId::parse(&id).map_err(|_| TeamError::Corrupt)?,
                name,
                version,
                members: members.map_err(|_| TeamError::Corrupt)?,
            })
        })
        .collect()
}

fn teams_max() -> i64 {
    i64::try_from(limits::TEAMS_MAX).unwrap_or(i64::MAX)
}

/// Crée une équipe (`team.group.created`), au plus `TEAMS_MAX` en service.
pub async fn create(
    conn: &mut PgConnection,
    cap: &CanChangeSettings,
    name: &RoutingName,
    members: &[AgentId],
) -> Result<(), TeamError> {
    let mut tx = conn.begin().await?;
    sqlx::query(LOCK).execute(&mut *tx).await?;
    let total: i64 =
        sqlx::query_scalar("SELECT count(*) FROM teams WHERE retired_at IS NULL").fetch_one(&mut *tx).await?;
    if total >= teams_max() {
        return Err(TeamError::Full);
    }
    let id: String = sqlx::query_scalar("INSERT INTO teams (name) VALUES ($1) RETURNING id::text")
        .bind(name.as_str())
        .fetch_one(&mut *tx)
        .await?;
    let id = TeamId::parse(&id).map_err(|_| TeamError::Corrupt)?;
    let (added, _) = set_members(&mut tx, id, members).await?;
    audit(&mut tx, cap, "team.group.created", id, &[("added", added)]).await?;
    tx.commit().await?;
    Ok(())
}

/// Change le nom et les membres (`team.group.updated`) ; `seen` : la version que la page montrait.
pub async fn update(
    conn: &mut PgConnection,
    cap: &CanChangeSettings,
    (id, seen): (TeamId, i64),
    name: &RoutingName,
    members: &[AgentId],
) -> Result<(), TeamError> {
    let mut tx = conn.begin().await?;
    let renamed: Option<bool> = sqlx::query_scalar(
        "UPDATE teams t SET name = $3, version = t.version + 1
         FROM (SELECT id, name FROM teams WHERE id = $1::uuid FOR UPDATE) old
         WHERE t.id = old.id AND t.version = $2 AND t.retired_at IS NULL RETURNING old.name <> $3",
    )
    .bind(id.as_uuid().to_string())
    .bind(seen)
    .bind(name.as_str())
    .fetch_optional(&mut *tx)
    .await?;
    let renamed = renamed.ok_or(TeamError::Stale)?;
    let (added, removed) = set_members(&mut tx, id, members).await?;
    if !renamed && added == 0 && removed == 0 {
        return Ok(());
    }
    let details = [("renamed", i64::from(renamed)), ("added", added), ("removed", removed)];
    audit(&mut tx, cap, "team.group.updated", id, &details).await?;
    tx.commit().await?;
    Ok(())
}

/// Retire une équipe (`team.group.retired`) : plus de membre, et les règles qui la citent sont à revoir.
pub async fn retire(conn: &mut PgConnection, cap: &CanChangeSettings, id: TeamId, seen: i64) -> Result<(), TeamError> {
    let mut tx = conn.begin().await?;
    let done = sqlx::query(
        "UPDATE teams SET retired_at = now(), version = version + 1
         WHERE id = $1::uuid AND version = $2 AND retired_at IS NULL",
    )
    .bind(id.as_uuid().to_string())
    .bind(seen)
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() == 0 {
        return Err(TeamError::Stale);
    }
    set_members(&mut tx, id, &[]).await?;
    audit(&mut tx, cap, "team.group.retired", id, &[]).await?;
    tx.commit().await?;
    Ok(())
}

/// Les membres deviennent exactement `members`, tous capables de traiter une demande. Rend (ajoutés, retirés).
async fn set_members(tx: &mut PgConnection, id: TeamId, members: &[AgentId]) -> Result<(i64, i64), TeamError> {
    let (id, wanted) = (id.as_uuid().to_string(), members.iter().map(ToString::to_string).collect::<Vec<_>>());
    let removed = sqlx::query("DELETE FROM team_members WHERE team_id = $1::uuid AND agent_id <> ALL($2::uuid[])")
        .bind(&id)
        .bind(&wanted)
        .execute(&mut *tx)
        .await?;
    let added = sqlx::query(
        "INSERT INTO team_members (team_id, agent_id)
         SELECT $1::uuid, id FROM agents WHERE id = ANY($2::uuid[]) AND disabled_at IS NULL
            AND role IN ('owner', 'admin', 'agent', 'kb_editor') ON CONFLICT DO NOTHING",
    )
    .bind(&id)
    .bind(&wanted)
    .execute(&mut *tx)
    .await?;
    let missing: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM unnest($2::uuid[]) w WHERE NOT EXISTS
                          (SELECT 1 FROM team_members m WHERE m.team_id = $1::uuid AND m.agent_id = w))",
    )
    .bind(&id)
    .bind(&wanted)
    .fetch_one(tx)
    .await?;
    if missing {
        return Err(TeamError::MemberUnavailable);
    }
    let count = |rows| i64::try_from(rows).unwrap_or(i64::MAX);
    Ok((count(added.rows_affected()), count(removed.rows_affected())))
}

/// Une ligne d'audit sur l'équipe : des nombres, jamais son nom.
async fn audit(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    cap: &CanChangeSettings,
    action: &'static str,
    team: TeamId,
    counts: &[(&'static str, i64)],
) -> Result<(), TeamError> {
    let mut details = AuditDetails::new();
    for (key, value) in counts {
        details.insert(AuditCode::from_static(key)?, AuditValue::Int(*value))?;
    }
    let entry = AuditEntry {
        actor: AuditActor::Agent(cap.agent()),
        action: AuditCode::from_static(action)?,
        target: Some(AuditTarget::new("team", team.as_uuid())?),
        ip_hash: None,
        details,
    };
    audit::append(tx, &entry).await?;
    Ok(())
}
