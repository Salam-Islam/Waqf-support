//! P1-T8a (audit G6) : sur une demande sensible, classer en spam, « pas un spam » et réassigner sont réservés à l'admin.
//! Données inventées.

use domain::authz::{self, AccountState, Principal, ReadScope, may_read};
use domain::conversation::{ConversationStatus, DomainError, Priority, Sensitivity};
use domain::decide::{Command, Conversation, Event, State, apply, decide};
use domain::{AgentId, ConversationId, Role, Timestamp, Version};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn agent(n: u128) -> Result<AgentId, Box<dyn std::error::Error>> {
    Ok(AgentId::from_uuid(Uuid::from_u128(n))?)
}

fn principal(n: u128, role: Role) -> Result<Principal, Box<dyn std::error::Error>> {
    Ok(Principal::new(agent(n)?, role, AccountState::Active)?)
}

fn state(sensitivity: Sensitivity, status: ConversationStatus, assignee: Option<AgentId>) -> TestResult2 {
    let id = ConversationId::from_uuid(Uuid::from_u128(7))?;
    let conversation =
        Conversation::restore(id, status, sensitivity, assignee, Priority::Normal, &[], Version::INITIAL)?;
    Ok(State::Opened(Box::new(conversation)))
}

type TestResult2 = Result<State, Box<dyn std::error::Error>>;

fn now() -> Result<Timestamp, Box<dyn std::error::Error>> {
    Ok(Timestamp::from_unix_micros(1_000)?)
}

fn spam(at: Timestamp) -> ConversationStatus {
    ConversationStatus::Spam { at, by: domain::conversation::Actor::System }
}

#[test]
fn ac_p1_t8a_agent_cannot_spam_or_reassign_sensitive() -> TestResult {
    let sensitive = state(Sensitivity::Sensitive, ConversationStatus::Open, Some(agent(1)?))?;
    let agent_p = principal(1, Role::Agent)?;
    let refused = decide(&sensitive, Command::MarkSpam { cap: authz::can_assign(&agent_p)? }, now()?);
    assert_eq!(refused.err(), Some(DomainError::SensitiveRequiresAdmin));
    let refused = decide(&sensitive, Command::Assign { cap: authz::can_assign(&agent_p)?, agent: agent(2)? }, now()?);
    assert_eq!(refused.err(), Some(DomainError::SensitiveRequiresAdmin));
    Ok(())
}

#[test]
fn ac_p1_t8a_agent_unchanged_on_normal_request() -> TestResult {
    let normal = state(Sensitivity::Normal, ConversationStatus::Open, None)?;
    let cap = authz::can_assign(&principal(1, Role::Agent)?)?;
    assert!(decide(&normal, Command::MarkSpam { cap }, now()?).is_ok());
    let cap = authz::can_assign(&principal(1, Role::Agent)?)?;
    assert!(decide(&normal, Command::Assign { cap, agent: agent(2)? }, now()?).is_ok());
    Ok(())
}

#[test]
fn ac_p1_t8a_admin_can_spam_and_reassign_sensitive() -> TestResult {
    let admin = principal(9, Role::Admin)?;
    let sensitive = state(Sensitivity::Sensitive, ConversationStatus::Open, Some(agent(1)?))?;
    let spammed = decide(&sensitive, Command::MarkSpamByAdmin { cap: authz::can_admin(&admin)? }, now()?)?;
    assert_eq!(spammed.actor(), domain::conversation::Actor::Agent(agent(9)?));
    assert!(matches!(spammed.events(), [Event::StatusChanged { to: ConversationStatus::Spam { .. } }]));
    let assigned =
        decide(&sensitive, Command::AssignByAdmin { cap: authz::can_admin(&admin)?, agent: agent(2)? }, now()?)?;
    assert_eq!(assigned.events(), [Event::Assigned { agent: agent(2)? }]);
    let same = decide(&sensitive, Command::AssignByAdmin { cap: authz::can_admin(&admin)?, agent: agent(1)? }, now()?);
    assert_eq!(same.err(), Some(DomainError::NoChange));
    Ok(())
}

#[test]
fn ac_p1_t8a_not_spam_reopens() -> TestResult {
    let admin = principal(9, Role::Admin)?;
    for sensitivity in [Sensitivity::Normal, Sensitivity::Sensitive] {
        let in_spam = state(sensitivity, spam(now()?), None)?;
        let decided = decide(&in_spam, Command::NotSpam { cap: authz::can_admin(&admin)? }, now()?)?;
        let State::Opened(after) = apply(&in_spam, decided.events())? else { return Err("état perdu".into()) };
        assert_eq!(after.status(), ConversationStatus::Open);
    }
    Ok(())
}

