//! Surveillance des tâches de fond (P1-T18). Avant, chaque boucle était lancée une fois par `tokio::spawn` et son issue
//! n'était lue qu'à l'arrêt : une boucle morte (panique d'une bibliothèque sur un email inattendu, par exemple) laissait
//! le service répondre comme si de rien n'était, sans plus relever ni envoyer d'email, et sans témoin.
//!
//! Ici, une tâche qui meurt est journalisée en erreur puis relancée après `TASK_RESTART_DELAY`, jusqu'à l'arrêt.
//! Limites connues : une boucle bloquée sans mourir n'est pas vue (il y faudra un battement, P1-T18b) ; un processus tué
//! par le système (mémoire épuisée) pendant le traitement d'un email le reprendra au redémarrage (P1-T18c).

use std::future::{Future, poll_fn};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::pin;
use std::task::Poll;
use std::time::Duration;

use domain::limits;

use crate::reception::Pause;

/// Pourquoi une tâche de fond a rendu la main.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub enum Exit {
    /// L'arrêt du service a été demandé.
    Stopped,
    /// Rien à faire avec cette configuration (aucune boîte activée, par exemple) : inutile de relancer.
    Disabled,
    /// Erreur qui empêche de continuer (déjà journalisée par la tâche) : à relancer.
    Failed,
}

/// Lance `start` et le relance tant qu'il meurt, jusqu'à l'arrêt. `name` ne sert qu'aux journaux.
/// `start` lui-même ne doit que préparer la tâche (copies, appel d'une fonction `async`) : il tourne ici, hors de la
/// tâche surveillée, et sa propre panique ne serait pas rattrapée.
pub async fn supervise<F, Fut, P>(name: &'static str, mut start: F, mut pause: P)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Exit> + Send + 'static,
    P: Pause,
{
    loop {
        // Tâche séparée : sa panique s'arrête à sa frontière et revient ici comme une erreur.
        match tokio::spawn(start()).await {
            Ok(Exit::Stopped) => return,
            Ok(Exit::Disabled) => {
                tracing::info!(task = name, "tâche de fond sans objet : non lancée");
                return;
            }
            Ok(Exit::Failed) => tracing::error!(task = name, "tâche de fond arrêtée sur une erreur : relance"),
            Err(_) => tracing::error!(task = name, "tâche de fond interrompue (panique ou annulation) : relance"),
        }
        if !pause.pause(limits::TASK_RESTART_DELAY).await {
            return;
        }
    }
}

/// Répète `pass`, suivi d'une pause de `rest`, jusqu'à l'arrêt : la boucle des tâches à rythme fixe, écrite et testée une fois.
pub async fn every<P, F, Fut>(pause: &mut P, rest: Duration, mut pass: F)
where
    P: Pause,
    F: FnMut() -> Fut,
    Fut: Future<Output = ()>,
{
    loop {
        pass().await;
        if !pause.pause(rest).await {
            return;
        }
    }
}

/// Attend `future` ; `None` s'il panique. Sert à isoler le traitement d'**un** élément d'un lot (un email) : sans cette
/// garde, l'élément qui fait paniquer une bibliothèque tuerait la tâche, serait repris en premier à la relance, et
/// bloquerait tous les suivants. Le futur interrompu est abandonné tel quel : il ne doit rien tenir qui exige une fin
/// propre (une transaction ouverte est annulée par la base à la fermeture de sa connexion).
pub async fn unless_panic<T>(future: impl Future<Output = T>) -> Option<T> {
    let mut future = pin!(future);
    poll_fn(|context| match catch_unwind(AssertUnwindSafe(|| future.as_mut().poll(context))) {
        Ok(Poll::Ready(value)) => Poll::Ready(Some(value)),
        Ok(Poll::Pending) => Poll::Pending,
        Err(_) => Poll::Ready(None),
    })
    .await
}
