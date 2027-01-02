//! Purge des brouillons (P1-T12f) : un brouillon non enregistré depuis `DRAFT_KEEP` est oublié. Le texte en cours
//! d'écriture est une donnée personnelle : il ne reste pas en base sans limite. De même pour ceux de l'IA (P6-T5b2) et ses essais (P6-T7), même
//! éteinte entre-temps.

use domain::ports::Clock;
use domain::{Timestamp, limits};
use sqlx::PgPool;
use store::conversation::RepoError;

use crate::pass_log::{self, Task};
use crate::reception::Pause;
use crate::supervise::every;

/// Un passage par `DRAFT_PURGE_INTERVAL`, jusqu'à l'arrêt ; une panne de base est journalisée et réessayée.
pub async fn run<C: Clock, P: Pause>(pool: &PgPool, clock: &C, pause: &mut P) {
    every(pause, limits::DRAFT_PURGE_INTERVAL, || async {
        let (timed, done) = pass_log::watch(Task::DraftPurge, purge(pool, clock.now())).await;
        match done {
            Ok(count) => timed.done(count),
            Err(error) => {
                tracing::warn!(%error, "purge des brouillons interrompue, nouvel essai au prochain passage");
                timed.failed(0);
            }
        }
    })
    .await;
}

async fn purge(pool: &PgPool, now: Timestamp) -> Result<u64, RepoError> {
    Ok(store::drafts::purge(pool, now).await?
        + store::ai_runs::purge(pool, now).await?
        + store::ai_texts::purge(pool, now).await?
        + store::ai_tags::purge(pool, now).await?
        + store::ai_sandbox::purge(pool, now).await?
        + store::ai_orders::purge(pool, now).await?)
}
