// P1-T9c : « réponse envoyée » exige `CanRecordSend`, qui ne s'écrit pas littéralement hors de `domain::authz`.
use domain::MessageId;
use domain::authz::CanRecordSend;
use domain::decide::{Command, SinceQueued};

fn without_capability(message: MessageId) -> Command {
    Command::RecordPublicReplySent { message, since: SinceQueued::Nothing }
}

fn forged(message: MessageId) -> Command {
    Command::RecordPublicReplySent { cap: CanRecordSend {}, message, since: SinceQueued::Nothing }
}

fn main() {}
