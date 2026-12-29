//! Fuseau horaire de l'organisation (P2-T40a).

use domain::limits;
use domain::time_zone::{TimeZone, TimeZoneError};

#[test]
fn ac_p2_t40_zone_name_is_bounded() -> Result<(), TimeZoneError> {
    assert_eq!(TimeZone::default().as_str(), "UTC");
    for good in ["UTC", "Europe/Paris", "America/Port-au-Prince", "Etc/GMT+1", "a"] {
        assert_eq!(TimeZone::parse(good)?.as_str(), good);
    }
    assert_eq!(TimeZone::parse("America/Los_Angeles")?.spoken(), "America/Los Angeles");
    let long = "a".repeat(limits::TIME_ZONE_MAX_BYTES);
    assert!(TimeZone::parse(&long).is_ok());
    for bad in ["", "Europe Paris", "Europe/Paris'", "é", &format!("{long}a")] {
        assert_eq!(TimeZone::parse(bad), Err(TimeZoneError), "{bad:?}");
    }
    Ok(())
}
