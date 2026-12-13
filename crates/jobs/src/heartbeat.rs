//! Battement des tâches de fond (P1-T18b). La surveillance (`supervise`) relance une tâche **morte** ; elle ne voit pas
//! une boucle **bloquée** (appel qui ne rend jamais la main), ni une tâche qui meurt à chaque relance avant d'avoir fait
//! un tour. Chaque boucle bat donc au moment où elle se met en attente, en annonçant la durée de cette attente : passé
//! cette durée plus `TASK_STALL_GRACE`, sans nouveau battement, elle est dite muette.
//!
//! Limite : une boucle qui tourne mais échoue à chaque tour (mot de passe de boîte refusé, par exemple) bat toujours.
//! Ses échecs sont au journal, pas ici.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use domain::limits;
use domain::ports::TaskHealth;
use domain::timestamp::Timestamp;

/// Échéance d'une tâche retirée : jamais atteinte.
const RETIRED: i64 = i64::MAX;

fn micros(duration: Duration) -> i64 {
    i64::try_from(duration.as_micros()).unwrap_or(i64::MAX)
}

/// Battement d'une tâche : l'instant au-delà duquel son silence n'est plus normal.
#[derive(Debug)]
pub struct Beat {
    name: &'static str,
    deadline_us: AtomicI64,
}

impl Beat {
    /// La boucle vit, et s'apprête à attendre `rest`.
    pub fn mark(&self, now: Timestamp, rest: Duration) {
        let silence = micros(rest).saturating_add(micros(limits::TASK_STALL_GRACE));
        // Jamais `RETIRED` : une attente démesurée ne retire pas la tâche.
        let deadline = now.as_unix_micros().saturating_add(silence).min(RETIRED - 1);
        self.deadline_us.store(deadline, Ordering::Relaxed);
    }

    /// La tâche s'est arrêtée sur demande ou n'a rien à faire : elle ne compte plus.
    pub fn retire(&self) {
        self.deadline_us.store(RETIRED, Ordering::Relaxed);
    }

    fn stalled(&self, now: Timestamp) -> bool {
        now.as_unix_micros() > self.deadline_us.load(Ordering::Relaxed)
    }
}

/// Les battements du processus, un par nom de tâche. Se clone : toutes les copies voient les mêmes battements.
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
        let beat = Arc::new(Beat { name, deadline_us: AtomicI64::new(RETIRED - 1) });
        beat.mark(now, Duration::ZERO);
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
