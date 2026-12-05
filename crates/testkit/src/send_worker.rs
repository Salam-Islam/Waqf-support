//! Capacité du travailleur d'envoi pour les tests d'autres crates (`web`…), qui n'ont pas le droit de la créer
//! (`disallowed-methods`, `clippy.toml`). `testkit` n'est qu'une dépendance de test.

use domain::authz::CanRecordSend;

/// La capacité que `jobs::outbox` crée pour réserver et clore les envois.
#[must_use]
pub fn send_worker_capability() -> CanRecordSend {
    CanRecordSend::for_send_worker()
}
