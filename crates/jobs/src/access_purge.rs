//! Purge des traces d'accès (audit du 22 déc. 2026, C1) : sessions finies, invitations expirées et liens de suivi
//! morts depuis plus de `ACCESS_TRACE_KEEP`. Une adresse invitée qui n'est jamais venue est une donnée personnelle : elle ne reste pas en base
//! sans limite.

use domain::limits;
use domain::ports::Clock;
use sqlx::PgPool;
use store::service_settings::Live;

use crate::pass_log::{self, Task};
use crate::reception::Pause;
use crate::supervise::every;

/// Durées réglées (P2-T40b) relues en base à chaque passage : sans elles, rien n'est effacé.
/// Un passage par `ACCESS_PURGE_INTERVAL`, jusqu'à l'arrêt ; une panne de base est journalisée et réessayée.
pub async fn run<C: Clock, P: Pause>(pool: &PgPool, live: &Live, clock: &C, pause: &mut P) {
    every(pause, limits::ACCESS_PURGE_INTERVAL, || async {
        let purge = async {
            let kept = live.reload(pool).await?.settings.kept;
            store::access_purge::purge(pool, kept, clock.now()).await
        };
        let (timed, purged) = pass_log::watch(Task::AccessPurge, purge).await;
        match purged {
            Ok(count) => timed.done(count),
            Err(error) => {
                tracing::warn!(%error, "purge des traces d'accès interrompue, nouvel essai au prochain passage");
                timed.failed(0);
            }
        }
    })
    .await;
}
