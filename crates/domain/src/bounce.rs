//! Avis de non-remise (DSN) relié à la réponse qu'il cite (P2-T4c2, EMAIL §4.4), pur. N'importe qui peut fabriquer un
//! avis : il ne compte que s'il cite exactement le Message-ID d'une de nos réponses, sur la boîte qui l'a envoyée, et
//! nomme l'adresse à laquelle elle est partie. La couche base fournit cette réponse ; ces fonctions comparent.

use crate::ids::{AckId, ConversationId, MessageId};
use crate::parsed::DsnReport;
use crate::threading::{ConversationState, SenderCheck, ThreadDecision};

/// Ce que l'avis dit de la remise de la réponse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BounceOutcome {
    /// Échec définitif (`Action: failed`).
    Failed,
    /// Échec définitif dont le code dit que l'adresse n'existe pas : elle passe aussi « en échec » (P2-T27).
    AddressGone,
    /// Retard (`Action: delayed`) : le serveur essaie encore, rien n'est décidé.
    Delayed,
}

/// Code étendu d'un DSN (`Status: 5.1.1`, RFC 3463) : classe 2, 4 ou 5, sujet et détail de trois chiffres au plus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnhancedStatus {
    class: u8,
    subject: u16,
    detail: u16,
}

impl EnhancedStatus {
    /// Un commentaire après le code est ignoré ; `None` pour toute autre forme.
    pub fn parse(value: &str) -> Option<Self> {
        let number = |text: &str| {
            let digits = (1..=3).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
            text.parse::<u16>().ok().filter(|_| digits)
        };
        let mut parts = value.split_whitespace().next()?.split('.');
        let class = match parts.next()? {
            "2" => 2,
            "4" => 4,
            "5" => 5,
            _ => return None,
        };
        let (subject, detail) = (number(parts.next()?)?, number(parts.next()?)?);
        parts.next().is_none().then_some(Self { class, subject, detail })
    }

    /// Le destinataire n'existe pas ou n'accepte plus rien : `5.1.x`, sauf `5.1.5` (adresse valide) et `5.1.7`, `5.1.8`,
    /// qui parlent de l'adresse de l'expéditeur. Boîte pleine (`5.2.2`) et refus de politique (`5.7.x`) n'en sont pas.
    pub fn address_gone(self) -> bool {
        self.class == 5 && self.subject == 1 && !matches!(self.detail, 5 | 7 | 8)
    }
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

/// L'accusé de réception que l'avis dit citer (P1-T16c), comme `CitedReply`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitedAck {
    pub ack: AckId,
    pub domain: String,
}

/// `None` si le Message-ID cité n'a pas exactement la forme d'un accusé (`<ack-uuid>@<domaine>`, EMAIL §4.2).
pub fn cited_ack(dsn: &DsnReport) -> Option<CitedAck> {
    let (id, domain) = dsn.original_message_id.as_deref()?.strip_prefix("ack-")?.split_once('@')?;
    let ack = AckId::parse(id).ok().filter(|ack| ack.as_uuid().to_string() == id)?;
    Some(CitedAck { ack, domain: domain.to_owned() })
}

/// Ce que l'avis dit de `recipient`, l'adresse à laquelle la réponse est partie ; `None` s'il n'en dit rien. Un avis qui
/// dit les deux est un échec : mieux vaut montrer un échec de trop que le cacher.
pub fn outcome_for(dsn: &DsnReport, recipient: &str) -> Option<BounceOutcome> {
    let names = |list: &[String]| list.iter().any(|address| address.eq_ignore_ascii_case(recipient));
    if names(&dsn.gone) {
        Some(BounceOutcome::AddressGone)
    } else if names(&dsn.failed) {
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
