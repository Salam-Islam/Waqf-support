// P0-T4 (relecture M1) : une capacité, un `Principal` ou une commande ne se copie pas : une 2ᵉ validation donnée
// pour une conversation ne doit pas resservir ailleurs, ni un droit survivre à une désactivation.
use domain::authz::{
    CanAdmin, CanAssign, CanEditKb, CanInviteAgent, CanNote, CanReply, CanResolveSensitive, Principal,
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
    need::<CanResolveSensitive>();
    need::<Principal>();
    need::<Command>();
}
