//! Purge des brouillons (P1-T12f) : un brouillon non enregistré depuis `DRAFT_KEEP` est oublié. Le texte en cours
//! d'écriture est une donnée personnelle : il ne reste pas en base sans limite.

use domain::limits;
use domain::ports::Clock;
use sqlx::PgPool;

use crate::pass_log;
use crate::reception::Pause;
use crate::supervise::every;

/// Un passage par `DRAFT_PURGE_INTERVAL`, jusqu'à l'arrêt ; une panne de base est journalisée et réessayée.
pub async fn run<C: Clock, P: Pause>(pool: &PgPool, clock: &C, pause: &mut P) {
    every(pause, limits::DRAFT_PURGE_INTERVAL, || async {
        let timed = pass_log::start("purge_brouillons");
        match store::drafts::purge(pool, clock.now()).await {
            Ok(count) => timed.done(count),
            Err(error) => {
                tracing::warn!(%error, "purge des brouillons interrompue, nouvel essai au prochain passage");
                timed.failed(0);
            }
        }
    })
    .await;
}
