//! Tâches à échéance (P2-T4a) : réveil des demandes reportées. Le domaine décide (`Command::WakeSnoozed`, refusée avant
//! l'échéance) ; ici on ne fait que lister les échéances passées et écrire la décision, comme pour une action d'agent.

use domain::ConversationId;
use domain::decide::{Command, State, decide};
use domain::limits;
use domain::ports::Clock;
use domain::timestamp::Timestamp;
use store::conversation::{Change, PgRepo, RepoError};

use crate::pass_log;
use crate::reception::Pause;
use crate::supervise::every;

/// Bilan d'un passage.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Woken {
    pub woken: usize,
    /// Demandes que la base refuse de lire ou d'écrire pour une raison qui leur est propre (ligne incohérente, écriture
    /// refusée) : journalisées en erreur, retentées au passage suivant, sans retenir les autres.
    pub failed: usize,
}

/// Réveille une demande. `false` : elle n'existe plus ou n'est plus à réveiller (réveillée à la main, résolue, reportée plus loin).
async fn wake_one(repo: &PgRepo, id: ConversationId, now: Timestamp) -> Result<bool, RepoError> {
    let Some(conversation) = repo.load(id).await? else { return Ok(false) };
    let state = State::Opened(Box::new(conversation));
    let Ok(decided) = decide(&state, Command::WakeSnoozed, now) else { return Ok(false) };
    repo.commit(Change { decided: &decided, now, outbox: &[], audit: None }).await?;
    Ok(true)
}

/// Réveille les demandes dont l'échéance est passée à `now`, par pages de `page` au plus, la plus ancienne d'abord.
/// Chaque page repart après la dernière demande de la précédente : une demande qui échoue toujours ne retient donc
/// jamais les suivantes. Au plus `WAKE_PASS_PAGES_MAX` pages par passage ; le reste attend le passage suivant.
/// Base en panne : le passage s'arrête. Agent qui écrit au même moment ou verrou occupé : sa décision l'emporte, et
/// si la demande est encore due le passage suivant la verra.
pub async fn wake_pass(repo: &PgRepo, now: Timestamp, page: u16) -> Result<Woken, RepoError> {
    let mut done = Woken::default();
    let mut after = None;
    for _ in 0..limits::WAKE_PASS_PAGES_MAX {
        let due = repo.due_snoozed(now, after, page).await?;
        for item in &due {
            match wake_one(repo, item.id, now).await {
                Ok(true) => {
                    tracing::info!(conversation = %item.id, "demande reportée réveillée");
                    done.woken += 1;
                }
                Ok(false) => {}
                Err(error) if error.is_outage() => return Err(error),
                Err(error) if matches!(error, RepoError::StaleVersion) || error.is_contention() => {}
                Err(error) => {
                    tracing::error!(%error, conversation = %item.id, "demande reportée non réveillée");
                    done.failed += 1;
                }
            }
        }
        if due.len() < usize::from(page) {
            break;
        }
        after = due.last().copied();
    }
    Ok(done)
}

/// Un passage par `WAKE_POLL_INTERVAL`, jusqu'à l'arrêt. Une panne de base est journalisée et le passage suivant
/// réessaie : la tâche ne meurt pas pour cela.
pub async fn run<C: Clock, P: Pause>(repo: &PgRepo, clock: &C, pause: &mut P) {
    every(pause, limits::WAKE_POLL_INTERVAL, || async {
        let timed = pass_log::start("reveil");
        match wake_pass(repo, clock.now(), limits::WAKE_BATCH_MAX).await {
            Ok(done) => timed.done(pass_log::count(done.woken)),
            Err(error) => {
                tracing::warn!(%error, "réveil des demandes reportées interrompu, nouvel essai au prochain passage");
                timed.failed(0);
            }
        }
    })
    .await;
}
