// P0-T4 : aucune capacité ne se fabrique hors de `domain::authz` (champs privés, aucun constructeur public).
use domain::authz::{
    CanAssign, CanEditBot, CanEditHelpCenter, CanEditSharedResponses, CanManageTeam, CanManageTags, CanNote, CanPublishBot,
    CanPublishHelpCenter, CanReception, CanReply, CanResumeBot,
};
use domain::AgentId;

fn forge(agent: AgentId) {
    let _ = CanReply { agent };
    let _ = CanNote { agent };
    let _ = CanAssign { agent };
    let _ = CanManageTeam { agent };
    let _ = CanEditBot { agent };
    let _ = CanPublishBot { agent };
    let _ = CanResumeBot { agent, administers: true };
    let _ = CanManageTags { agent };
    let _ = CanReception { agent };
    let _ = CanEditSharedResponses { agent };
    let _ = CanEditHelpCenter { agent };
    let _ = CanPublishHelpCenter { agent };
}

fn main() {}
