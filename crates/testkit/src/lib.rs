//! Outils de test partagés : horloge et aléa simulés, base de test modèle (jamais utilisés en production).

pub mod articles;
pub mod bot;
pub mod db;
pub mod erasure;

mod fake_clock;
mod principal;
mod reception;
mod seeded_rng;
mod send_worker;

pub use fake_clock::FakeClock;
pub use principal::{active_principal, active_principal_with, principal_with_table};
pub use reception::reception_capability;
pub use seeded_rng::SeededRng;
pub use send_worker::send_worker_capability;
