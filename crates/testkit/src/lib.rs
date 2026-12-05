//! Outils de test partagés : horloge et aléa simulés (jamais utilisés en production).

mod fake_clock;
mod principal;
mod seeded_rng;

pub use fake_clock::FakeClock;
pub use principal::{active_principal, send_worker_cap};
pub use seeded_rng::SeededRng;
