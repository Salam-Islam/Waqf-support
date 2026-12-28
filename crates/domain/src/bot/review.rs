//! Revue du bot (P5-T8b3b, BOT §13, V5) : un rédacteur relit « À faire » à intervalle réglé par l'organisation, puis dit que c'est fait.

use std::time::Duration;

use crate::service_settings::{BOT_REVIEW, SettingError};
use crate::timestamp::TimestampError;
use crate::{Timestamp, limits};

/// Jours entre deux revues ; 0 : jamais.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewEvery(u32);

impl Default for ReviewEvery {
    fn default() -> Self {
        Self(BOT_REVIEW.proposed)
    }
}

impl ReviewEvery {
    pub fn from_days(days: u32) -> Result<Self, SettingError> {
        BOT_REVIEW.check(days)?;
        Ok(Self(days))
    }

    #[must_use]
    pub fn days(self) -> u32 {
        self.0
    }

    /// Où en est la revue. `last` : la dernière faite, sinon la première mise en ligne ; `None` : rien n'a encore été mis en ligne.
    pub fn standing(self, last: Option<Timestamp>, now: Timestamp) -> Result<Standing, TimestampError> {
        if self.0 == 0 {
            return Ok(Standing::Off);
        }
        let Some(last) = last else { return Ok(Standing::First) };
        let since = last.checked_add(Duration::from_hours(u64::from(self.0) * 24))?;
        let [first, second] = limits::BOT_REVIEW_REMINDERS;
        Ok(if now < since {
            Standing::Next(since)
        } else if now < since.checked_add(first)? {
            Standing::Due(since, Late::No)
        } else if now < since.checked_add(second)? {
            Standing::Due(since, Late::Week)
        } else {
            Standing::Due(since, Late::Fortnight)
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// L'organisation n'en veut pas.
    Off,
    /// Rien à relire encore.
    First,
    /// La prochaine, à partir de cette date.
    Next(Timestamp),
    /// À faire depuis cette date.
    Due(Timestamp, Late),
}

/// Les rappels : à 7 puis à 14 jours de retard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Late {
    No,
    Week,
    Fortnight,
}
