//! Avis de non-remise (DSN) relié à la réponse qu'il cite (P2-T4c2, EMAIL §4.4), pur. N'importe qui peut fabriquer un
//! avis : il ne compte que s'il cite exactement le Message-ID d'une de nos réponses, sur la boîte qui l'a envoyée, et
//! nomme l'adresse à laquelle elle est partie. La couche base fournit cette réponse ; ces fonctions comparent.

use crate::ids::{ConversationId, MessageId};
use crate::parsed::DsnReport;
use crate::threading::{ConversationState, SenderCheck, ThreadDecision};

/// Ce que l'avis dit de la remise de la réponse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BounceOutcome {
    /// Échec définitif (`Action: failed`).
    Failed,
    /// Retard (`Action: delayed`) : le serveur essaie encore, rien n'est décidé.
    Delayed,
}

/// La réponse que l'avis dit citer : son identifiant, et le domaine écrit après le `@` de son Message-ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitedReply {
    pub message: MessageId,
    pub domain: String,
}

/// `None` si le Message-ID cité n'a pas exactement la forme des nôtres (`<uuid>@<domaine>`, EMAIL §4.1).
pub fn cited_reply(dsn: &DsnReport) -> Option<CitedReply> {
    let (id, domain) = dsn.original_message_id.as_deref()?.split_once('@')?;
    let message = MessageId::parse(id).ok().filter(|message| message.to_string() == id)?;
    Some(CitedReply { message, domain: domain.to_owned() })
}

/// Ce que l'avis dit de `recipient`, l'adresse à laquelle la réponse est partie ; `None` s'il n'en dit rien. Un avis qui
/// dit les deux est un échec : mieux vaut montrer un échec de trop que le cacher.
pub fn outcome_for(dsn: &DsnReport, recipient: &str) -> Option<BounceOutcome> {
    let names = |list: &[String]| list.iter().any(|address| address.eq_ignore_ascii_case(recipient));
    if names(&dsn.failed) {
        Some(BounceOutcome::Failed)
    } else if names(&dsn.delayed) {
        Some(BounceOutcome::Delayed)
    } else {
        None
    }
}

/// Où va l'avis : dans la demande de la réponse, ou dans une demande liée si elle est fermée (EMAIL §3), pour que
/// l'équipe le voie.
pub fn bounce_thread(
    conversation: ConversationId,
    state: ConversationState,
    message: MessageId,
    outcome: BounceOutcome,
) -> ThreadDecision {
    match state {
        ConversationState::Closed => {
            ThreadDecision::NewLinked { previous: conversation, sender: SenderCheck::Mismatch }
        }
        ConversationState::Active | ConversationState::Spam => {
            ThreadDecision::Bounce { conversation, message, outcome }
        }
    }
}
