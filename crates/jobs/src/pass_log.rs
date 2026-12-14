//! Ligne de journal unique par passage de tâche de fond (P2-T19) : tâche, issue, éléments traités, durée. Rien d'autre.
//!
//! Chaque champ est un nombre ou un mot fixe du code : la ligne ne peut porter ni adresse, ni sujet, ni contenu. Un
//! passage qui n'avait rien à faire n'écrit rien (la plupart des tâches passent toutes les cinq secondes) : qu'une
//! tâche tourne encore, c'est son battement qui le dit (`/tasksz`). Un passage raté s'écrit en avertissement, à côté
//! de la ligne qui en donne la cause ; les vraies alarmes gardent leur propre ligne d'erreur.

use std::time::Instant;

/// Un passage en cours, chronométré depuis `start`. Il se termine par `done` ou par `failed`.
#[must_use = "un passage se termine par `done` ou `failed`, sinon sa ligne manque"]
pub struct Timed {
    task: &'static str,
    start: Instant,
}

/// Ouvre la ligne d'un passage. `task` est le nom de la tâche, le même que dans `/tasksz`.
pub fn start(task: &'static str) -> Timed {
    Timed { task, start: Instant::now() }
}

/// Nombre d'éléments, tel que la ligne le porte.
pub fn count(items: usize) -> u64 {
    u64::try_from(items).unwrap_or(u64::MAX)
}

impl Timed {
    /// Passage allé au bout, avec le nombre d'éléments qu'il a traités ; sans élément, aucune ligne.
    pub fn done(self, items: u64) {
        if items > 0 {
            let duration_ms = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);
            tracing::info!(task = self.task, outcome = "ok", items, duration_ms, "passage");
        }
    }

    /// Passage interrompu avant la fin (base, boîtes ou stockage illisibles) : il sera refait. `items` compte ce qu'il
    /// avait traité avant l'interruption.
    pub fn failed(self, items: u64) {
        let duration_ms = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);
        tracing::warn!(task = self.task, outcome = "failed", items, duration_ms, "passage");
    }
}
