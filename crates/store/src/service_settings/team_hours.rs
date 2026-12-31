//! Horaires de l'équipe (P2-T32c, SPEC F-ADMIN-1). Lus avec le fuseau de l'organisation : une heure ne se dit pas sans lui.

use std::sync::PoisonError;

use domain::AgentId;
use domain::audit::{AuditCode, AuditDetails, AuditValue};
use domain::authz::CanChangeSettings;
use domain::team_hours::TeamHours;
use domain::time_zone::TimeZone;
use sqlx::{Connection, PgConnection, PgExecutor, Postgres, Transaction};

use super::{Live, SaveError, Saved, append_change};
use crate::conversation::RepoError;

/// Versions des deux groupes lus : horaires, puis fuseau.
pub type Versions = [i64; 2];

/// Les horaires et le fuseau en vigueur, et leurs versions.
pub async fn team_hours(db: impl PgExecutor<'_>) -> Result<((TeamHours, TimeZone), Versions), RepoError> {
    let (days, zone, hours_version, zone_version): (Vec<String>, String, i64, i64) =
        sqlx::query_as("SELECT team_hours, time_zone, hours_version, zone_version FROM service_settings")
            .fetch_one(db)
            .await?;
    let days: [String; 7] = days.try_into().map_err(|_| RepoError::Corrupt)?;
    let hours = TeamHours::from_texts(&days).map_err(|_| RepoError::Corrupt)?;
    let zone = TimeZone::parse(&zone).map_err(|_| RepoError::Corrupt)?;
    Ok(((hours, zone), [hours_version, zone_version]))
}

/// Enregistre les horaires (quotidien, D17), si la page montrait encore la version en vigueur (`seen`), et les met en service.
/// Une ligne `settings.changed`, sans les heures.
pub async fn save_team_hours(
    conn: &mut PgConnection,
    cap: &CanChangeSettings,
    live: &Live,
    new: TeamHours,
    seen: i64,
) -> Result<Saved, SaveError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SELECT 1 FROM service_settings FOR UPDATE").execute(&mut *tx).await?;
    let ((old, zone), [version, zone_version]) = team_hours(&mut *tx).await?;
    if version != seen {
        return Err(SaveError::Stale);
    }
    if old == new {
        return Ok(Saved::Unchanged);
    }
    let version = write_team_hours(&mut tx, cap.agent(), &new).await?;
    tx.commit().await?;
    live.publish_hours((new, zone), [version, zone_version]);
    Ok(Saved::Changed)
}

pub(super) async fn write_team_hours(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    new: &TeamHours,
) -> Result<i64, SaveError> {
    let version: i64 = sqlx::query_scalar(
        "UPDATE service_settings SET hours_version = hours_version + 1, team_hours = $1 RETURNING hours_version",
    )
    .bind(new.texts().to_vec())
    .fetch_one(&mut **tx)
    .await?;
    let mut details = AuditDetails::new();
    details.insert(AuditCode::from_static("setting")?, AuditValue::Code(AuditCode::from_static("team_hours")?))?;
    append_change(tx, agent, details).await?;
    Ok(version)
}

impl Live {
    /// Ce que le public lit des horaires, dans cette langue ; `None` : aucun jour réglé.
    #[must_use]
    pub fn hours_said(&self, lang: &str) -> Option<String> {
        let current = self.hours.read().unwrap_or_else(PoisonError::into_inner);
        let (hours, zone) = &current.0;
        hours.sentence(zone, lang)
    }

    /// Comme `publish` : une lecture finie après un enregistrement plus récent ne le remplace pas.
    pub(super) fn publish_hours(&self, new: (TeamHours, TimeZone), versions: Versions) {
        let mut current = self.hours.write().unwrap_or_else(PoisonError::into_inner);
        if versions.iter().zip(current.1).all(|(new, current)| *new >= current) {
            *current = (new, versions);
        }
    }
}
