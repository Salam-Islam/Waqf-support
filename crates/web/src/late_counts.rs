//! Compteurs « En retard » et « Bientôt en retard » (P2-T56c), les mêmes pour toute l'équipe : chaque écran les montre, et les
//! calculer lit toutes les demandes ouvertes. Quand plusieurs écrans les demandent en même temps, un seul calcul les sert
//! tous.
//!
//! Jamais un compte plus vieux que la demande : un écran ne prend que le résultat d'un calcul **commencé** après son
//! arrivée. Rien n'est donc gardé d'un écran au suivant ; au plus un calcul tourne, et un autre attend.

use std::future::Future;
use std::sync::{Mutex, PoisonError};

use domain::limits;
use store::conversation::RepoError;
use store::inbox::{self, LateCounts, SlaClock};

use crate::AppState;

/// Les compteurs, avec l'instant et les objectifs de leur calcul : une liste lue avec les mêmes montre ce qu'ils comptent.
pub(crate) type Counted = (LateCounts, SlaClock);

/// Ce qu'un calcul a rendu à ceux qui l'attendaient.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Counted(Counted),
    /// Aucune connexion libre à temps : ceux qui attendaient le disent aussi (503), sans refaire la queue un par un.
    Crowded,
    Failed,
}

#[derive(Debug, Default)]
struct Runs {
    /// Rang du dernier calcul commencé.
    started: u64,
    /// Rang et résultat du dernier calcul fini.
    done: Option<(u64, Outcome)>,
}

#[derive(Debug, Default)]
pub(crate) struct Shared {
    /// Tenu par l'écran qui calcule.
    turn: tokio::sync::Mutex<()>,
    runs: Mutex<Runs>,
}

