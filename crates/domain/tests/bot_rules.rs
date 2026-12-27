//! P5-T17 : protections de la mise en ligne du bot réglées par le propriétaire (domaine pur).

use domain::bot_rules::SecondPersonPolicy::{Always, Never, Risky, RiskyAgents};
use domain::bot_rules::{BotRules, KeyLockout, Schedule, SecondPersonPolicy};
use domain::{Role, Timestamp, limits};
use proptest::prelude::*;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const HOUR: i64 = 3_600_000_000;

fn at(hours: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(hours * HOUR)?)
}

fn rules(hours: u32, second: SecondPersonPolicy) -> R<BotRules> {
    Ok(BotRules { lockout: KeyLockout::from_hours(hours).ok_or("durée")?, second })
}

#[test]
fn ac_p5_t17_defaults_do_not_move() -> R {
    assert_eq!(BotRules::default(), rules(24, Risky)?);
    for hours in [0, 169] {
        assert_eq!(KeyLockout::from_hours(hours), None);
    }
    for hours in [1, 168] {
        let lockout = KeyLockout::from_hours(hours).ok_or("borne")?;
        assert_eq!((lockout.hours(), lockout.duration().as_secs()), (hours, u64::from(hours) * 3_600));
    }
    Ok(())
}

#[test]
fn ac_p5_t17_who_publishes_alone() {
    let asked = |policy: SecondPersonPolicy, role| (policy.asks(role, true), policy.asks(role, false));
    for role in [Role::Viewer, Role::Agent, Role::Admin, Role::Owner] {
        assert_eq!(asked(Never, role), (false, false));
        assert_eq!(asked(Risky, role), (true, false));
        assert_eq!(asked(Always, role), (true, true));
        let leads = matches!(role, Role::Admin | Role::Owner);
        assert_eq!(asked(RiskyAgents, role), (!leads, false), "{role:?}");
    }
}

#[test]
fn ac_p5_t17_policy_has_four_exact_spellings() {
    let names = SecondPersonPolicy::ALL.map(SecondPersonPolicy::as_str);
    assert_eq!(names, ["always", "risky", "risky_agents", "never"]);
    assert_eq!(names.map(SecondPersonPolicy::parse), SecondPersonPolicy::ALL.map(Some));
    for wrong in ["", "Risky", "agents", " never"] {
        assert_eq!(SecondPersonPolicy::parse(wrong), None, "{wrong}");
    }
}

/// Assouplir attend 24 heures à la microseconde près ; resserrer vaut tout de suite.
#[test]
fn ac_p5_t17_loosening_waits_tightening_does_not() -> R {
    let start = Schedule { current: rules(24, Risky)?, next: None };
    let loose = start.ask(rules(1, Never)?, at(100)?)?;
    assert_eq!(loose, Schedule { current: rules(24, Risky)?, next: Some((rules(1, Never)?, at(124)?)) });
    let just_before = Timestamp::from_unix_micros(124 * HOUR - 1)?;
    assert_eq!(loose.in_force(just_before), rules(24, Risky)?);
    assert_eq!(loose.in_force(at(124)?), rules(1, Never)?);
    assert_eq!(loose.settled(at(124)?), Schedule { current: rules(1, Never)?, next: None });

    let tight = loose.settled(at(124)?).ask(rules(48, Always)?, at(125)?)?;
    assert_eq!(tight, Schedule { current: rules(48, Always)?, next: None });
    // Un réglage resserré et l'autre assoupli : chacun à son heure.
    let mixed = start.ask(rules(48, RiskyAgents)?, at(100)?)?;
    assert_eq!(mixed, Schedule { current: rules(48, Risky)?, next: Some((rules(48, RiskyAgents)?, at(124)?)) });
    Ok(())
}

#[test]
fn ac_p5_t17_asking_again_keeps_the_date_and_cancel_keeps_the_rules() -> R {
    let start = Schedule { current: rules(24, Risky)?, next: None };
    assert_eq!(start.ask(start.current, at(100)?)?, start);
    let waiting = start.ask(rules(1, Risky)?, at(100)?)?;
    assert_eq!(waiting.ask(rules(1, Risky)?, at(110)?)?, waiting);
    // Demander encore plus souple recommence l'attente pour tout.
    let more = waiting.ask(rules(1, Never)?, at(110)?)?;
    assert_eq!(more, Schedule { current: start.current, next: Some((rules(1, Never)?, at(134)?)) });
    // Revenir aux règles en vigueur retire l'attente.
    assert_eq!(waiting.ask(start.current, at(110)?)?, start);
    assert_eq!(waiting.cancel(at(110)?), start);
    assert_eq!(waiting.cancel(at(124)?), Schedule { current: rules(1, Risky)?, next: None });
    Ok(())
}

fn any_rules() -> impl Strategy<Value = BotRules> {
    let lockout = limits::BOT_KEY_LOCKOUT_MIN_HOURS..=limits::BOT_KEY_LOCKOUT_MAX_HOURS;
    (lockout, prop::sample::select(SecondPersonPolicy::ALL.to_vec()))
        .prop_map(|(hours, second)| BotRules { lockout: KeyLockout::from_hours(hours).unwrap_or_default(), second })
}

proptest! {
    /// Quoi qu'un compte demande, et autant de fois qu'il veut, aucune protection ne baisse avant 24 heures.
    #[test]
    fn ac_p5_t17_nothing_loosens_within_the_notice(
        current in any_rules(),
        asked in prop::collection::vec((any_rules(), 0..24i64), 1..8),
    ) {
        let mut schedule = Schedule { current, next: None };
        let mut asked = asked;
        asked.sort_by_key(|(_, hour)| *hour);
        for (wanted, hour) in asked {
            let now = Timestamp::from_unix_micros((1_000 + hour) * HOUR)?;
            schedule = schedule.ask(wanted, now)?;
            let force = schedule.in_force(Timestamp::from_unix_micros(1_024 * HOUR - 1)?);
            prop_assert!(force.lockout >= current.lockout && force.second >= current.second);
        }
    }
}
