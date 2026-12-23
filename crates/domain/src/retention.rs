//! Durées de conservation (P2-T8b4, SPEC F-GDPR-1). Une durée absente veut dire « jamais supprimé ». Sans réglage du
//! tout, la tâche ne tourne pas.

use std::time::Duration;

use crate::limits;

/// Compter ce qui serait supprimé, ou supprimer. Toujours écrit dans la configuration : aucun défaut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetentionMode {
    Count,
    Delete,
}

impl RetentionMode {
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "count" => Some(Self::Count),
            "delete" => Some(Self::Delete),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RetentionError {
    #[error("durée de conservation hors des bornes")]
    OutOfRange,
    #[error("aucune durée de conservation donnée")]
    Empty,
}

/// Durées réglées : brut des emails depuis la réception, fichiers envoyés depuis la clôture de la demande.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetentionPolicy {
    mode: RetentionMode,
    raw: Option<Duration>,
    sent_files: Option<Duration>,
}

impl RetentionPolicy {
    /// En jours, entre les bornes de `limits` ; au moins une durée.
    pub fn from_days(mode: RetentionMode, raw: Option<u32>, sent_files: Option<u32>) -> Result<Self, RetentionError> {
        if raw.is_none() && sent_files.is_none() {
            return Err(RetentionError::Empty);
        }
        Ok(Self {
            mode,
            raw: raw.map(|n| days(n, limits::RAW_RETENTION_MIN_DAYS)).transpose()?,
            sent_files: sent_files.map(|n| days(n, limits::SENT_FILE_RETENTION_MIN_DAYS)).transpose()?,
        })
    }

    #[must_use]
    pub fn mode(self) -> RetentionMode {
        self.mode
    }

    #[must_use]
    pub fn raw(self) -> Option<Duration> {
        self.raw
    }

    #[must_use]
    pub fn sent_files(self) -> Option<Duration> {
        self.sent_files
    }
}

fn days(n: u32, min: u32) -> Result<Duration, RetentionError> {
    if !(min..=limits::RETENTION_MAX_DAYS).contains(&n) {
        return Err(RetentionError::OutOfRange);
    }
    Ok(Duration::from_hours(u64::from(n) * 24))
}
