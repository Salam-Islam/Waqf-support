//! P1-T8a : tout agent qui traite les conversations classe en spam et réassigne ; « pas un spam » est réservé à
//! l'admin (capacité `CanReception`, D23). Données inventées.

use domain::authz::{self, AccountState, Principal};
use domain::conversation::{ConversationStatus, DomainError, Priority};
use domain::decide::{Command, Conversation, State, apply, decide};
use domain::role_rights::RoleRights;
use domain::{AgentId, ConversationId, Role, Timestamp, Version};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type StateResult = Result<State, Box<dyn std::error::Error>>;

fn agent(n: u128) -> Result<AgentId, Box<dyn std::error::Error>> {
    Ok(AgentId::from_uuid(Uuid::from_u128(n))?)
}

fn principal(n: u128, role: Role) -> Result<Principal, Box<dyn std::error::Error>> {
    Ok(Principal::new(agent(n)?, role, (domain::rights::Extras::EMPTY, RoleRights::STARTING), AccountState::Active)?)
}

fn state(status: ConversationStatus, assignee: Option<AgentId>) -> StateResult {
    let id = ConversationId::from_uuid(Uuid::from_u128(7))?;
    let conversation = Conversation::restore(id, status, assignee, Priority::Normal, &[], None, Version::INITIAL)?;
    Ok(State::Opened(Box::new(conversation)))
}

fn now() -> Result<Timestamp, Box<dyn std::error::Error>> {
    Ok(Timestamp::from_unix_micros(1_000)?)
}

#[test]
fn ac_p1_t8a_agent_unchanged_on_normal_request() -> TestResult {
    let normal = state(ConversationStatus::Open, Some(agent(1)?))?;
    for role in [Role::Agent, Role::KbEditor, Role::Admin] {
        let cap = authz::can_assign(&principal(1, role)?)?;
        assert!(decide(&normal, Command::MarkSpam { cap }, now()?).is_ok(), "{role:?}");
        let cap = authz::can_assign(&principal(1, role)?)?;
        assert!(decide(&normal, Command::Assign { cap, agent: agent(2)? }, now()?).is_ok(), "{role:?}");
    }
    Ok(())
}

#[test]
fn ac_p1_t8a_not_spam_reopens() -> TestResult {
    let admin = principal(9, Role::Admin)?;
    let in_spam = state(ConversationStatus::Spam { at: now()?, by: domain::conversation::Actor::System }, None)?;
    let decided = decide(&in_spam, Command::NotSpam { cap: authz::can_reception(&admin)? }, now()?)?;
    let State::Opened(after) = apply(&in_spam, decided.events())? else { return Err("état perdu".into()) };
    assert_eq!(after.status(), ConversationStatus::Open);
    Ok(())
}

#[test]
fn ac_p1_t8a_not_spam_outside_spam_is_invalid_transition() -> TestResult {
    let admin = principal(9, Role::Admin)?;
    let open = state(ConversationStatus::Open, None)?;
    let refused = decide(&open, Command::NotSpam { cap: authz::can_reception(&admin)? }, now()?);
    assert_eq!(refused.err(), Some(DomainError::InvalidTransition));
    Ok(())
}
