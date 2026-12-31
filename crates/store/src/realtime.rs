//! Temps réel (P1-T8c, F-INBOX-3) : relais du `NOTIFY conv_changed` (émis au COMMIT par `PgRepo::commit` et par la
//! réception) vers les flux `/events` des navigateurs. Seul l'identifiant de la demande circule, jamais son contenu :
//! la page relit ce qu'elle montre, avec les droits de l'agent.
//!
//! La diffusion est bornée (`limits::CHANGES_BUFFER`) : un abonné en retard perd les plus anciens changements et le
//! sait (`Lagged`), il relit alors tout. Une connexion perdue avec la base fait de même (`Change::Resync`).

use std::time::Duration;

use domain::{ConversationId, limits};
use sqlx::postgres::PgListener;
use sqlx::{Executor, PgConnection, PgPool};
use tokio::sync::{broadcast, watch};
use tokio::time::timeout;

/// Canal de PostgreSQL écouté (voir `conversation.rs` et `ingest.rs`).
const CHANNEL: &str = "conv_changed";

/// Annonce qui ne nomme aucune demande : ce qui a changé se voit sur tous les écrans (bulletin), tout est relu.
pub(crate) const REREAD: &str = "relire";

/// Annonce pour les pages de l'éditeur du bot seulement (P5-T12b) : son contenu, ou qui le modifie, a changé.
const BOT: &str = "bot";

/// Prévient les éditeurs du bot ouverts, à la validation de la transaction s'il y en a une.
pub(crate) async fn bot_changed(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_notify('conv_changed', $1)").bind(BOT).execute(conn).await?;
    Ok(())
}

/// Ce qu'un navigateur apprend : telle demande a changé, le bot en préparation aussi, ou « des changements ont pu manquer, tout relire ».
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Conversation(ConversationId),
    Bot,
    Resync,
}

/// Diffusion des changements à tous les flux ouverts, et fin de tous les flux à l'arrêt du serveur.
#[derive(Clone)]
pub struct Changes {
    sender: broadcast::Sender<Change>,
    closing: watch::Sender<bool>,
}

impl Default for Changes {
    fn default() -> Self {
        Self { sender: broadcast::channel(limits::CHANGES_BUFFER).0, closing: watch::Sender::new(false) }
    }
}

impl Changes {
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<Change> {
        self.sender.subscribe()
    }

    /// Rend le nombre d'abonnés atteints. Sans abonné, le changement est perdu : personne n'a de page à relire.
    pub fn publish(&self, change: Change) -> usize {
        self.sender.send(change).unwrap_or(0)
    }

    /// Arrêt du serveur : chaque flux ouvert se ferme (sinon l'arrêt attendrait l'échéance de chacun).
    pub fn close(&self) {
        self.closing.send_replace(true);
    }

    /// Vrai une fois `close` appelé.
    #[must_use]
    pub fn closing(&self) -> watch::Receiver<bool> {
        self.closing.subscribe()
    }
}

/// Ce que le relais dit de sa connexion d'écoute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    /// La base vient d'y répondre.
    Alive,
    /// Coupée ou muette : le relais en ouvre une neuve, ce qui a été annoncé entre-temps est couvert par « tout relire ».
    Replaced,
}

/// Écoute `conv_changed` et diffuse chaque changement, jusqu'à une erreur de la base (rendue ; la tâche est relancée
/// par son superviseur). Un « tout relire » part dès l'écoute établie, puis après chaque reconnexion.
///
/// `link` reçoit `Alive` seulement si la base a répondu **sur la connexion d'écoute** : à l'écoute établie, à chaque annonce
/// et, sans annonce depuis `silence`, par une question courte. Une connexion à moitié morte ne dit rien d'elle-même ;
/// sans réponse à cette question en `silence`, elle est abandonnée pour une neuve.
pub async fn relay(pool: &PgPool, changes: &Changes, silence: Duration, mut link: impl FnMut(Link)) -> sqlx::Error {
    loop {
        let mut listener = match PgListener::connect_with(pool).await {
            Ok(listener) => listener,
            Err(error) => return error,
        };
        // La reconnexion se fait ici, jamais dans `sqlx` : interrompue par `silence`, elle passerait inaperçue et le
        // « tout relire » manquerait.
        listener.eager_reconnect(false);
        if let Err(error) = listener.listen(CHANNEL).await {
            return error;
        }
        changes.publish(Change::Resync);
        link(Link::Alive);
        loop {
            match timeout(silence, listener.try_recv()).await {
                Ok(Ok(Some(notification))) => {
                    // `REREAD`, ou illisible, donc jamais émise par l'application : ne rien deviner, tout relire.
                    let change = match notification.payload() {
                        BOT => Change::Bot,
                        id => ConversationId::parse(id).map_or(Change::Resync, Change::Conversation),
                    };
                    changes.publish(change);
                }
                Ok(Ok(None)) => break,
                Ok(Err(error)) => return error,
                // Rien entendu : la base répond-elle encore ici ? Une annonce arrivée pendant la question reste en file.
                Err(_) => match timeout(silence, (&mut listener).execute("SELECT 1")).await {
                    Ok(Ok(_)) => {}
                    Ok(Err(_)) | Err(_) => break,
                },
            }
            link(Link::Alive);
        }
        link(Link::Replaced);
    }
}
