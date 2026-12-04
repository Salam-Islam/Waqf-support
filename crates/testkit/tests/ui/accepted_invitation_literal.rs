// P0-T8a (relecture de sécurité de la PR #31, M1) : une `AcceptedInvitation` ne se fabrique pas hors de `store`
// (champs privés). Fichier séparé : rustc ne signale la confidentialité qu'en l'absence d'erreur de type.
use domain::{EmailAddress, Role};
use store::invitations::AcceptedInvitation;

fn forge(email: EmailAddress) -> AcceptedInvitation {
    AcceptedInvitation { email, role: Role::Admin }
}

fn main() {}
