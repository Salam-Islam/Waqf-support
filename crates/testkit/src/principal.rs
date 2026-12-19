//! Agent authentifié pour les tests d'autres crates (`store`…), qui n'ont pas le droit de créer un `Principal`
//! (`disallowed-methods`, `clippy.toml`). `testkit` n'est qu'une dépendance de test.

use domain::AgentId;
use domain::authz::{AccountState, Denied, Principal};
use domain::rights::Extras;
use domain::role::Role;

/// Un agent actif de rôle `role`, comme après la vérification de sa session.
pub fn active_principal(agent: AgentId, role: Role) -> Result<Principal, Denied> {
    Principal::new(agent, role, domain::rights::Extras::EMPTY, AccountState::Active)
}

/// Un agent actif de rôle `role` avec ces droits en plus (P5-T14), comme si `agent_grants` les donnait.
pub fn active_principal_with(agent: AgentId, role: Role, extras: Extras) -> Result<Principal, Denied> {
    Principal::new(agent, role, extras, AccountState::Active)
}
