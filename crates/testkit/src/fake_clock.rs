//! Horloge contrôlable pour les tests.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use domain::ports::Clock;
use domain::{Timestamp, TimestampError};

/// Heure simulée, partageable entre threads (`&self` partout). Elle reste toujours dans les bornes de `Timestamp`.
pub struct FakeClock {
    now: Mutex<Timestamp>,
}

impl FakeClock {
    #[must_use]
    pub fn new(start: Timestamp) -> Self {
        Self { now: Mutex::new(start) }
    }

    pub fn set(&self, instant: Timestamp) {
        *self.now.lock().unwrap_or_else(PoisonError::into_inner) = instant;
    }

    /// Avance l'heure et la renvoie. Si l'avance sortirait des bornes, l'heure ne change pas.
    pub fn advance(&self, delta: Duration) -> Result<Timestamp, TimestampError> {
        let mut now = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        *now = now.checked_add(delta)?;
        Ok(*now)
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Timestamp {
        *self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
