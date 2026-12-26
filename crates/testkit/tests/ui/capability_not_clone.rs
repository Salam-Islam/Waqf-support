// P0-T4 (relecture M1) : une capacité, un `Principal` ou une commande ne se copie pas  : un droit ne doit pas
// survivre à une désactivation, ni resservir pour une autre commande.
use domain::authz::{
    CanAssign, CanEditBot, CanEditHelpCenter, CanEditSharedResponses, CanManageTeam, CanManageTags, CanNote, CanPublishBot,
    CanPublishHelpCenter, CanReception, CanReply, CanResumeBot, CanStopBot, Principal,
};
use domain::decide::Command;

fn need<T: Clone>() {}

fn main() {
    need::<CanReply>();
    need::<CanNote>();
    need::<CanAssign>();
    need::<CanManageTeam>();
    need::<CanEditBot>();
    need::<CanPublishBot>();
    need::<CanResumeBot>();
    need::<CanStopBot>();
    need::<CanManageTags>();
    need::<CanReception>();
    need::<CanEditSharedResponses>();
    need::<CanEditHelpCenter>();
    need::<CanPublishHelpCenter>();
    need::<Principal>();
    need::<Command>();
}
