//! P1-T8d : heure relative de la liste de l'inbox (fonction pure, aucune horloge système).

use domain::inbox::{RelativeTime, relative_time, utc_day};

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
