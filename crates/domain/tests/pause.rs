//! Durées de « Mettre en pause » (P2-T40a).

use std::time::Duration;

use domain::limits;
use domain::pause::{Pause, Pauses};
use domain::service_settings::{ServiceSettings, SettingError};

/// Une pause tient en heures entières, bornes comprises ; des secondes qui n'en font pas sont refusées.
#[test]
fn ac_p2_t40_pause_is_whole_hours() {
    let max = limits::PAUSE_MAX_HOURS;
    for (hours, kept) in [(0, false), (1, true), (2, true), (max, true), (max + 1, false)] {
        let pause = Pause::from_hours(hours);
        assert_eq!(pause.map(Pause::hours), kept.then_some(hours));
        assert_eq!(Pause::from_secs(u64::from(hours) * 3_600), pause);
    }
    for secs in [1, 3_599, 3_601, 86_401, u64::MAX, (u64::from(u32::MAX) + 2) * 3_600] {
        assert_eq!(Pause::from_secs(secs), None, "{secs}");
    }
    assert_eq!(Pause::from_hours(3).map(Pause::duration), Some(Duration::from_secs(10_800)));
}

/// Sans réglage, les durées d'avant. Le menu va de la plus courte à la plus longue, sans vide ni répétition ; seule
/// l'habituelle est obligatoire.
#[test]
fn ac_p2_t40_pause_menu_bounds_and_default() -> Result<(), SettingError> {
    let hours = |pauses: Pauses| pauses.choices().into_iter().map(Pause::hours).collect::<Vec<_>>();
    let start = Pauses::default();
    assert_eq!((start.values(), start.usual().hours()), ([24, 1, 4, 72, 168], 24));
    assert_eq!(hours(start), [1, 4, 24, 72, 168]);
    assert_eq!(ServiceSettings::default().pauses, start);
    let few = Pauses::from_values([48, 0, 48, 336, 2])?;
    assert_eq!((hours(few), few.usual().hours()), (vec![2, 48, 336], 48));
    assert_eq!(hours(Pauses::from_values([8, 0, 0, 0, 0])?), [8]);
    for (i, field) in Pauses::FIELDS.iter().enumerate() {
        for (value, kept) in
            [(0, i > 0), (1, true), (limits::PAUSE_MAX_HOURS, true), (limits::PAUSE_MAX_HOURS + 1, false)]
        {
            let mut values = start.values();
            values[i] = value;
            let read = Pauses::from_values(values).map(Pauses::values);
            assert_eq!(read, if kept { Ok(values) } else { Err(SettingError::OutOfRange(field.name)) }, "{value}");
        }
    }
    Ok(())
}
