// P0-T8a (relecture de sécurité de la PR #31, M1) : une `AcceptedInvitation` ne vient que de `invitations::accept`.
// Ni copie, ni invitation simplement lue (`peek`) : pas d'agent sans invitation consommée.
use store::invitations::{AcceptedInvitation, UsableInvitation};

fn twice(accepted: &AcceptedInvitation) -> AcceptedInvitation {
    accepted.clone()
}

fn from_peek(usable: UsableInvitation) -> AcceptedInvitation {
    usable
}

fn main() {}
