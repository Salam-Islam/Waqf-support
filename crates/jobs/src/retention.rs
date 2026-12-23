//! Tâche `retention` (P2-T8b4, SPEC F-GDPR-1) : applique les durées de conservation réglées dans l'application (P2-T8a),
//! sinon dans `[retention]`, relues avant chaque lot. Aucune durée : elle ne fait rien. À l'essai (`mode = "count"`), elle compte et ne supprime rien. Sinon elle marque les
//! éléments en base, par petits lots ; la tâche `effacement` supprime leurs fichiers. Les journaux ne citent que des
//! nombres.

use std::time::Duration;

use domain::ports::Clock;
use domain::retention::{RetentionMode, RetentionPolicy};
use domain::{Timestamp, limits};
use sqlx::PgPool;
use store::conversation::RepoError;
use store::retention::{self, Due, RawCursor};
use store::service_settings::Live;

use crate::pass_log::{self, Task};
use crate::reception::Pause;

/// L'instant avant lequel un élément a dépassé `keep` ; `None` si la durée n'est pas réglée.
fn cutoff(keep: Option<Duration>, now: Timestamp) -> Option<Timestamp> {
    keep.and_then(|keep| now.checked_sub(keep).ok())
}

/// L'essai : ce qu'une suppression emporterait à `now` (bruts, fichiers envoyés). Rien n'est écrit.
pub async fn count(pool: &PgPool, policy: RetentionPolicy, now: Timestamp) -> Result<(Due, Due), RepoError> {
    let mut due = (Due::default(), Due::default());
    if let Some(cutoff) = cutoff(policy.raw(), now) {
        due.0 = retention::due_raws(pool, cutoff).await?;
    }
    if let Some(cutoff) = cutoff(policy.sent_files(), now) {
        due.1 = retention::due_sent_files(pool, cutoff).await?;
    }
    Ok(due)
}

/// Un lot de chaque sorte, marqué en base. Rend les nombres de bruts et de fichiers envoyés.
pub async fn purge(
    pool: &PgPool,
    policy: RetentionPolicy,
    now: Timestamp,
    after: &mut RawCursor,
) -> Result<(usize, usize), RepoError> {
    let mut done = (0, 0);
    if let Some(cutoff) = cutoff(policy.raw(), now) {
        done.0 = retention::purge_raws(pool, cutoff, now, after).await?;
    }
    if let Some(cutoff) = cutoff(policy.sent_files(), now) {
        done.1 = retention::purge_sent_files(pool, cutoff, now).await?;
    }
    Ok(done)
}

/// Un passage par `RETENTION_PERIOD` ; après un lot plein ou un échec, le suivant vient après `RETENTION_BATCH_PAUSE`.
/// Réglages illisibles : rien n'est supprimé.
pub async fn run<C: Clock, P: Pause>(pool: &PgPool, live: &Live, clock: &C, pause: &mut P) {
    let mut after = RawCursor::default();
    loop {
        let (read, set) = pass_log::watch(Task::Retention, live.reload(pool)).await;
        let rest = match set.map(|set| set.settings.retention) {
            Ok(None) => limits::RETENTION_PERIOD,
            Ok(Some(policy)) => match policy.mode() {
                RetentionMode::Count => try_out(pool, policy, clock.now()).await,
                RetentionMode::Delete => pass(pool, policy, clock.now(), &mut after).await,
            },
            Err(error) => {
                tracing::warn!(%error, "rétention : réglages illisibles, rien n'est supprimé, nouvel essai");
                read.failed(0);
                limits::RETENTION_BATCH_PAUSE
            }
        };
        if !pause.pause(rest).await {
            return;
        }
    }
}

async fn try_out(pool: &PgPool, policy: RetentionPolicy, now: Timestamp) -> Duration {
    let (timed, due) = pass_log::watch(Task::Retention, count(pool, policy, now)).await;
    match due {
        Ok((raws, sent)) => {
            tracing::info!(
                raws = raws.items,
                raw_bytes = raws.bytes,
                sent_files = sent.items,
                sent_bytes = sent.bytes,
                "rétention à l'essai : seraient supprimés, rien ne l'est"
            );
            timed.done(0);
            limits::RETENTION_PERIOD
        }
        Err(error) => {
            tracing::warn!(%error, "rétention à l'essai interrompue, nouvel essai");
            timed.failed(0);
            limits::RETENTION_BATCH_PAUSE
        }
    }
}

async fn pass(pool: &PgPool, policy: RetentionPolicy, now: Timestamp, after: &mut RawCursor) -> Duration {
    let (timed, purged) = pass_log::watch(Task::Retention, purge(pool, policy, now, after)).await;
    match purged {
        Ok((raws, sent)) => {
            timed.done(pass_log::count(raws.saturating_add(sent)));
            if raws.max(sent) >= usize::from(limits::RETENTION_BATCH_MAX) {
                return limits::RETENTION_BATCH_PAUSE;
            }
            // Au tour suivant, depuis le début : un email rejoué entre-temps garde sa vieille date de réception.
            *after = RawCursor::default();
            limits::RETENTION_PERIOD
        }
        Err(error) => {
            tracing::warn!(%error, "rétention interrompue, nouvel essai");
            timed.failed(0);
            limits::RETENTION_BATCH_PAUSE
        }
    }
}
