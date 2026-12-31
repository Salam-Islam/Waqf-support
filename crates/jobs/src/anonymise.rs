//! Tâche `anonymisation` (P2-T8b5, SPEC F-GDPR-1) : rend anonymes les demandes des personnes dont tout est fini depuis la durée
//! réglée. Éteinte tant que le propriétaire ne l'a pas cochée (`anonymise_months`), relue avant chaque personne : décocher arrête la
//! suite. Les fichiers mis de côté sont supprimés par la tâche `effacement`. Les journaux ne citent que des nombres.

use domain::authz::CanErasePerson;
use domain::ports::Clock;
use domain::{ContactId, Timestamp, limits};
use sqlx::PgPool;
use store::anonymise;
use store::conversation::RepoError;
use store::erasure::ErasureError;
use store::service_settings::Live;

use crate::erasure::outage;
use crate::pass_log::{self, Task};
use crate::reception::Pause;

/// Ce qu'un lot a fait. `busy` : un email attendait ou une fiche était verrouillée ; `failed` : la base a refusé la fiche. Les deux sont
/// sautés, et repris au tour suivant.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pass {
    pub done: usize,
    pub busy: usize,
    pub failed: usize,
}

/// Un lot, après `after`, qui avance jusqu'au dernier vu et revient à `None` quand le tour est fini.
pub async fn pass(
    pool: &PgPool,
    before: Timestamp,
    now: Timestamp,
    after: &mut Option<ContactId>,
) -> Result<Pass, RepoError> {
    let mut pass = Pass::default();
    let batch = anonymise::aged(pool, before, *after).await?;
    let full = batch.len() >= usize::from(limits::ANONYMISE_BATCH_MAX);
    for contact in batch {
        let mut conn = pool.acquire().await?;
        match anonymise::anonymise(&mut conn, &CanErasePerson::for_aged_requests(), contact, now).await {
            Ok(done) => pass.done += usize::from(done),
            Err(ErasureError::Busy) => pass.busy += 1,
            Err(ErasureError::Store(error)) if outage(&error) => return Err(error),
            Err(_) => pass.failed += 1,
        }
        *after = Some(contact);
    }
    if !full {
        *after = None;
    }
    Ok(pass)
}

/// Un tour par `RETENTION_PERIOD`, lot par lot. Réglages illisibles : rien ne change.
pub async fn run<C: Clock, P: Pause>(pool: &PgPool, live: &Live, clock: &C, pause: &mut P) {
    let mut after = None;
    // Personnes reportées depuis le début du tour.
    let mut postponed = 0_usize;
    loop {
        let work = async {
            let keep = live.reload(pool).await?.settings.kept.anonymise();
            let now = clock.now();
            // Option éteinte, ou date d'avant 1970.
            let Some(before) = keep.and_then(|keep| now.checked_sub(keep).ok()) else {
                after = None;
                postponed = 0;
                return Ok(Pass::default());
            };
            pass(pool, before, now, &mut after).await
        };
        let (timed, outcome) = pass_log::watch(Task::Anonymise, work).await;
        let rest = match outcome {
            Ok(pass) => {
                if pass.failed > 0 {
                    tracing::error!(
                        contacts = pass.failed,
                        "personnes impossibles à rendre anonymes, nouvel essai au prochain tour"
                    );
                    timed.failed(pass_log::count(pass.done));
                } else {
                    timed.done(pass_log::count(pass.done));
                }
                postponed = postponed.saturating_add(pass.busy);
                if after.is_some() {
                    limits::RETENTION_BATCH_PAUSE
                } else {
                    // Voulu, mais dit une fois par tour : sinon l'option cochée semble ne rien faire.
                    if postponed > 0 {
                        tracing::info!(
                            contacts = postponed,
                            "personnes reportées au prochain tour : un email attend son traitement, ou leur fiche est occupée"
                        );
                    }
                    postponed = 0;
                    limits::RETENTION_PERIOD
                }
            }
            Err(error) => {
                tracing::warn!(%error, "anonymisation interrompue, nouvel essai");
                timed.failed(0);
                limits::RETENTION_BATCH_PAUSE
            }
        };
        if !pause.pause(rest).await {
            return;
        }
    }
}
