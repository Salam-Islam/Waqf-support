//! Agent authentifié pour les tests d'autres crates (`store`…), qui n'ont pas le droit de créer un `Principal`
//! (`disallowed-methods`, `clippy.toml`). `testkit` n'est qu'une dépendance de test.

use domain::AgentId;
use domain::authz::{AccountState, CanRecordSend, Denied, Principal};
use domain::role::Role;

/// Un agent actif de rôle `role`, comme après la vérification de sa session.
pub fn active_principal(agent: AgentId, role: Role) -> Result<Principal, Denied> {
    Principal::new(agent, role, AccountState::Active)
}

/// La capacité du travailleur d'envoi, pour les tests du `store` (`finish_sent`, `settle_sent`) : elle ne se crée en production
/// que dans `crates/jobs/src/outbox.rs`.
pub fn send_worker_cap() -> CanRecordSend {
    CanRecordSend::for_send_worker()
}
