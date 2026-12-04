// P1-T1 : l'ouverture d'une conversation exige `CanIngest`, qui ne s'écrit pas littéralement hors de `domain::authz`.
use domain::ConversationId;
use domain::authz::CanIngest;
use domain::conversation::Sensitivity;
use domain::decide::Command;

fn without_capability(id: ConversationId) -> Command {
    Command::Open { id, sensitivity: Sensitivity::Normal }
}

fn forged(id: ConversationId) -> Command {
    Command::Open { cap: CanIngest {}, id, sensitivity: Sensitivity::Normal }
}

fn main() {}
