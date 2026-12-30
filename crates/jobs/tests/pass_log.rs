//! P2-T19 : une ligne de journal par passage de tâche de fond, faite de champs fixes (tâche, issue, éléments traités,
//! durée, requêtes SQL, temps passé en base). Un passage qui n'avait rien à faire n'écrit rien : la plupart des tâches
//! passent toutes les cinq secondes.

mod support;

use std::time::Duration;

use jobs::pass_log::{self, Task};
use support::{Capture, pass_line};

#[tokio::test]
async fn ac_p2_t19_pass_line_has_fixed_fields_only() {
    let (capture, _guard) = Capture::install();
    let names = [
        (Task::Processing, "traitement"),
        (Task::Sending, "envoi"),
        (Task::Notices, "annonces"),
        (Task::SentCheck, "controle_envoyes"),
        (Task::SentCopy, "copie_envoyes"),
        (Task::Wake, "reveil"),
        (Task::Deadlines, "echeances"),
        (Task::AttachmentPurge, "purge_pieces_jointes"),
        (Task::DraftPurge, "purge_brouillons"),
        (Task::AccessPurge, "purge_acces"),
        (Task::ImageCopy, "copie_images"),
        (Task::Antivirus, "antivirus"),
        (Task::Canary, "canari"),
        (Task::AuditAnchor, "empreinte_audit"),
        (Task::Reconcile, "rapprochement"),
        (Task::MailArchive, "archivage"),
        (Task::Erasure, "effacement"),
        (Task::Retention, "retention"),
        (Task::Anonymise, "anonymisation"),
        (Task::FullExport, "copie_complete"),
        (Task::AiDrafts, "brouillons_ia"),
        (Task::QueueCheck, "controle_file"),
    ];
    for (task, name) in names {
        pass_log::watch(task, async {}).await.0.done(3);
        assert_eq!(capture.passes(), [pass_line("INFO", "ok", 3, name)]);
    }
}

#[tokio::test]
async fn ac_p2_t19_idle_pass_writes_nothing() {
    let (capture, _guard) = Capture::install();
    let idle = pass_log::watch(Task::Processing, async { store::tally::note_query(Duration::from_millis(1)) });
    idle.await.0.done(0);
    assert_eq!(capture.passes(), Vec::<Vec<(String, String)>>::new(), "même s'il a regardé en base");
}

#[tokio::test]
async fn ac_p2_t19_failed_pass_is_a_warning() {
    let (capture, _guard) = Capture::install();
    pass_log::watch(Task::Wake, async {}).await.0.failed(0);
    assert_eq!(capture.passes(), [pass_line("WARN", "failed", 0, "reveil")]);
    pass_log::watch(Task::Sending, async {}).await.0.failed(2);
    assert_eq!(capture.passes(), [pass_line("WARN", "failed", 2, "envoi")], "le déjà fait reste compté");
}

/// La ligne porte le nombre de requêtes SQL du passage et leur durée, pas ceux d'un passage mené de front.
#[tokio::test]
async fn ac_p2_t19_pass_line_counts_its_own_database_work() {
    let (capture, _guard) = Capture::install();
    let work = |queries: u64| async move {
        for _ in 0..queries {
            store::tally::note_query(Duration::from_millis(10));
            tokio::task::yield_now().await;
        }
        queries
    };
    let ((sending, two), (erasure, four)) =
        tokio::join!(pass_log::watch(Task::Sending, work(2)), pass_log::watch(Task::Erasure, work(4)));
    assert_eq!((two, four), (2, 4), "le résultat du passage est rendu tel quel");
    sending.done(1);
    erasure.failed(0);
    let read = |name: &'static str| move |line: &support::capture::Line| line.get(name).cloned().unwrap_or_default();
    let lines = capture.messages("passage");
    assert_eq!(lines.iter().map(read("queries")).collect::<Vec<_>>(), ["2", "4"]);
    assert_eq!(lines.iter().map(read("db_ms")).collect::<Vec<_>>(), ["20", "40"]);
}

#[test]
fn ac_p2_t19_counts_are_kept_whole() {
    assert_eq!((pass_log::count(0), pass_log::count(7)), (0, 7));
}
