//! Heures calmes d'un agent (P2-T12f2, SPEC F-NOTIF-2) : chaque jour, à l'heure de son fuseau, ses avis de demande
//! attendent la fin de cette plage. Les alertes de sécurité n'attendent jamais. L'heure locale se calcule en base
//! (`store::notices::claim`), qui connaît les fuseaux et l'heure d'été.

use std::fmt;
use std::time::Duration;

use crate::limits;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum QuietHoursError {
    #[error("heure illisible")]
    Time,
    /// Début et fin égaux compris : la plage ferait le tour du jour.
    #[error("heures calmes trop longues")]
    TooLong,
    #[error("fuseau horaire illisible")]
    Zone,
}

/// Une heure du jour, à la minute, `HH:MM` de 00:00 à 23:59.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockTime {
    hour: u16,
    minute: u16,
}

impl ClockTime {
    pub fn parse(text: &str) -> Result<Self, QuietHoursError> {
        let two = |part: &str, below: u16| {
            (part.len() == 2 && part.bytes().all(|b| b.is_ascii_digit()))
                .then(|| part.parse().ok().filter(|n| *n < below))
                .flatten()
                .ok_or(QuietHoursError::Time)
        };
        let (hour, minute) = text.split_once(':').ok_or(QuietHoursError::Time)?;
        Ok(Self { hour: two(hour, 24)?, minute: two(minute, 60)? })
    }

    fn minutes(self) -> u16 {
        self.hour * 60 + self.minute
    }
}

impl fmt::Display for ClockTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.hour, self.minute)
    }
}

/// De `from` (comprise) à `until` (non comprise), le lendemain si `until` est plus tôt ; `QUIET_HOURS_MAX` au plus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuietHours {
    from: ClockTime,
    until: ClockTime,
    zone: String,
}

impl QuietHours {
    /// `zone` : nom IANA (`Europe/Paris`). Sa forme seule est vérifiée ici, son existence l'est en base.
    pub fn parse(from: &str, until: &str, zone: &str) -> Result<Self, QuietHoursError> {
        const DAY: u16 = 24 * 60;
        let (from, until) = (ClockTime::parse(from)?, ClockTime::parse(until)?);
        let after = if until.minutes() > from.minutes() { 0 } else { DAY };
        let minutes = until.minutes() + after - from.minutes();
        if Duration::from_mins(u64::from(minutes)) > limits::QUIET_HOURS_MAX {
            return Err(QuietHoursError::TooLong);
        }
        let named = |b: u8| b.is_ascii_alphanumeric() || b"/_+-".contains(&b);
        if zone.is_empty() || zone.len() > limits::TIME_ZONE_MAX_BYTES || !zone.bytes().all(named) {
            return Err(QuietHoursError::Zone);
        }
        Ok(Self { from, until, zone: zone.to_owned() })
    }

    #[must_use]
    pub fn from(&self) -> ClockTime {
        self.from
    }

    #[must_use]
    pub fn until(&self) -> ClockTime {
        self.until
    }

    #[must_use]
    pub fn zone(&self) -> &str {
        &self.zone
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ac_p2_t12_quiet_hours_are_bounded() {
        let parse = |from, until| QuietHours::parse(from, until, "Europe/Paris");
        for (from, until) in [("22:00", "07:00"), ("00:00", "16:00"), ("16:00", "08:00"), ("23:59", "00:00")] {
            let hours = parse(from, until);
            assert_eq!(hours.map(|h| (h.from().to_string(), h.until().to_string())), Ok((from.into(), until.into())));
        }
        for (from, until) in
            [("00:00", "16:01"), ("16:00", "08:01"), ("09:00", "09:00"), ("00:00", "00:00"), ("08:00", "07:59")]
        {
            assert_eq!(parse(from, until), Err(QuietHoursError::TooLong), "{from} {until}");
        }
        for time in ["", "7:00", "24:00", "12:60", "12:5", "+1:00", "12:00:00", "1200", "aa:00", "٠٧:٠٠"] {
            assert_eq!(parse(time, "07:00"), Err(QuietHoursError::Time), "{time}");
            assert_eq!(parse("22:00", time), Err(QuietHoursError::Time), "{time}");
        }
    }

    #[test]
    fn ac_p2_t12_quiet_zone_has_the_form_of_a_name() {
        let zone = |name: &str| QuietHours::parse("22:00", "07:00", name).map(|h| h.zone().to_owned());
        let longest = "A".repeat(limits::TIME_ZONE_MAX_BYTES);
        for name in ["UTC", "Africa/Porto-Novo", "America/Port_of_Spain", "Etc/GMT+3", &longest] {
            assert_eq!(zone(name), Ok(name.to_owned()));
        }
        for name in ["", "Europe Paris", "Europe/Paris'", "<-03>3", "é", &format!("{longest}A")] {
            assert_eq!(zone(name), Err(QuietHoursError::Zone), "{name}");
        }
    }
}
