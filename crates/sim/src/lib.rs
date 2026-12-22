//! Simulation déterministe (P2-T1, VERIFICATION §4), version légère : l'horloge et l'aléa sont injectés (`Clock`, `Rng`),
//! la base est un [`memory::MemoryRepo`] qui passe la même batterie de contrat que `store::conversation::PgRepo`
//! (`tests/contract.rs`) ; le simulateur (`world`) joue des scénarios tirés d'une graine et vérifie les invariants.
//! Crate de développement : `app` n'en dépend jamais.

pub mod memory;
pub mod repo;
pub mod world;
