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
    Ok(BotRules { lockout: Some(KeyLockout::from_hours(hours).ok_or("durée")?), second })
}

/// Case du délai décochée.
fn no_wait(second: SecondPersonPolicy) -> BotRules {
    BotRules { lockout: None, second }
}

#[test]
fn ac_p5_t17_no_wait_unless_asked() -> R {
    assert_eq!(BotRules::default(), no_wait(Never), "ni attente, ni deuxième personne (P5-T17c)");
    assert_eq!(KeyLockout::default().hours(), 24, "durée proposée");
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

/// Sans délai, tout changement vaut tout de suite, dans les deux sens ; cocher le délai aussi.
#[test]
fn ac_p5_t17_without_delay_nothing_waits() -> R {
    let start = Schedule { current: no_wait(Always), next: None };
    for wanted in [no_wait(Never), no_wait(RiskyAgents), rules(24, Never)?, rules(168, Always)?] {
        assert_eq!(start.ask(wanted, at(100)?)?, Schedule { current: wanted, next: None }, "{wanted:?}");
    }
    Ok(())
}

/// Délai coché : le décocher, le raccourcir ou assouplir l'accord attend le délai en vigueur, ni plus ni moins.
#[test]
fn ac_p5_t17_the_chosen_delay_is_the_wait() -> R {
    for hours in [1, 48, 168] {
        let start = Schedule { current: rules(hours, Risky)?, next: None };
        let off = start.ask(no_wait(Risky), at(100)?)?;
        let end = at(100 + i64::from(hours))?;
        assert_eq!(off, Schedule { current: start.current, next: Some((no_wait(Risky), end)) });
        assert_eq!(off.in_force(Timestamp::from_unix_micros(end.as_unix_micros() - 1)?), start.current);
        assert_eq!(off.in_force(end), no_wait(Risky));
    }
    Ok(())
}

/// Délai de 24 heures coché : assouplir attend à la microseconde près ; resserrer vaut tout de suite.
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
    (prop::option::of(lockout), prop::sample::select(SecondPersonPolicy::ALL.to_vec()))
        .prop_map(|(hours, second)| BotRules { lockout: hours.and_then(KeyLockout::from_hours), second })
}

proptest! {
    /// Délai coché : quoi qu'un compte demande, et autant de fois qu'il veut, aucune protection ne baisse avant sa fin. Sans
    /// délai, rien n'attend jamais.
    #[test]
    fn ac_p5_t17_nothing_loosens_within_the_delay(
        current in any_rules(),
        asked in prop::collection::vec((any_rules(), 0..168i64), 1..8),
    ) {
        let delay = i64::from(current.lockout.map_or(0, KeyLockout::hours));
        let mut schedule = Schedule { current, next: None };
        let mut asked = asked;
        asked.sort_by_key(|(_, hour)| *hour);
        for (wanted, hour) in asked.into_iter().filter(|(_, hour)| delay == 0 || *hour < delay) {
            let now = Timestamp::from_unix_micros((1_000 + hour) * HOUR)?;
            let free = schedule.in_force(now).lockout.is_none();
            schedule = schedule.ask(wanted, now)?;
            if free {
                prop_assert_eq!(schedule, Schedule { current: wanted, next: None });
            }
            if delay > 0 {
                let force = schedule.in_force(Timestamp::from_unix_micros((1_000 + delay) * HOUR - 1)?);
                prop_assert!(force.lockout >= current.lockout && force.second >= current.second);
            }
        }
    }
}
