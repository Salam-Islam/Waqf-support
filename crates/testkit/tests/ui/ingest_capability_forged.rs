// P1-T1 : l'ouverture d'une conversation exige `CanIngest`, qui ne s'écrit pas littéralement hors de `domain::authz`.
use domain::ConversationId;
use domain::authz::CanIngest;
use domain::decide::Command;

fn without_capability(id: ConversationId) -> Command {
    Command::Open { id }
}

fn forged(id: ConversationId) -> Command {
    Command::Open { cap: CanIngest {}, id }
}

fn main() {}
