//! P2-T4c : objectifs SLA par priorité (F-SLA-1) et délais réglables d'auto-résolution et d'auto-clôture (F-CONV-4).

use std::time::Duration;

use domain::conversation::Priority;
use domain::sla::{AutoDelays, SlaError, SlaPolicy, SlaTargets};

const fn hours(n: u64) -> Duration {
    Duration::from_hours(n)
}

/// F-SLA-1 : par défaut 24 h pour la première réponse et 72 h pour la résolution, pour chaque priorité.
#[test]
fn ac_p2_t4_sla_defaults_24_and_72_hours() {
    let policy = SlaPolicy::default();
    for priority in Priority::ALL {
        let targets = policy.targets(priority);
        assert_eq!((targets.first_response(), targets.resolution()), (hours(24), hours(72)), "{priority:?}");
    }
}

#[test]
fn ac_p2_t4_sla_policy_per_priority() {
    let urgent = SlaTargets::from_hours(4, 24).map_err(|e| format!("{e}"));
    let Ok(urgent) = urgent else { panic!("4 h et 24 h sont permis : {urgent:?}") };
    let policy = SlaPolicy::default().with(Priority::Urgent, urgent);
    assert_eq!(policy.targets(Priority::Urgent), urgent);
    assert_eq!(policy.targets(Priority::Normal), SlaTargets::default(), "les autres priorités gardent leur objectif");
}

#[test]
fn ac_p2_t4_sla_targets_refuse_zero_and_beyond_max() {
    assert_eq!(SlaTargets::from_hours(0, 72), Err(SlaError::OutOfRange));
    assert_eq!(SlaTargets::from_hours(24, 8_761), Err(SlaError::OutOfRange));
    assert!(SlaTargets::from_hours(1, 8_760).is_ok(), "1 h et 8 760 h sont les bornes permises");
}

/// Un objectif de première réponse plus long que celui de résolution est une faute de frappe : refusé.
#[test]
fn ac_p2_t4_sla_targets_refuse_first_after_resolution() {
    assert_eq!(SlaTargets::from_hours(73, 72), Err(SlaError::FirstAfterResolution));
    assert!(SlaTargets::from_hours(72, 72).is_ok());
}

#[test]
fn ac_p2_t4_auto_delays_default_matches_spec() {
    let delays = AutoDelays::default();
    assert_eq!((delays.resolve_after(), delays.close_after()), (hours(168), hours(720)));
}

/// Plancher prudent : un réglage trop court résoudrait ou fermerait en masse au premier passage.
#[test]
fn ac_p2_t4_auto_delays_refuse_below_floor() {
    assert_eq!(AutoDelays::from_hours(23, 720), Err(SlaError::OutOfRange));
    assert_eq!(AutoDelays::from_hours(168, 167), Err(SlaError::OutOfRange));
    let floor = AutoDelays::from_hours(24, 168).map(|d| (d.resolve_after(), d.close_after()));
    assert_eq!(floor, Ok((hours(24), hours(168))));
}

#[test]
fn ac_p2_t4_auto_delays_refuse_beyond_max() {
    assert_eq!(AutoDelays::from_hours(8_761, 720), Err(SlaError::OutOfRange));
    assert_eq!(AutoDelays::from_hours(168, 8_761), Err(SlaError::OutOfRange));
    assert!(AutoDelays::from_hours(8_760, 8_760).is_ok());
}
