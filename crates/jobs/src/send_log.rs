//! Ligne « envoi » du journal (P2-T19e, issue 75) : une par tentative de remise d'un email de l'outbox au serveur
//! d'envoi, réussie ou non. Elle porte la sorte d'email, l'identifiant de sa ligne d'outbox, le numéro de la tentative,
//! l'issue, le code de l'échec et la durée. Rien d'autre.
//!
//! La sorte et l'issue sont des mots fixes, le code vient de `SendFailure::error_code` (mot fixe et code SMTP, jamais le
//! texte du serveur, qui peut citer une adresse) : la ligne ne peut porter ni adresse, ni sujet, ni contenu, ni nom de serveur.

use std::time::Instant;

use domain::ports::{OutboundMail, OutgoingMail, SendFailure};
use store::tally::millis;

/// Les emails de l'outbox qui écrivent cette ligne. Liste fermée : aucun texte libre ne peut servir de sorte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Reply,
    Ack,
    Notice,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Reply => "reponse",
            Self::Ack => "accuse",
            Self::Notice => "annonce",
        }
    }
}

/// Remet `mail` par l'expéditeur `opened` et écrit la ligne de cette tentative. Un expéditeur qui n'a pas pu s'ouvrir
/// (secret illisible) est une tentative échouée : la ligne le dit aussi.
pub(crate) async fn deliver<S: OutboundMail>(
    kind: Kind,
    outbox_id: &str,
    attempts: u32,
    opened: Result<S, SendFailure>,
    mail: &OutgoingMail,
) -> Result<(), SendFailure> {
    let start = Instant::now();
    let result = match opened {
        Ok(sender) => sender.send(mail).await,
        Err(failure) => Err(failure),
    };
    let (kind, duration_ms) = (kind.as_str(), millis(start.elapsed()));
    match &result {
        Ok(()) => tracing::info!(kind, outbox_id, attempts, outcome = "ok", duration_ms, "envoi"),
        Err(failure) => {
            let code = failure.error_code();
            tracing::warn!(kind, outbox_id, attempts, outcome = "failed", code, duration_ms, "envoi");
        }
    }
    result
}
