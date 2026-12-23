//! Santé des tâches de fond, lue par la sonde interne `/tasksz` : les boucles muettes (P1-T18b), le verdict de l'email
//! canari (P2-T17), celui de l'empreinte d'audit (P2-T18), celui du rapprochement (P2-T10b), les réponses bloquées par
//! leur boîte (EMAIL §4.4), le dossier des indésirables introuvable (EMAIL §2) et celui de l'effacement (P2-T8b1-suite).
//! Que des noms fixes du code, jamais une donnée.

use std::sync::Arc;

use domain::ports::TaskHealth;
use domain::timestamp::Timestamp;

use crate::heartbeat::Heartbeats;
use crate::{audit_anchor, canary, erasure, outbox, reception, reconcile};

/// Le relevé des empreintes d'audit parties et le journal ne concordent pas.
pub const AUDIT_GAP: &str = "audit_ecart";
/// L'empreinte d'audit due n'est pas partie, ou la tâche n'a pas pu faire son passage.
pub const ANCHOR_BROKEN: &str = "empreinte_en_panne";

#[derive(Debug, Clone, Default)]
pub struct Health {
    pub beats: Heartbeats,
    pub canary: Arc<canary::Verdict>,
    pub audit: Arc<audit_anchor::Verdict>,
    pub reconcile: Arc<reconcile::Verdict>,
    pub sending: Arc<outbox::Verdict>,
    pub reception: Arc<reception::Verdict>,
    pub erasure: Arc<erasure::Verdict>,
}

impl TaskHealth for Health {
    fn stalled(&self, now: Timestamp) -> Vec<&'static str> {
        let mut names = self.beats.stalled(now);
        let alarms = [
            (self.canary.lost() > 0, canary::LOST),
            (self.canary.broken(), canary::BROKEN),
            (self.audit.missing() > 0, AUDIT_GAP),
            (self.audit.broken(), ANCHOR_BROKEN),
            (self.reconcile.gaps() > 0, reconcile::GAP),
            (self.reconcile.partial(), reconcile::INCOMPLETE),
            (self.reconcile.waiting(), reconcile::WAITING),
            (self.reconcile.overdue(), reconcile::OVERDUE),
            (self.reconcile.broken(), reconcile::BROKEN),
            (self.sending.blocked(), outbox::BLOCKED),
            (self.reception.raised(), reception::JUNK_MISSING),
            (self.erasure.broken(), erasure::BROKEN),
            (self.erasure.revived() > 0, erasure::REVIVED),
        ];
        names.extend(alarms.into_iter().filter(|(raised, _)| *raised).map(|(_, name)| name));
        names
    }
}
