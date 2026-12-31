//! Travail en base d'une requête web ou d'un passage de tâche de fond (P2-T19) : nombre de requêtes SQL, temps passé en
//! base, et rôle de l'agent reconnu. Ces chiffres vont dans la ligne « requete » ou « passage » du journal.
//!
//! Le journal de `app` signale chaque requête SQL finie par `note_query`, avec sa durée seulement : ni son texte ni ses
//! valeurs n'arrivent ici. Le compte suit son travail par une variable de fil posée à chaque tour (`Tallied`).

use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};
use std::time::Duration;

use domain::Role;

/// Une durée telle que le journal la porte : en millisecondes entières.
pub fn millis(elapsed: Duration) -> u64 {
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}

/// Ce qu'un travail accumule pendant son traitement.
#[derive(Debug, Default)]
pub struct Tally {
    queries: AtomicU32,
    db_micros: AtomicU64,
    role: OnceLock<Role>,
    /// Aucune connexion à la base obtenue à temps, au moins une fois.
    crowded: AtomicBool,
}

impl Tally {
    /// Nombre de requêtes SQL finies.
    pub fn queries(&self) -> u32 {
        self.queries.load(Ordering::Relaxed)
    }

    /// Leur durée cumulée, en millisecondes.
    pub fn db_ms(&self) -> u64 {
        millis(Duration::from_micros(self.db_micros.load(Ordering::Relaxed)))
    }

    /// Le rôle de l'agent reconnu ; aucun pour une tâche de fond.
    pub fn role(&self) -> Option<Role> {
        self.role.get().copied()
    }
}

thread_local! {
    /// Le compte du travail en cours sur ce fil : posé le temps de chaque tour de `Tallied`.
    static CURRENT: RefCell<Option<Arc<Tally>>> = const { RefCell::new(None) };
}

/// Remet en place le compte précédent du fil à la fin d'un tour, même si le traitement panique.
struct Restore(Option<Arc<Tally>>);

impl Drop for Restore {
    fn drop(&mut self) {
        let previous = self.0.take();
        // `try_with` : à la fin d'un fil, la variable peut déjà être détruite ; il n'y a alors plus rien à remettre.
        let _ = CURRENT.try_with(|current| current.replace(previous));
    }
}

/// Un travail, avec son compte posé sur le fil à chaque tour : ce qui se passe pendant ce tour (une requête SQL qui
/// finit, une session reconnue) est porté à ce compte, et à aucun autre.
#[must_use = "un travail ne fait rien tant qu'il n'est pas attendu"]
pub struct Tallied<F> {
    inner: Pin<Box<F>>,
    tally: Arc<Tally>,
}

impl<F: Future> Tallied<F> {
    pub fn new(tally: &Arc<Tally>, work: F) -> Self {
        Self { inner: Box::pin(work), tally: Arc::clone(tally) }
    }
}

impl<F: Future> Future for Tallied<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<F::Output> {
        let mine = Some(Arc::clone(&self.tally));
        let _restore = Restore(CURRENT.try_with(|current| current.replace(mine)).unwrap_or_default());
        self.inner.as_mut().poll(context)
    }
}

/// `work`, à lancer dans une tâche à part, porté au compte du travail en cours sur ce fil.
pub fn carried<F: Future>(work: F) -> Tallied<F> {
    let current = CURRENT.try_with(|current| current.borrow().clone()).ok().flatten();
    Tallied::new(&current.unwrap_or_default(), work)
}

/// Signale une requête SQL finie, avec sa durée : elle est portée au compte du travail en cours sur ce fil. Hors d'un
/// travail compté, ne fait rien. Appelée par le journal de `app`, qui ne lit de chaque requête SQL que sa durée.
pub fn note_query(elapsed: Duration) {
    let _ = CURRENT.try_with(|current| {
        if let Some(tally) = current.borrow().as_ref() {
            tally.queries.fetch_add(1, Ordering::Relaxed);
            tally.db_micros.fetch_add(u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX), Ordering::Relaxed);
        }
    });
}

/// Signale une erreur de la base : seule est retenue l'attente d'une connexion qui n'est pas venue à temps (P2-T56b), parce
/// que toutes sont prises ou que la base ne répond pas : sqlx ne dit pas lequel. Le même travail peut réussir plus tard.
/// À appeler partout où une lecture du site rend une erreur brute de sqlx.
pub fn note_error(error: &sqlx::Error) {
    if matches!(error, sqlx::Error::PoolTimedOut) {
        let _ = CURRENT.try_with(|current| {
            if let Some(tally) = current.borrow().as_ref() {
                tally.crowded.store(true, Ordering::Relaxed);
            }
        });
    }
}

/// Le travail en cours sur ce fil a-t-il manqué d'une connexion à la base (`note_error`) ?
#[must_use]
pub fn crowded() -> bool {
    let read = |current: &RefCell<Option<Arc<Tally>>>| {
        current.borrow().as_ref().is_some_and(|tally| tally.crowded.load(Ordering::Relaxed))
    };
    CURRENT.try_with(read).unwrap_or_default()
}

/// Signale le rôle de l'agent reconnu par sa session, pour la ligne de la requête web en cours.
pub fn note_role(role: Role) {
    let _ = CURRENT.try_with(|current| {
        if let Some(tally) = current.borrow().as_ref() {
            // Une requête n'a qu'une session : un second appel dirait le même rôle.
            let _ = tally.role.set(role);
        }
    });
}
