//! Protections de la mise en ligne du bot que le propriétaire règle depuis l'application (P5-T17, SECURITY §4bis) : quand
//! l'accord d'une deuxième personne est demandé, jamais par défaut (P5-T17c), et le délai de sécurité, une option éteinte par
//! défaut (P5-T17b). Cochée, elle bloque un compte qui vient de changer (G6) et fait attendre un assouplissement aussi longtemps, le temps qu'un
//! administrateur prévenu l'annule. Éteinte, rien n'attend. Resserrer vaut toujours tout de suite.

use std::time::Duration;

use crate::limits;
use crate::role::Role;
use crate::timestamp::{Timestamp, TimestampError};

/// Quand demander l'accord d'une deuxième personne, du plus souple au plus strict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum SecondPersonPolicy {
    #[default]
    Never,
    /// Changements à risque d'un agent ; un administrateur ou un propriétaire publie seul.
    RiskyAgents,
    /// Changements à risque seulement (`bot::graph::second_person`).
    Risky,
    Always,
}

impl SecondPersonPolicy {
    pub const ALL: [Self; 4] = [Self::Always, Self::Risky, Self::RiskyAgents, Self::Never];

    /// Nom dans la configuration du serveur, en base et au journal.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::RiskyAgents => "risky_agents",
            Self::Risky => "risky",
            Self::Always => "always",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|policy| policy.as_str() == value)
    }

    /// Faut-il un accord pour que cette personne mette en ligne ? `risky` : le changement est à risque.
    #[must_use]
    pub fn asks(self, author: Role, risky: bool) -> bool {
        match self {
            Self::Never => false,
            Self::RiskyAgents => risky && !matches!(author, Role::Admin | Role::Owner),
            Self::Risky => risky,
            Self::Always => true,
        }
    }
}

/// Durée du délai de sécurité quand il est coché (G6), en heures entières.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct KeyLockout(u32);

impl KeyLockout {
    /// `None` hors de `BOT_KEY_LOCKOUT_MIN_HOURS..=BOT_KEY_LOCKOUT_MAX_HOURS`.
    #[must_use]
    pub fn from_hours(hours: u32) -> Option<Self> {
        (limits::BOT_KEY_LOCKOUT_MIN_HOURS..=limits::BOT_KEY_LOCKOUT_MAX_HOURS).contains(&hours).then_some(Self(hours))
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

/// La durée proposée à l'écran, jamais appliquée d'elle-même.
impl Default for KeyLockout {
    fn default() -> Self {
        Self(limits::BOT_KEY_LOCKOUT_HOURS)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BotRules {
    /// `None` : aucune attente.
    pub lockout: Option<KeyLockout>,
    pub second: SecondPersonPolicy,
}

impl BotRules {
    /// La plus stricte des deux valeurs, réglage par réglage.
    fn strictest(self, other: Self) -> Self {
        Self { lockout: self.lockout.max(other.lockout), second: self.second.max(other.second) }
    }
}

/// Les règles gardées, et celles qui les remplaceront à une date déjà fixée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Schedule {
    pub current: BotRules,
    pub next: Option<(BotRules, Timestamp)>,
}

impl Schedule {
    #[must_use]
    pub fn in_force(self, now: Timestamp) -> BotRules {
        self.settled(now).current
    }

    /// Le même état, un changement arrivé à sa date étant devenu la règle.
    #[must_use]
    pub fn settled(self, now: Timestamp) -> Self {
        match self.next {
            Some((rules, at)) if at <= now => Self { current: rules, next: None },
            _ => self,
        }
    }

    /// Les dernières règles demandées : celles qui attendent, sinon celles en vigueur.
    #[must_use]
    pub fn asked(self) -> BotRules {
        self.next.map_or(self.current, |(rules, _)| rules)
    }

    /// Demande `wanted` : ce qui resserre vaut tout de suite, ce qui assouplit attend le délai en vigueur, ou vaut
    /// aussi tout de suite s'il n'y en a pas. Redemander ce qui attend déjà ne change pas sa date.
    pub fn ask(self, wanted: BotRules, now: Timestamp) -> Result<Self, TimestampError> {
        let settled = self.settled(now);
        if settled.asked() == wanted {
            return Ok(settled);
        }
        let current = settled.current.strictest(wanted);
        match settled.current.lockout {
            Some(delay) if current != wanted => {
                Ok(Self { current, next: Some((wanted, now.checked_add(delay.duration())?)) })
            }
            _ => Ok(Self { current: wanted, next: None }),
        }
    }

    /// Abandonne le changement qui attend ; les règles en vigueur restent.
    #[must_use]
    pub fn cancel(self, now: Timestamp) -> Self {
        Self { current: self.in_force(now), next: None }
    }
}
