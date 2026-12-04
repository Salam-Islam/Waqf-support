//! Version d'une conversation (verrou optimiste, INV-3).

use std::fmt;

use crate::limits;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum VersionError {
    #[error("version hors limites")]
    OutOfRange,
}

/// De 0 à `limits::VERSION_MAX` (colonne `bigint`). Le débordement est une erreur, jamais une panique.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Version(u64);

impl Version {
    pub const INITIAL: Version = Version(0);

    pub fn new(value: u64) -> Result<Self, VersionError> {
        if value <= limits::VERSION_MAX { Ok(Self(value)) } else { Err(VersionError::OutOfRange) }
    }

    /// La version suivante : exactement +1.
    pub fn next(&self) -> Result<Self, VersionError> {
        Self::new(self.0.checked_add(1).ok_or(VersionError::OutOfRange)?)
    }

    #[must_use]
    pub fn get(&self) -> u64 {
        self.0
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}
