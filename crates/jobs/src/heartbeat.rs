//! Battement des tâches de fond (P1-T18b). La surveillance (`supervise`) relance une tâche **morte** ; elle ne voit pas
//! une boucle **bloquée** (appel qui ne rend jamais la main), ni une tâche qui meurt à chaque relance avant d'avoir fait
//! un tour. Chaque boucle bat donc au moment où elle se met en attente, en annonçant la durée de cette attente : passé
//! cette durée plus `TASK_STALL_GRACE`, sans nouveau battement, elle est dite muette.
//!
//! Ce que le battement ne voit pas :
//! - une boucle qui tourne mais échoue à chaque tour (mot de passe de boîte refusé) : elle bat, ses échecs sont au journal ;
//! - une tâche qui fait au moins un tour puis meurt, à chaque relance : elle bat à chaque fois ;
//! - une boucle bloquée parmi plusieurs qui partagent le même battement (une boîte parmi plusieurs dans la relève).
//!
//! L'heure est celle qu'on lui donne (horloge murale en production) : un saut d'horloge de plus de la marge fait dire
//! muettes des boucles saines jusqu'à leur battement suivant, un recul retarde d'autant la détection.

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use domain::limits;
use domain::ports::TaskHealth;
use domain::timestamp::Timestamp;

fn micros(duration: Duration) -> i64 {
    i64::try_from(duration.as_micros()).unwrap_or(i64::MAX)
}

/// Instant au-delà duquel le silence d'une boucle qui annonce `rest` d'attente à `now` n'est plus normal.
fn deadline(now: Timestamp, rest: Duration) -> i64 {
    now.as_unix_micros().saturating_add(micros(rest)).saturating_add(micros(limits::TASK_STALL_GRACE))
}

/// Battement d'une tâche.
#[derive(Debug)]
pub struct Beat {
    name: &'static str,
    deadline_us: AtomicI64,
    retired: AtomicBool,
}

impl Beat {
    /// La boucle vit, et s'apprête à attendre `rest`.
    pub fn mark(&self, now: Timestamp, rest: Duration) {
        self.deadline_us.store(deadline(now, rest), Ordering::Relaxed);
    }

    /// La tâche s'est arrêtée sur demande ou n'a rien à faire : elle ne compte plus, pour de bon.
    pub fn retire(&self) {
        self.retired.store(true, Ordering::Relaxed);
    }

    fn stalled(&self, now: Timestamp) -> bool {
        !self.retired.load(Ordering::Relaxed) && now.as_unix_micros() > self.deadline_us.load(Ordering::Relaxed)
    }
}

/// Les battements du processus, un par nom de tâche (des noms fixes du code : leur nombre est borné par lui).
/// Se clone : toutes les copies voient les mêmes battements.
#[derive(Debug, Clone, Default)]
pub struct Heartbeats {
    beats: Arc<Mutex<Vec<Arc<Beat>>>>,
}

impl Heartbeats {
    /// Battement de la tâche `name`. Créé au premier appel, avec `TASK_STALL_GRACE` pour battre une première fois ;
    /// rendu tel quel ensuite : une relance ne repousse pas l'échéance, seul un tour de boucle le fait.
    pub fn beat(&self, name: &'static str, now: Timestamp) -> Arc<Beat> {
        let mut beats = self.beats.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = beats.iter().find(|beat| beat.name == name) {
            return Arc::clone(known);
        }
        let first = AtomicI64::new(deadline(now, Duration::ZERO));
        let beat = Arc::new(Beat { name, deadline_us: first, retired: AtomicBool::new(false) });
        beats.push(Arc::clone(&beat));
        beat
    }
}

impl TaskHealth for Heartbeats {
    fn stalled(&self, now: Timestamp) -> Vec<&'static str> {
        let beats = self.beats.lock().unwrap_or_else(PoisonError::into_inner);
        beats.iter().filter(|beat| beat.stalled(now)).map(|beat| beat.name).collect()
    }
}
