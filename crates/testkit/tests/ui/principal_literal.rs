// P0-T4 : un `Principal` ne s'écrit pas littéralement (champs privés) : seul `Principal::new` le crée.
use domain::authz::Principal;
use domain::{AgentId, Role};

fn forge(agent: AgentId) -> Principal {
    Principal { agent, role: Role::Admin }
}

fn main() {}
