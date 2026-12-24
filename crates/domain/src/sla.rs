//! Échéances (P2-T4, F-CONV-4, F-SLA-1) : un départ plus une durée écoulée en UTC, sans calendrier ni fuseau horaire.

use std::time::Duration;

use crate::conversation::{ConversationStatus, Priority};
use crate::limits;
use crate::timestamp::Timestamp;

/// L'instant `delay` après `start`, jamais avant `start` ; `None` au-delà du plus grand instant représentable (l'échéance
/// n'arrive alors jamais). Le calcul ne déborde pas (K8, `kani_sla_no_overflow`).
pub fn deadline(start: Timestamp, delay: Duration) -> Option<Timestamp> {
    start.checked_add(delay).ok()
}

/// Temps restant à partir duquel on avertit qu'une échéance approche (P2-T12a) : voir `SLA_WARNING_*`.
#[must_use]
pub fn warning_lead(delay: Duration) -> Duration {
    (delay / limits::SLA_WARNING_DIVISOR).max(limits::SLA_WARNING_MIN)
}

/// Réglage refusé (P2-T4c).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SlaError {
    #[error("durée hors des bornes permises")]
    OutOfRange,
    #[error("l'objectif de première réponse dépasse celui de résolution")]
    FirstAfterResolution,
}

/// Auto-clôture (irréversible : une demande fermée ne se rouvre jamais) : éteinte tant qu'un réglage ne l'allume pas
/// (revue de la PR 275).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AutoClose {
    #[default]
    Off,
    On,
}

/// Délais de l'auto-résolution et de l'auto-clôture (F-CONV-4), réglables entre les bornes de `limits`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoDelays {
    resolve_after: Duration,
    close_after: Duration,
}

impl Default for AutoDelays {
    fn default() -> Self {
        Self { resolve_after: limits::AUTO_RESOLVE_AFTER, close_after: limits::AUTO_CLOSE_AFTER }
    }
}

impl AutoDelays {
    /// Heures entières : résolution de `AUTO_RESOLVE_MIN_HOURS` à `AUTO_DELAY_MAX_HOURS`, clôture de
    /// `AUTO_CLOSE_MIN_HOURS` à `AUTO_DELAY_MAX_HOURS`.
    pub fn from_hours(resolve: u32, close: u32) -> Result<Self, SlaError> {
        let max = limits::AUTO_DELAY_MAX_HOURS;
        if !(limits::AUTO_RESOLVE_MIN_HOURS..=max).contains(&resolve)
            || !(limits::AUTO_CLOSE_MIN_HOURS..=max).contains(&close)
        {
            return Err(SlaError::OutOfRange);
        }
        Ok(Self { resolve_after: hours(resolve), close_after: hours(close) })
    }

    #[must_use]
    pub fn resolve_after(self) -> Duration {
        self.resolve_after
    }

    #[must_use]
    pub fn close_after(self) -> Duration {
        self.close_after
    }
}

fn hours(n: u32) -> Duration {
    Duration::from_hours(u64::from(n))
}

/// Le statut a atteint son échéance automatique à `now` : en attente du client depuis `delays.resolve_after`, ou
/// résolue depuis `delays.close_after`. Les autres statuts n'en ont pas.
pub fn auto_due(status: &ConversationStatus, now: Timestamp, delays: AutoDelays) -> bool {
    match status {
        ConversationStatus::Pending { since } => deadline(*since, delays.resolve_after).is_some_and(|d| now >= d),
        ConversationStatus::Resolved { at, .. } => deadline(*at, delays.close_after).is_some_and(|d| now >= d),
        _ => false,
    }
}

/// Objectifs d'une priorité (F-SLA-1) : première réponse, puis résolution, comptées depuis l'ouverture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlaTargets {
    first_response: Duration,
    resolution: Duration,
}

impl Default for SlaTargets {
    fn default() -> Self {
        Self { first_response: limits::SLA_FIRST_RESPONSE_DEFAULT, resolution: limits::SLA_RESOLUTION_DEFAULT }
    }
}

impl SlaTargets {
    /// Heures entières de 1 à `SLA_TARGET_MAX_HOURS` ; la première réponse ne vient pas après la résolution.
    pub fn from_hours(first_response: u32, resolution: u32) -> Result<Self, SlaError> {
        let range = 1..=limits::SLA_TARGET_MAX_HOURS;
        if !range.contains(&first_response) || !range.contains(&resolution) {
            return Err(SlaError::OutOfRange);
        }
        if first_response > resolution {
            return Err(SlaError::FirstAfterResolution);
        }
        Ok(Self { first_response: hours(first_response), resolution: hours(resolution) })
    }

    #[must_use]
    pub fn first_response(self) -> Duration {
        self.first_response
    }

    #[must_use]
    pub fn resolution(self) -> Duration {
        self.resolution
    }
}

/// Objectifs de chaque priorité ; par défaut, ceux de `SlaTargets::default` pour toutes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SlaPolicy {
    low: SlaTargets,
    normal: SlaTargets,
    high: SlaTargets,
    urgent: SlaTargets,
}

impl SlaPolicy {
    /// La même politique, avec `targets` pour `priority`.
    #[must_use]
    pub fn with(mut self, priority: Priority, targets: SlaTargets) -> Self {
        match priority {
            Priority::Low => self.low = targets,
            Priority::Normal => self.normal = targets,
            Priority::High => self.high = targets,
            Priority::Urgent => self.urgent = targets,
        }
        self
    }

    #[must_use]
    pub fn targets(&self, priority: Priority) -> SlaTargets {
        match priority {
            Priority::Low => self.low,
            Priority::Normal => self.normal,
            Priority::High => self.high,
            Priority::Urgent => self.urgent,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ac_p2_t12_warning_lead_is_a_quarter_at_least_fifteen_minutes() {
        let minutes = |n: u64| Duration::from_secs(n * 60);
        assert_eq!(warning_lead(Duration::from_hours(24)), Duration::from_hours(6));
        assert_eq!(warning_lead(Duration::from_hours(1)), minutes(15));
        assert_eq!(warning_lead(minutes(64)), minutes(16));
        assert_eq!(warning_lead(minutes(56)), minutes(15));
        assert_eq!(warning_lead(minutes(20)), minutes(15));
    }
}
