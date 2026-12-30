//! Agent authentifié pour les tests d'autres crates (`store`…), qui n'ont pas le droit de créer un `Principal`
//! (`disallowed-methods`, `clippy.toml`). `testkit` n'est qu'une dépendance de test.

use domain::AgentId;
use domain::authz::{AccountState, Denied, Principal};
use domain::rights::Extras;
use domain::role::Role;
use domain::role_rights::{ADJUSTABLE, RoleRights};

/// Un agent actif de rôle `role`, comme après la vérification de sa session, sous le tableau des droits le plus strict pour
/// l'agent (aucun droit réglable, l'administrateur les a tous) : un droit de plus se demande donc en clair dans le test.
pub fn active_principal(agent: AgentId, role: Role) -> Result<Principal, Denied> {
    active_principal_with(agent, role, Extras::EMPTY)
}

/// Un agent actif de rôle `role` avec ces droits en plus (P5-T14), comme si `agent_grants` les donnait.
pub fn active_principal_with(agent: AgentId, role: Role, extras: Extras) -> Result<Principal, Denied> {
    let strict = RoleRights::new(&[], &ADJUSTABLE.map(|(right, _)| right)).map_err(|_| Denied::Grants)?;
    Principal::new(agent, role, (extras, strict), AccountState::Active)
}

/// Un agent actif de rôle `role`, sous ce tableau des droits (P2-T39).
pub fn principal_with_table(agent: AgentId, role: Role, table: RoleRights) -> Result<Principal, Denied> {
    Principal::new(agent, role, (Extras::EMPTY, table), AccountState::Active)
}
