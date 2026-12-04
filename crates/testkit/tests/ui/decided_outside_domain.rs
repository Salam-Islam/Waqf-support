// P0-T5c : `Decided` ne se fabrique pas hors de `domain::decide` (champs privés, aucun constructeur public).
use domain::ConversationId;
use domain::decide::{Decided, Event};

fn forge(conversation: ConversationId, events: Vec<Event>) -> Decided {
    Decided { conversation, version: None, events }
}

fn main() {}
