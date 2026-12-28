//! P5-T8b3b (BOT §13) : où en est la revue du bot.

use std::time::Duration;

use domain::bot::review::{Late, ReviewEvery, Standing};
use domain::service_settings::SettingError;
use domain::{Timestamp, limits};

type R = Result<(), Box<dyn std::error::Error>>;

/// À faire à la date, rappelée à 7 puis 14 jours de retard, à la microseconde.
#[test]
fn ac_p5_t8_review_is_due_then_late() -> R {
    const DAY: Duration = Duration::from_hours(24);
    let last = Timestamp::from_unix_micros(1_796_205_600_000_000)?;
    let every = ReviewEvery::from_days(30)?;
    let due = last.checked_add(DAY * 30)?;
    let just = Duration::from_micros(1);
    for (now, wanted) in [
        (last, Standing::Next(due)),
        (due.checked_sub(just)?, Standing::Next(due)),
        (due, Standing::Due(due, Late::No)),
        (due.checked_add(DAY * 7)?.checked_sub(just)?, Standing::Due(due, Late::No)),
        (due.checked_add(DAY * 7)?, Standing::Due(due, Late::Week)),
        (due.checked_add(DAY * 14)?.checked_sub(just)?, Standing::Due(due, Late::Week)),
        (due.checked_add(DAY * 14)?, Standing::Due(due, Late::Fortnight)),
    ] {
        assert_eq!(every.standing(Some(last), now)?, wanted);
    }
    assert_eq!(every.standing(None, last)?, Standing::First);
    let never = ReviewEvery::from_days(0)?;
    assert_eq!((never.standing(None, due)?, never.standing(Some(last), due)?), (Standing::Off, Standing::Off));
    Ok(())
}

/// Un réglage de l'organisation : de 7 à 366 jours, ou jamais ; 30 sans choix.
#[test]
fn ac_p5_t8_review_interval_is_bounded() -> R {
    assert_eq!(ReviewEvery::default().days(), 30);
    for days in [0, 7, 366] {
        assert_eq!(ReviewEvery::from_days(days)?.days(), days);
    }
    for days in [1, 6, 367] {
        assert_eq!(ReviewEvery::from_days(days), Err(SettingError::OutOfRange("bot_review_days")));
    }
    assert_eq!(limits::BOT_REVIEW_ONCE, Duration::from_hours(1));
    assert_eq!(limits::BOT_REVIEW_REMINDERS, [7, 14].map(|days| Duration::from_hours(days * 24)));
    Ok(())
}
