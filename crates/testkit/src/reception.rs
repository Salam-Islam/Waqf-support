//! Capacité du job de réception pour les tests de `store`, qui n'a pas le droit de la créer (`disallowed-methods`,
//! `clippy.toml`). `testkit` n'est qu'une dépendance de test.

use domain::authz::CanIngest;

/// La capacité que `jobs::processing` crée pour enregistrer un email reçu.
#[must_use]
pub fn reception_capability() -> CanIngest {
    CanIngest::for_reception_job()
}
