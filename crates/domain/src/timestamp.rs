//! Instant en microsecondes UTC. Seulement des durées écoulées : aucun calcul de calendrier ici
//! (affichage et fuseau d'une mosquée passeront par la crate `time`, aux frontières).

use std::time::Duration;

use crate::limits;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TimestampError {
    #[error("horodatage hors limites")]
    OutOfRange,
}

/// Microsecondes depuis le 1ᵉʳ janvier 1970 UTC, entre `limits::TIMESTAMP_MIN_UNIX_MICROS` et `limits::TIMESTAMP_MAX_UNIX_MICROS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Timestamp(i64);

impl Timestamp {
    /// 1ᵉʳ janvier 1970 à 0 h UTC, le plus petit instant représentable.
    pub const EPOCH: Timestamp = Timestamp(limits::TIMESTAMP_MIN_UNIX_MICROS);
    /// Plus grand instant représentable (9999-12-31T23:59:59.999999 UTC).
    pub const MAX: Timestamp = Timestamp(limits::TIMESTAMP_MAX_UNIX_MICROS);

    pub fn from_unix_micros(micros: i64) -> Result<Self, TimestampError> {
        if (limits::TIMESTAMP_MIN_UNIX_MICROS..=limits::TIMESTAMP_MAX_UNIX_MICROS).contains(&micros) {
            Ok(Self(micros))
        } else {
            Err(TimestampError::OutOfRange)
        }
    }

    #[must_use]
    pub fn as_unix_micros(&self) -> i64 {
        self.0
    }

    /// Ajoute une durée écoulée (tronquée à la microseconde).
    pub fn checked_add(&self, delta: Duration) -> Result<Self, TimestampError> {
        let micros = i64::try_from(delta.as_micros()).map_err(|_| TimestampError::OutOfRange)?;
        Self::from_unix_micros(self.0.checked_add(micros).ok_or(TimestampError::OutOfRange)?)
    }

    /// Retranche une durée écoulée (tronquée à la microseconde).
    pub fn checked_sub(&self, delta: Duration) -> Result<Self, TimestampError> {
        let micros = i64::try_from(delta.as_micros()).map_err(|_| TimestampError::OutOfRange)?;
        Self::from_unix_micros(self.0.checked_sub(micros).ok_or(TimestampError::OutOfRange)?)
    }

    /// Temps écoulé depuis `earlier`, ou `None` si `earlier` est postérieur.
    #[must_use]
    pub fn duration_since(&self, earlier: Timestamp) -> Option<Duration> {
        let micros = self.0.checked_sub(earlier.0)?;
        u64::try_from(micros).ok().map(Duration::from_micros)
    }
}
