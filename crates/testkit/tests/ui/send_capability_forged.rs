// P1-T9c : enregistrer un envoi exige `CanRecordSend`, qui ne s'écrit pas littéralement hors de `domain::authz`.
use domain::MessageId;
use domain::authz::CanRecordSend;
use domain::decide::Command;

fn without_capability(message: MessageId) -> Command {
    Command::RecordPublicReplySent { message }
}

fn forged(message: MessageId) -> Command {
    Command::RecordPublicReplySent { cap: CanRecordSend {}, message }
}

fn main() {}
