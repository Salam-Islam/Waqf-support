// P0-T8b3b : un `NewAgent` ne se fabrique pas hors de `store` (champ privé). Fichier séparé : rustc ne signale la
// confidentialité qu'en l'absence d'erreur de type.
use domain::AgentId;
use store::agents::NewAgent;

fn forge(agent: AgentId) -> NewAgent {
    NewAgent { agent }
}

fn main() {}
