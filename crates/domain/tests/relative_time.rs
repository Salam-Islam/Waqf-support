//! P1-T8d : heure relative de la liste de l'inbox (fonction pure, aucune horloge système).

use domain::inbox::{RelativeTime, relative_time, utc_date, utc_day};

const SECOND: i64 = 1_000_000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
/// Un instant de référence : 2026-12-07 12:00:00 UTC (jour 20 794 depuis l'epoch).
const NOW: i64 = 20_794 * DAY + 12 * HOUR;

#[test]
fn ac_p1_t8d_relative_time() {
    for (age, expected) in [
        (0, RelativeTime::Now),
        (59 * SECOND, RelativeTime::Now),
        (60 * SECOND, RelativeTime::Minutes(1)),
        (12 * MINUTE, RelativeTime::Minutes(12)),
        (59 * MINUTE + 59 * SECOND, RelativeTime::Minutes(59)),
        (60 * MINUTE, RelativeTime::Hours(1)),
        (3 * HOUR + 30 * MINUTE, RelativeTime::Hours(3)),
        (23 * HOUR + 59 * MINUTE, RelativeTime::Hours(23)),
    ] {
        assert_eq!(relative_time(NOW - age, NOW), expected, "il y a {age} µs");
    }
    // 24 h pile : la veille si le jour UTC précédent, sinon la date.
    assert_eq!(relative_time(NOW - 24 * HOUR, NOW), RelativeTime::Yesterday);
    assert_eq!(relative_time(NOW - 36 * HOUR, NOW), RelativeTime::Yesterday, "hier 00 h 00");
    assert_eq!(relative_time(NOW - 36 * HOUR - 1, NOW), RelativeTime::Date, "avant-hier 23 h 59");
    assert_eq!(relative_time(NOW - 40 * DAY, NOW), RelativeTime::Date);
    // Moins de 24 h mais la veille au calendrier : l'heure écoulée prime (« 2 h »), jamais « hier ».
    let just_after_midnight = 20_794 * DAY + HOUR;
    assert_eq!(relative_time(just_after_midnight - 2 * HOUR, just_after_midnight), RelativeTime::Hours(2));
    // Un instant futur (horloges décalées) est traité comme « à l'instant ».
    assert_eq!(relative_time(NOW + 5 * MINUTE, NOW), RelativeTime::Now);
    assert_eq!(relative_time(NOW + 3 * DAY, NOW), RelativeTime::Now);
    // Extrêmes : aucune panique.
    assert_eq!(relative_time(i64::MIN, i64::MAX), RelativeTime::Date);
    assert_eq!(relative_time(i64::MAX, i64::MIN), RelativeTime::Now);
}

#[test]
fn ac_p1_t8d_utc_day_floors_before_epoch() {
    assert_eq!(utc_day(0), 0);
    assert_eq!(utc_day(DAY - 1), 0);
    assert_eq!(utc_day(DAY), 1);
    assert_eq!(utc_day(-1), -1);
}

/// Date `AAAA-MM-JJ` (UTC) de la dernière vérification d'une réponse (P1-T12c3).
#[test]
fn ac_p1_t12_utc_date_known_days() {
    assert_eq!(utc_date(0), (1970, 1, 1));
    assert_eq!(utc_date(-1), (1969, 12, 31));
    assert_eq!(utc_date(1_796_000_000_000_000), (2026, 11, 30));
    assert_eq!(utc_date(951_782_400 * 1_000_000), (2000, 2, 29));
    assert_eq!(utc_date(4_107_542_400 * 1_000_000), (2100, 3, 1));
    assert_eq!(utc_date(-62_135_596_800 * 1_000_000), (1, 1, 1));
}

/// Jour après jour sur huit siècles : chaque date suit la précédente (fin de mois, février, années séculaires).
#[test]
fn ac_p1_t12_utc_date_follows_calendar() {
    let lengths = |year: i64| {
        let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
        [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
    };
    let mut previous = utc_date(-200 * 366 * DAY);
    for day in (-200 * 366 + 1)..(600 * 366) {
        let date = utc_date(day * DAY + DAY / 2);
        let (y, m, d) = previous;
        let last = lengths(y).get(usize::try_from(m - 1).unwrap_or(0)).copied().unwrap_or(0);
        let expected = if d < last {
            (y, m, d + 1)
        } else if m < 12 {
            (y, m + 1, 1)
        } else {
            (y + 1, 1, 1)
        };
        assert_eq!(date, expected, "jour {day}");
        previous = date;
    }
}
