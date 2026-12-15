//! P2-T19 : une ligne de journal par passage de tâche de fond, faite de champs fixes (tâche, issue, éléments traités,
//! durée). Un passage qui n'avait rien à faire n'écrit rien : la plupart des tâches passent toutes les cinq secondes.

mod support;

use jobs::pass_log;
use support::{Capture, pass_line};

#[test]
fn ac_p2_t19_pass_line_has_fixed_fields_only() {
    let (capture, _guard) = Capture::install();
    pass_log::start("traitement").done(3);
    assert_eq!(capture.passes(), [pass_line("INFO", "ok", 3, "traitement")]);
    pass_log::start("envoi").done(1);
    assert_eq!(capture.passes(), [pass_line("INFO", "ok", 1, "envoi")]);
}

#[test]
fn ac_p2_t19_idle_pass_writes_nothing() {
    let (capture, _guard) = Capture::install();
    pass_log::start("traitement").done(0);
    assert_eq!(capture.passes(), Vec::<Vec<(String, String)>>::new());
}

#[test]
fn ac_p2_t19_failed_pass_is_a_warning() {
    let (capture, _guard) = Capture::install();
    pass_log::start("reveil").failed(0);
    assert_eq!(capture.passes(), [pass_line("WARN", "failed", 0, "reveil")]);
    pass_log::start("envoi").failed(2);
    assert_eq!(capture.passes(), [pass_line("WARN", "failed", 2, "envoi")], "le déjà fait reste compté");
}

#[test]
fn ac_p2_t19_counts_are_kept_whole() {
    assert_eq!((pass_log::count(0), pass_log::count(7)), (0, 7));
}
