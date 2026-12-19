// P0-T4 : aucune capacité ne se fabrique hors de `domain::authz` (champs privés, aucun constructeur public).
use domain::authz::{
    CanAdmin, CanAssign, CanEditKb, CanEditSharedResponses, CanInviteAgent, CanManageTags, CanNote, CanReception, CanReply,
};
use domain::AgentId;

fn forge(agent: AgentId) {
    let _ = CanReply { agent };
    let _ = CanNote { agent };
    let _ = CanAssign { agent };
    let _ = CanAdmin { agent };
    let _ = CanInviteAgent { agent };
    let _ = CanEditKb { agent };
    let _ = CanManageTags { agent };
    let _ = CanReception { agent };
    let _ = CanEditSharedResponses { agent };
}

fn main() {}