#[test]
fn ac_p1_t8a_not_spam_outside_spam_is_invalid_transition() -> TestResult {
    let admin = principal(9, Role::Admin)?;
    let open = state(Sensitivity::Normal, ConversationStatus::Open, None)?;
    let refused = decide(&open, Command::NotSpam { cap: authz::can_admin(&admin)? }, now()?);
    assert_eq!(refused.err(), Some(DomainError::InvalidTransition));
    Ok(())
}

#[test]
fn ac_p1_t8a_may_read_table() -> TestResult {
    let (me, other) = (AgentId::from_uuid(Uuid::from_u128(1))?, AgentId::from_uuid(Uuid::from_u128(2))?);
    let cases = [
        // (portée, sensibilité, assignée à, lisible)
        (ReadScope::All, Sensitivity::Sensitive, None, true),
        (ReadScope::All, Sensitivity::Sensitive, Some(other), true),
        (ReadScope::All, Sensitivity::Normal, None, true),
        (ReadScope::AssignedSensitive, Sensitivity::Normal, None, true),
        (ReadScope::AssignedSensitive, Sensitivity::Normal, Some(other), true),
        (ReadScope::AssignedSensitive, Sensitivity::Sensitive, Some(me), true),
        (ReadScope::AssignedSensitive, Sensitivity::Sensitive, Some(other), false),
        (ReadScope::AssignedSensitive, Sensitivity::Sensitive, None, false),
        (ReadScope::NonSensitive, Sensitivity::Normal, Some(me), true),
        (ReadScope::NonSensitive, Sensitivity::Sensitive, Some(me), false),
        (ReadScope::NonSensitive, Sensitivity::Sensitive, None, false),
    ];
    for (scope, sensitivity, assignee, expected) in cases {
        assert_eq!(may_read(scope, me, sensitivity, assignee), expected, "{scope:?} {sensitivity:?} {assignee:?}");
    }
    Ok(())
}

/// Commande sans `CanAdmin`, tirée au hasard (agent ou travail de réception).
fn command_without_admin(pick: u8, n: u128, at: Timestamp) -> Result<Command, Box<dyn std::error::Error>> {
    let p = principal(1 + n % 3, if n.is_multiple_of(2) { Role::Agent } else { Role::KbEditor })?;
    let cap = || authz::can_assign(&p);
    Ok(match pick % 10 {
        0 => Command::MarkSpam { cap: cap()? },
        1 => Command::MarkSpamBySystem { cap: domain::authz::CanIngest::for_reception_job() },
        2 => Command::Assign { cap: cap()?, agent: agent(1 + n % 3)? },
        3 => Command::Resolve { cap: cap()? },
        4 => Command::Reopen { cap: cap()? },
        5 => Command::Snooze { cap: cap()?, until: at.checked_add(std::time::Duration::from_secs(3600))? },
        6 => Command::Unsnooze { cap: cap()? },
        7 => Command::SetPriority { cap: cap()?, priority: Priority::High },
        8 => Command::ReceiveMessage { cap: domain::authz::CanIngest::for_reception_job() },
        _ => Command::AddNote { cap: authz::can_note(&p)? },
    })
}

proptest::proptest! {
    /// Audit du 9 déc. 2026 (relecture du lot 4b) : quelle que soit la suite de commandes sans `CanAdmin` (agents,
    /// éditeurs, réception), une demande sensible ne passe jamais en spam.
    #[test]
    fn prop_sensitive_never_spam_without_admin(picks in proptest::collection::vec((0u8..10, 0u128..6), 1..30)) {
        let mut current = state(Sensitivity::Sensitive, ConversationStatus::Open, None).map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
        let mut at = now().map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
        for (pick, n) in picks {
            let command = command_without_admin(pick, n, at).map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
            if let Ok(decided) = decide(&current, command, at) {
                current = apply(&current, decided.events()).map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
            }
            if let State::Opened(c) = &current {
                proptest::prop_assert!(!matches!(c.status(), ConversationStatus::Spam { .. }), "{:?}", c.status());
            }
            at = at.checked_add(std::time::Duration::from_secs(60)).map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
        }
    }
}
