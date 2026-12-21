//! Temps réel (P1-T8c, F-INBOX-3) : relais du `NOTIFY conv_changed` (émis au COMMIT par `PgRepo::commit` et par la
//! réception) vers les flux `/events` des navigateurs. Seul l'identifiant de la demande circule, jamais son contenu :
//! la page relit ce qu'elle montre, avec les droits de l'agent.
//!
//! La diffusion est bornée (`limits::CHANGES_BUFFER`) : un abonné en retard perd les plus anciens changements et le
//! sait (`Lagged`), il relit alors tout. Une connexion perdue avec la base fait de même (`Change::Resync`).

use domain::{ConversationId, limits};
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use tokio::sync::broadcast;

/// Canal de PostgreSQL écouté (voir `conversation.rs` et `ingest.rs`).
const CHANNEL: &str = "conv_changed";

/// Ce qu'un navigateur apprend : telle demande a changé, ou « des changements ont pu manquer, tout relire ».
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Conversation(ConversationId),
    Resync,
}

/// Diffusion des changements à tous les flux ouverts.
#[derive(Clone)]
pub struct Changes(broadcast::Sender<Change>);

impl Default for Changes {
    fn default() -> Self {
        Self(broadcast::channel(limits::CHANGES_BUFFER).0)
    }
}

impl Changes {
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<Change> {
        self.0.subscribe()
    }

    /// Rend le nombre d'abonnés atteints. Sans abonné, le changement est perdu : personne n'a de page à relire.
    pub fn publish(&self, change: Change) -> usize {
        self.0.send(change).unwrap_or(0)
    }
}

/// Écoute `conv_changed` et diffuse chaque changement, jusqu'à une erreur de la base (rendue ; la tâche est relancée
/// par son superviseur). Un « tout relire » part dès l'écoute établie, puis après chaque reconnexion.
pub async fn relay(pool: &PgPool, changes: &Changes) -> sqlx::Error {
    let mut listener = match PgListener::connect_with(pool).await {
        Ok(listener) => listener,
        Err(error) => return error,
    };
    if let Err(error) = listener.listen(CHANNEL).await {
        return error;
    }
    changes.publish(Change::Resync);
    loop {
        let _reached = match listener.try_recv().await {
            Ok(Some(notification)) => match ConversationId::parse(notification.payload()) {
                Ok(id) => changes.publish(Change::Conversation(id)),
                // Jamais émise par l'application : ne rien deviner, tout relire.
                Err(_) => changes.publish(Change::Resync),
            },
            Ok(None) => changes.publish(Change::Resync),
            Err(error) => return error,
        };
    }
}
