//! Échéances (P2-T4, F-CONV-4) : un départ plus une durée écoulée en UTC, sans calendrier ni fuseau horaire.

use std::time::Duration;

use crate::conversation::ConversationStatus;
use crate::limits;
use crate::timestamp::Timestamp;

/// L'instant `delay` après `start`, jamais avant `start` ; `None` au-delà du plus grand instant représentable (l'échéance
/// n'arrive alors jamais). Le calcul ne déborde pas (K8, `kani_sla_no_overflow`).
pub fn deadline(start: Timestamp, delay: Duration) -> Option<Timestamp> {
    start.checked_add(delay).ok()
}

/// Le statut a atteint son échéance automatique à `now` : en attente du client depuis `AUTO_RESOLVE_AFTER`, ou
/// résolue depuis `AUTO_CLOSE_AFTER`. Les autres statuts n'en ont pas.
pub fn auto_due(status: &ConversationStatus, now: Timestamp) -> bool {
    match status {
        ConversationStatus::Pending { since } => deadline(*since, limits::AUTO_RESOLVE_AFTER).is_some_and(|d| now >= d),
        ConversationStatus::Resolved { at, .. } => deadline(*at, limits::AUTO_CLOSE_AFTER).is_some_and(|d| now >= d),
        _ => false,
    }
}
