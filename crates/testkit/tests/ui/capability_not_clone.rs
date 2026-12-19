// P0-T4 (relecture M1) : une capacité, un `Principal` ou une commande ne se copie pas  : un droit ne doit pas
// survivre à une désactivation, ni resservir pour une autre commande.
use domain::authz::{
    CanAdmin, CanAssign, CanEditKb, CanEditSharedResponses, CanInviteAgent, CanManageTags, CanNote, CanReception, CanReply,
    Principal,
};
use domain::decide::Command;

fn need<T: Clone>() {}

fn main() {
    need::<CanReply>();
    need::<CanNote>();
    need::<CanAssign>();
    need::<CanAdmin>();
    need::<CanInviteAgent>();
    need::<CanEditKb>();
    need::<CanManageTags>();
    need::<CanReception>();
    need::<CanEditSharedResponses>();
    need::<Principal>();
    need::<Command>();
}
