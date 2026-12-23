//! Contrôle de la file des emails à traiter (audit du 22 déc. 2026, B9). Le traitement ne lit que `inbound_queue`, tenue par
//! des déclencheurs : un email du registre qu'elle aurait perdu ne serait jamais traité. Au démarrage puis une fois par
//! jour, ce contrôle la compare au registre, remet en file ce qui manque et le dit en erreur.

use domain::limits;
use domain::ports::Clock;
use sqlx::PgPool;

use crate::pass_log;
use crate::reception::Pause;

/// Nom de la tâche dans la ligne « passage », le même que son battement (`app`).
pub const TASK: &str = "controle_file";

/// Un contrôle par `QUEUE_CHECK_INTERVAL`, jusqu'à l'arrêt ; après un échec ou un lot plein, nouvel essai plus tôt.
pub async fn run<C: Clock, P: Pause>(pool: &PgPool, clock: &C, pause: &mut P) {
    loop {
        let timed = pass_log::start(TASK);
        let before = clock.now().checked_sub(limits::QUEUE_CHECK_GRACE).unwrap_or(domain::Timestamp::EPOCH);
        let done = match store::ingest::requeue_lost(pool, before, limits::QUEUE_CHECK_BATCH_MAX).await {
            Ok(lost) => {
                if lost > 0 {
                    tracing::error!(lost, "emails stockés absents de la file de traitement : remis en file");
                }
                timed.done(lost);
                lost < u64::from(limits::QUEUE_CHECK_BATCH_MAX)
            }
            Err(error) => {
                tracing::warn!(%error, "file de traitement non contrôlée, nouvel essai");
                timed.failed(0);
                false
            }
        };
        if !pause.pause(if done { limits::QUEUE_CHECK_INTERVAL } else { limits::QUEUE_CHECK_GRACE }).await {
            return;
        }
    }
}
