//! Ligne de journal unique par passage de tâche de fond (P2-T19) : tâche, issue, éléments traités, durée, nombre de
//! requêtes SQL et temps passé en base. Rien d'autre.
//!
//! Chaque champ est un nombre ou un mot fixe du code : la ligne ne peut porter ni adresse, ni sujet, ni contenu. Un
//! passage qui n'avait rien à faire n'écrit rien (la plupart des tâches passent toutes les cinq secondes) : qu'une
//! tâche tourne encore, c'est son battement qui le dit (`/tasksz`). Un passage raté s'écrit en avertissement, à côté
//! de la ligne qui en donne la cause ; les vraies alarmes gardent leur propre ligne d'erreur.

use std::future::Future;
use std::sync::Arc;
use std::time::Instant;

use store::tally::{Tallied, Tally, millis};

/// Les tâches qui écrivent une ligne « passage ». Liste fermée : aucun texte libre ne peut servir de nom de tâche.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Task {
    Processing,
    QueueCheck,
    Sending,
    Notices,
    SentCheck,
    SentCopy,
    Wake,
    Deadlines,
    AttachmentPurge,
    DraftPurge,
    AccessPurge,
    ImageCopy,
    Antivirus,
    Canary,
    AuditAnchor,
    Reconcile,
    MailArchive,
    Erasure,
    Retention,
    Anonymise,
    FullExport,
    AiDrafts,
}

impl Task {
    /// Le nom écrit au journal, le même que dans `/tasksz` (sauf `annonces`, qui bat avec `envoi`, et `copie_envoyes`, avec
    /// `controle_envoyes`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Processing => "traitement",
            Self::QueueCheck => "controle_file",
            Self::Sending => "envoi",
            Self::Notices => "annonces",
            Self::SentCheck => "controle_envoyes",
            Self::SentCopy => "copie_envoyes",
            Self::Wake => "reveil",
            Self::Deadlines => "echeances",
            Self::AttachmentPurge => "purge_pieces_jointes",
            Self::DraftPurge => "purge_brouillons",
            Self::AccessPurge => "purge_acces",
            Self::ImageCopy => "copie_images",
            Self::Antivirus => "antivirus",
            Self::Canary => "canari",
            Self::AuditAnchor => "empreinte_audit",
            Self::Reconcile => "rapprochement",
            Self::MailArchive => "archivage",
            Self::Erasure => "effacement",
            Self::Retention => "retention",
            Self::Anonymise => "anonymisation",
            Self::FullExport => "copie_complete",
            Self::AiDrafts => "brouillons_ia",
        }
    }
}

/// Un passage chronométré par `watch`. Il se termine par `done` ou par `failed`.
#[must_use = "un passage se termine par `done` ou `failed`, sinon sa ligne manque"]
pub struct Timed {
    task: Task,
    start: Instant,
    tally: Arc<Tally>,
}

/// Mène le passage `work` en comptant son temps et ses requêtes SQL. Seul moyen d'obtenir un `Timed` : une ligne ne peut
/// pas annoncer zéro requête parce qu'on aurait oublié de les compter.
pub async fn watch<F: Future>(task: Task, work: F) -> (Timed, F::Output) {
    let timed = Timed { task, start: Instant::now(), tally: Arc::default() };
    let output = Tallied::new(&timed.tally, work).await;
    (timed, output)
}

/// Nombre d'éléments, tel que la ligne le porte.
pub fn count(items: usize) -> u64 {
    u64::try_from(items).unwrap_or(u64::MAX)
}

impl Timed {
    /// Passage allé au bout, avec le nombre d'éléments qu'il a traités ; sans élément, aucune ligne.
    pub fn done(self, items: u64) {
        if items > 0 {
            let (task, duration_ms) = (self.task.as_str(), millis(self.start.elapsed()));
            let (queries, db_ms) = (self.tally.queries(), self.tally.db_ms());
            tracing::info!(task, outcome = "ok", items, duration_ms, queries, db_ms, "passage");
        }
    }

    /// Passage interrompu avant la fin (base, boîtes ou stockage illisibles) : il sera refait. `items` compte ce qu'il
    /// avait traité avant l'interruption.
    pub fn failed(self, items: u64) {
        let (task, duration_ms) = (self.task.as_str(), millis(self.start.elapsed()));
        let (queries, db_ms) = (self.tally.queries(), self.tally.db_ms());
        tracing::warn!(task, outcome = "failed", items, duration_ms, queries, db_ms, "passage");
    }
}
