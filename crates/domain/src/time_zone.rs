//! Fuseau horaire par son nom IANA (`Europe/Paris`). Sa forme seule est vérifiée ici ; la base connaît les fuseaux et l'heure
//! d'été, et dit s'il existe.

use crate::limits;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeZone(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("fuseau horaire illisible")]
pub struct TimeZoneError;

impl Default for TimeZone {
    fn default() -> Self {
        Self("UTC".to_owned())
    }
}

impl TimeZone {
    pub fn parse(name: &str) -> Result<Self, TimeZoneError> {
        let named = |b: u8| b.is_ascii_alphanumeric() || b"/_+-".contains(&b);
        if name.is_empty() || name.len() > limits::TIME_ZONE_MAX_BYTES || !name.bytes().all(named) {
            return Err(TimeZoneError);
        }
        Ok(Self(name.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Le nom tel qu'il s'écrit pour une personne : `America/Los Angeles`.
    #[must_use]
    pub fn spoken(&self) -> String {
        self.0.replace('_', " ")
    }
}
