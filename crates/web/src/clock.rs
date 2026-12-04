//! Adaptateur de production du port `Clock` : l'horloge du système, en microsecondes UTC.

use std::time::{SystemTime, UNIX_EPOCH};

use domain::Timestamp;
use domain::ports::Clock;

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        let micros = SystemTime::now().duration_since(UNIX_EPOCH).ok().and_then(|d| i64::try_from(d.as_micros()).ok());
        micros.and_then(|m| Timestamp::from_unix_micros(m).ok()).unwrap_or_else(|| {
            tracing::error!("horloge système hors limites");
            // Échec fermé : à l'instant le plus lointain, toute échéance est passée (invitation, enrôlement, session).
            // `EPOCH` ferait au contraire paraître tout valide.
            Timestamp::MAX
        })
    }
}
