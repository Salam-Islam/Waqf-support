//! « Mettre en pause » (P1-T20b) : une durée en heures entières, et celles que l'organisation propose (P2-T40a).

use std::time::Duration;

use crate::limits;
use crate::service_settings::{Field, SettingError};

/// Une pause d'une heure à `limits::PAUSE_MAX_HOURS`. Une durée retirée du menu reste valable : une page déjà ouverte ou une
/// réponse type peut encore la porter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pause(u32);

impl Pause {
    #[must_use]
    pub fn from_hours(hours: u32) -> Option<Self> {
        (1..=limits::PAUSE_MAX_HOURS).contains(&hours).then_some(Self(hours))
    }

    /// Des secondes, si elles font un nombre entier d'heures.
    #[must_use]
    pub fn from_secs(secs: u64) -> Option<Self> {
        let hours = u32::try_from(secs / 3_600).ok().filter(|_| secs.is_multiple_of(3_600))?;
        Self::from_hours(hours)
    }

    #[must_use]
    pub fn hours(self) -> u32 {
        self.0
    }

    #[must_use]
    pub fn duration(self) -> Duration {
        Duration::from_hours(u64::from(self.0))
    }
}

/// Les durées du menu : l'habituelle (touche z), puis quatre autres au plus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pauses([u32; 5]);

impl Default for Pauses {
    fn default() -> Self {
        Self(Self::FIELDS.map(|field| field.proposed))
    }
}

impl Pauses {
    pub const FIELDS: [Field; 5] = [
        Field::new("pause_usual_hours", 1, limits::PAUSE_MAX_HOURS, 24),
        Field::or_never("pause_2_hours", 1, limits::PAUSE_MAX_HOURS, 1),
        Field::or_never("pause_3_hours", 1, limits::PAUSE_MAX_HOURS, 4),
        Field::or_never("pause_4_hours", 1, limits::PAUSE_MAX_HOURS, 72),
        Field::or_never("pause_5_hours", 1, limits::PAUSE_MAX_HOURS, 168),
    ];

    pub fn from_values(values: [u32; 5]) -> Result<Self, SettingError> {
        Self::FIELDS.iter().zip(values).try_for_each(|(field, value)| field.check(value))?;
        Ok(Self(values))
    }

    #[must_use]
    pub fn values(self) -> [u32; 5] {
        self.0
    }

    #[must_use]
    pub fn usual(self) -> Pause {
        let [usual, ..] = self.0;
        Pause(usual)
    }

    /// Le menu : de la plus courte à la plus longue, chacune une fois.
    #[must_use]
    pub fn choices(self) -> Vec<Pause> {
        let mut choices: Vec<Pause> = self.0.into_iter().filter_map(Pause::from_hours).collect();
        choices.sort_unstable();
        choices.dedup();
        choices
    }
}
