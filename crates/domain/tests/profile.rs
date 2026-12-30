//! P2-T36b : profils de réglages.

use std::error::Error;

use domain::bot_rules::SecondPersonPolicy::{Always, Never, Risky, RiskyAgents};
use domain::bot_rules::{BotRules, KeyLockout, Schedule, SecondPersonPolicy};
use domain::profile::Profile::{self, Controlled, SmallTeam, Solo};
use domain::routing::Routing::{self, Off, On};
use domain::{Role, Timestamp};

type R = Result<(), Box<dyn Error>>;

fn schedule(second: SecondPersonPolicy) -> Schedule {
    Schedule { current: BotRules { second, ..BotRules::default() }, next: None }
}

/// Avec le profil « seul », aucun geste du bot ne demande une autre personne, quel que soit le rôle et le risque.
#[test]
fn ac_p2_t36_solo_asks_nobody() {
    for role in [Role::Agent, Role::Admin, Role::Owner] {
        for risky in [false, true] {
            assert!(!Solo.second().asks(role, risky), "{role:?} {risky}");
            assert!(Controlled.second().asks(role, risky), "{role:?} {risky}");
        }
    }
    assert!(SmallTeam.second().asks(Role::Agent, true) && !SmallTeam.second().asks(Role::Admin, true));
}

#[test]
fn ac_p2_t36_profile_values_and_names() {
    let expected: [(Profile, &str, Routing, SecondPersonPolicy); 3] = [
        (Solo, "solo", On, Never),
        (SmallTeam, "small-team", Off, RiskyAgents),
        (Controlled, "controlled", On, Always),
    ];
    assert_eq!(Profile::ALL, expected.map(|(profile, ..)| profile));
    for (profile, name, routing, second) in expected {
        assert_eq!((profile.as_str(), Profile::parse(name)), (name, Some(profile)));
        assert_eq!((profile.routing(), profile.second()), (routing, second), "{name}");
        assert_eq!(Profile::of(routing, schedule(second)), Some(profile));
    }
    assert_eq!((Profile::parse("Solo"), Profile::parse("")), (None, None));
    // Les réglages de départ ne suivent aucun profil, ni un mélange de deux.
    for (routing, second) in [(On, Risky), (Off, Risky), (Off, Never), (Off, Always), (On, RiskyAgents)] {
        assert_eq!(Profile::of(routing, schedule(second)), None, "{routing:?} {second:?}");
    }
}

/// Le blocage d'un compte qui vient de changer n'est pas touché, même quand il attend lui-même de changer.
#[test]
fn ac_p2_t36_profile_leaves_the_lockout() -> R {
    let hours = |hours| KeyLockout::from_hours(hours).ok_or("durée");
    let current = BotRules { lockout: Some(hours(72)?), second: Risky };
    assert_eq!(Solo.rules(Schedule { current, next: None }), BotRules { lockout: Some(hours(72)?), second: Never });
    let waiting = BotRules { lockout: Some(hours(2)?), second: Never };
    let schedule = Schedule { current, next: Some((waiting, Timestamp::from_unix_micros(1)?)) };
    assert_eq!(schedule.asked(), waiting);
    assert_eq!(SmallTeam.rules(schedule), BotRules { lockout: Some(hours(2)?), second: RiskyAgents });
    assert_eq!(Profile::of(On, schedule), Some(Solo), "ce qui attend compte");
    Ok(())
}
