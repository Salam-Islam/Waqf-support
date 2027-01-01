//! P2-T19 : le travail en base est porté au compte de la requête web ou du passage en cours, et d'aucun autre.

use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Waker};
use std::time::Duration;

use domain::Role;
use store::tally::{Tallied, Tally, crowded, millis, note_error, note_query, note_role};

/// La durée est en millisecondes entières ; une durée démesurée sature au lieu de déborder.
#[test]
fn ac_p2_t19_duration_is_in_whole_milliseconds() {
    assert_eq!(millis(Duration::from_micros(1_500_999)), 1_500);
    assert_eq!(millis(Duration::ZERO), 0);
    assert_eq!(millis(Duration::MAX), u64::MAX);
}

/// Hors d'un travail compté, rien n'est compté ; et le premier rôle reconnu est gardé.
#[test]
fn ac_p2_t19_database_work_is_tallied_per_request() {
    let (first, second) = (Arc::new(Tally::default()), Arc::new(Tally::default()));
    note_query(Duration::from_millis(900));
    note_role(Role::Admin);
    let mut context = Context::from_waker(Waker::noop());
    let one = Tallied::new(&first, async {
        note_query(Duration::from_micros(1_500));
        note_query(Duration::from_micros(1_000));
        note_role(Role::Viewer);
        note_role(Role::Admin);
        "rendu"
    });
    assert_eq!(pin!(one).poll(&mut context), std::task::Poll::Ready("rendu"));
    let two = Tallied::new(&second, async { note_query(Duration::from_micros(7_000)) });
    assert!(pin!(two).poll(&mut context).is_ready());
    note_query(Duration::from_millis(900));
    let read = |tally: &Tally| (tally.queries(), tally.db_ms(), tally.role());
    assert_eq!(read(&first), (2, 2, Some(Role::Viewer)), "2,5 ms en deux requêtes");
    assert_eq!(read(&second), (1, 7, None));
}

/// Deux travaux menés de front sur le même fil (les boucles d'une même tâche) ne se mélangent pas, même quand chacun
/// rend la main au milieu.
#[tokio::test]
async fn ac_p2_t19_interleaved_works_keep_their_own_tally() {
    let (first, second) = (Arc::new(Tally::default()), Arc::new(Tally::default()));
    let work = |queries: u64| async move {
        for _ in 0..queries {
            note_query(Duration::from_millis(queries));
            tokio::task::yield_now().await;
        }
    };
    tokio::join!(Tallied::new(&first, work(3)), Tallied::new(&second, work(5)));
    assert_eq!((first.queries(), first.db_ms()), (3, 9));
    assert_eq!((second.queries(), second.db_ms()), (5, 25));
}

/// P2-T56b : seule l'attente d'une connexion qui ne vient pas marque le travail en cours, et lui seul.
#[test]
fn ac_p2_t56_only_a_missing_connection_marks_the_current_work() {
    let (first, second) = (Arc::new(Tally::default()), Arc::new(Tally::default()));
    note_error(&sqlx::Error::PoolTimedOut);
    assert!(!crowded(), "hors d'un travail compté");
    let mut context = Context::from_waker(Waker::noop());
    let one = Tallied::new(&first, async {
        note_error(&sqlx::Error::RowNotFound);
        let other_error = crowded();
        note_error(&sqlx::Error::PoolTimedOut);
        (other_error, crowded())
    });
    assert_eq!(pin!(one).poll(&mut context), std::task::Poll::Ready((false, true)));
    let two = Tallied::new(&second, async { crowded() });
    assert_eq!(pin!(two).poll(&mut context), std::task::Poll::Ready(false));
}