impl Shared {
    fn runs<T>(&self, change: impl FnOnce(&mut Runs) -> T) -> T {
        change(&mut self.runs.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Le résultat d'un calcul commencé après cet appel : celui d'un autre s'il y en a un, sinon `count`. Au-delà de
    /// `LATE_COUNTS_WAIT` à attendre son tour, la même erreur que faute de connexion : un calcul bloqué ne retient pas les autres.
    async fn read(&self, count: impl Future<Output = Result<Counted, RepoError>>) -> Result<Counted, RepoError> {
        let mine = self.runs(|runs| runs.started).saturating_add(1);
        let turn = tokio::time::timeout(limits::LATE_COUNTS_WAIT, self.turn.lock()).await;
        let _turn = turn.map_err(|_| sqlx::Error::PoolTimedOut)?;
        match self.runs(|runs| runs.done.filter(|(run, _)| *run >= mine)) {
            Some((_, Outcome::Counted(counted))) => return Ok(counted),
            Some((_, Outcome::Crowded)) => return Err(sqlx::Error::PoolTimedOut.into()),
            Some((_, Outcome::Failed)) => return Err(RepoError::Database { sqlstate: None }),
            None => {}
        }
        // Abandonné en chemin (navigateur parti), ce rang n'a pas de résultat : le suivant calcule à son tour.
        let run = self.runs(|runs| {
            runs.started = runs.started.saturating_add(1);
            runs.started
        });
        let counted = count.await;
        let outcome = match &counted {
            Ok(counted) => Outcome::Counted(*counted),
            Err(_) if store::tally::crowded() => Outcome::Crowded,
            Err(_) => Outcome::Failed,
        };
        self.runs(|runs| runs.done = Some((run, outcome)));
        counted
    }
}

/// Les compteurs du moment, avec les objectifs et le seuil en vigueur. Ne pas appeler en tenant une connexion.
pub(crate) async fn read(state: &AppState) -> Result<Counted, RepoError> {
    let count = async {
        let mut conn = state.pool.acquire().await?;
        let set = state.service.get();
        let sla = SlaClock { policy: set.sla, soon: set.reminders.soon(), now: state.clock.now() };
        Ok((inbox::late_counts(&mut conn, sla).await?, sla))
    };
    state.late.read(count).await
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::time::Duration;

    use domain::Timestamp;
    use tokio::sync::Notify;

    use super::*;

    type R = Result<(), Box<dyn std::error::Error>>;

    fn counted(late: i64) -> Counted {
        let policy = domain::sla::SlaPolicy::default();
        (LateCounts { late, soon: 0 }, SlaClock { policy, soon: Duration::ZERO, now: Timestamp::EPOCH })
    }

    /// Dix écrans arrivent pendant un calcul : ils partagent le suivant, commencé après eux ; un onzième, seul, calcule.
    #[tokio::test]
    async fn ac_p2_t56_screens_that_wait_share_one_fresh_count() -> R {
        let (shared, gate, runs) = (Arc::new(Shared::default()), Arc::new(Notify::new()), Arc::new(AtomicI64::new(0)));
        let ask = |held: bool| {
            let (shared, gate, runs) = (shared.clone(), gate.clone(), runs.clone());
            tokio::spawn(async move {
                let count = async {
                    let run = runs.fetch_add(1, Ordering::SeqCst) + 1;
                    if held {
                        gate.notified().await;
                    }
                    Ok(counted(run))
                };
                shared.read(count).await
            })
        };
        let first = ask(true);
        while runs.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        let waiting: Vec<_> = (0..10).map(|_| ask(false)).collect();
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        gate.notify_one();
        assert_eq!(first.await??, counted(1));
        for screen in waiting {
            assert_eq!(screen.await??, counted(2), "jamais le calcul commencé avant l'arrivée de l'écran");
        }
        assert_eq!(ask(false).await??, counted(3), "rien n'est gardé pour l'écran suivant");
        Ok(())
    }

    /// Un écran parti pendant son calcul, ou un calcul en échec, ne bloque pas les suivants.
    #[tokio::test]
    async fn ac_p2_t56_a_lost_or_failed_count_leaves_the_next_screen_free() -> R {
        let shared = Arc::new(Shared::default());
        let lost = tokio::spawn({
            let shared = shared.clone();
            async move { shared.read(std::future::pending()).await }
        });
        while shared.runs(|runs| runs.started) == 0 {
            tokio::task::yield_now().await;
        }
        lost.abort();
        assert_eq!(shared.read(async { Ok(counted(4)) }).await?, counted(4));
        let failed = shared.read(async { Err(RepoError::Corrupt) }).await;
        assert!(matches!(failed, Err(RepoError::Corrupt)), "{failed:?}");
        assert_eq!(shared.read(async { Ok(counted(5)) }).await?, counted(5));
        Ok(())
    }

    /// Ceux qui attendaient un calcul en échec le savent tout de suite, au lieu de le retenter chacun à son tour.
    #[tokio::test]
    async fn ac_p2_t56_a_failed_count_is_told_to_every_waiting_screen() {
        let (shared, tries) = (Shared::default(), AtomicI64::new(0));
        let ask = || {
            store::tally::carried(async {
                let count = async {
                    tries.fetch_add(1, Ordering::SeqCst);
                    tokio::task::yield_now().await;
                    Err(RepoError::Corrupt)
                };
                (shared.read(count).await.is_err(), store::tally::crowded())
            })
        };
        let (a, b, c, d) = tokio::join!(ask(), ask(), ask(), ask());
        assert_eq!([a, b, c, d], [(true, false); 4], "une panne n'est pas un manque de connexion");
        assert_eq!(tries.load(Ordering::SeqCst), 2, "un pour le premier écran, un pour les trois arrivés pendant");
    }
    /// Faute de connexion, chaque écran qui attendait le sait pour lui-même : le sien aussi répondra 503.
    #[tokio::test]
    async fn ac_p2_t56_a_crowded_count_is_crowded_for_every_waiting_screen() {
        let shared = Shared::default();
        let ask = || {
            store::tally::carried(async {
                let count = async {
                    tokio::task::yield_now().await;
                    Err(sqlx::Error::PoolTimedOut.into())
                };
                (shared.read(count).await.is_err(), store::tally::crowded())
            })
        };
        let (a, b, c) = tokio::join!(ask(), ask(), ask());
        assert_eq!([a, b, c], [(true, true); 3]);
    }

    /// P2-T56e : un calcul bloqué ne retient pas les autres écrans. Ils répondent 503 au bout de `LATE_COUNTS_WAIT`, pas avant.
    #[tokio::test(start_paused = true)]
    async fn ac_p2_t56_a_stuck_count_does_not_hold_the_others() {
        let shared = Shared::default();
        let stuck = shared.read(std::future::pending());
        let waiting = store::tally::carried(async {
            tokio::task::yield_now().await;
            let start = tokio::time::Instant::now();
            (shared.read(async { Ok(counted(1)) }).await.is_err(), store::tally::crowded(), start.elapsed())
        });
        let (refused, crowded, waited) = tokio::select! {
            biased;
            _ = stuck => (false, false, Duration::ZERO),
            seen = waiting => seen,
        };
        assert!(refused && crowded, "refusé comme faute de connexion");
        assert!((limits::LATE_COUNTS_WAIT..limits::LATE_COUNTS_WAIT * 2).contains(&waited), "{waited:?}");
    }
}
