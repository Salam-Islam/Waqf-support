// P0-T4 : aucune capacité ne se fabrique hors de `domain::authz` (champs privés, aucun constructeur public).
use domain::authz::{
    CanAdmin, CanAssign, CanEditKb, CanInviteAgent, CanNote, CanReply, CanResolveSensitive,
};
use domain::{AgentId, ConversationId};

fn forge(agent: AgentId, conversation: ConversationId) {
    let _ = CanReply { agent };
    let _ = CanNote { agent };
    let _ = CanAssign { agent };
    let _ = CanAdmin { agent };
    let _ = CanInviteAgent { agent };
    let _ = CanEditKb { agent };
    let _ = CanResolveSensitive { agent, second: agent, conversation };
}

fn main() {}
