//! Tâches à échéance (P2-T4a) : réveil des demandes reportées. Le domaine décide (`Command::WakeSnoozed`, refusée avant
//! l'échéance) ; ici on ne fait que lister les échéances passées et écrire la décision, comme pour une action d'agent.

use domain::decide::{Command, State, decide};
use domain::limits;
use domain::ports::Clock;
use domain::timestamp::Timestamp;
use store::conversation::{Change, PgRepo, RepoError};

use crate::reception::Pause;

/// Bilan d'un passage.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Woken {
    pub woken: usize,
    /// Écritures refusées par la base pour une raison propre à la conversation : journalisées, retentées au passage suivant.
    pub failed: usize,
}

/// Réveille au plus `WAKE_BATCH_MAX` demandes dont l'échéance est passée à `now`. Une demande changée entre la liste et
/// l'écriture (réveillée à la main, résolue, reportée plus loin) est laissée telle quelle. Base en panne : le lot s'arrête.
pub async fn wake_batch(repo: &PgRepo, now: Timestamp) -> Result<Woken, RepoError> {
    let mut done = Woken::default();
    for id in repo.due_snoozed(now, limits::WAKE_BATCH_MAX).await? {
        let Some(conversation) = repo.load(id).await? else { continue };
        let state = State::Opened(Box::new(conversation));
        let Ok(decided) = decide(&state, Command::WakeSnoozed, now) else { continue };
        match repo.commit(Change { decided: &decided, now, outbox: &[], audit: None }).await {
            Ok(_) => done.woken += 1,
            // Un agent a écrit entre-temps : sa décision l'emporte ; si la demande est encore due, le passage suivant la verra.
            Err(RepoError::StaleVersion) => {}
            Err(error) if error.is_outage() => return Err(error),
            Err(error) => {
                tracing::error!(%error, conversation = %id, "demande reportée non réveillée");
                done.failed += 1;
            }
        }
    }
    Ok(done)
}

/// Un passage par `WAKE_POLL_INTERVAL` (sans pause tant que le lot est plein), jusqu'à l'arrêt.
pub async fn run<C: Clock, P: Pause>(repo: &PgRepo, clock: &C, pause: &mut P) {
    loop {
        let full = match wake_batch(repo, clock.now()).await {
            Ok(done) => {
                if done.woken > 0 {
                    tracing::info!(woken = done.woken, "demandes reportées réveillées");
                }
                done.woken >= usize::from(limits::WAKE_BATCH_MAX)
            }
            Err(error) => {
                tracing::warn!(%error, "réveil des demandes reportées interrompu, nouvel essai");
                false
            }
        };
        let delay = if full { std::time::Duration::ZERO } else { limits::WAKE_POLL_INTERVAL };
        if !pause.pause(delay).await {
            return;
        }
    }
}
