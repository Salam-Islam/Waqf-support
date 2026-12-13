//! P1-T18b : battement des tâches de fond. Une tâche relancée par la surveillance est vivante au sens du processus ;
//! le battement dit si sa boucle **tourne encore** : bloquée, ou morte à chaque relance, elle se tait et la sonde le voit.

use std::time::Duration;

use domain::Timestamp;
use domain::limits::TASK_STALL_GRACE;
use domain::ports::TaskHealth;
use jobs::heartbeat::Heartbeats;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_796_205_600_000_000; // 2026-12-02 10:00 UTC

fn after(delay: Duration) -> TestResult<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW + i64::try_from(delay.as_micros())?)?)
}

const SECOND: Duration = Duration::from_secs(1);

#[test]
fn ac_p1_t18_new_task_has_one_grace_period_to_beat() -> TestResult {
    let beats = Heartbeats::default();
    let _beat = beats.beat("envoi", after(Duration::ZERO)?);
    assert_eq!(beats.stalled(after(TASK_STALL_GRACE)?), [""; 0], "à l'échéance exacte : pas encore muette");
    assert_eq!(beats.stalled(after(TASK_STALL_GRACE + SECOND)?), ["envoi"]);
    Ok(())
}

#[test]
fn ac_p1_t18_beat_covers_the_announced_rest_plus_grace() -> TestResult {
    let beats = Heartbeats::default();
    let beat = beats.beat("releve", after(Duration::ZERO)?);
    let rest = Duration::from_secs(3600);
    beat.mark(after(SECOND)?, rest);
    assert_eq!(beats.stalled(after(SECOND + rest + TASK_STALL_GRACE)?), [""; 0]);
    assert_eq!(beats.stalled(after(SECOND + rest + TASK_STALL_GRACE + SECOND)?), ["releve"]);
    // Un battement plus tard la rend de nouveau vivante.
    beat.mark(after(rest * 2)?, Duration::ZERO);
    assert_eq!(beats.stalled(after(rest * 2 + SECOND)?), [""; 0]);
    Ok(())
}

/// Une relance reprend le même battement sans repousser l'échéance : une tâche qui meurt à chaque relance avant
/// d'avoir fait un tour finit par être signalée.
#[test]
fn ac_p1_t18_restart_does_not_hide_a_task_that_never_completes_a_cycle() -> TestResult {
    let beats = Heartbeats::default();
    let _first = beats.beat("traitement", after(Duration::ZERO)?);
    let _restarted = beats.beat("traitement", after(TASK_STALL_GRACE)?);
    assert_eq!(beats.stalled(after(TASK_STALL_GRACE + SECOND)?), ["traitement"], "une seule ligne, échéance d'origine");
    Ok(())
}

/// Tâche arrêtée sur demande ou sans objet (aucune boîte, pas de stockage) : elle ne compte plus, même si un dernier
/// battement arrive après coup.
#[test]
fn ac_p1_t18_retired_task_is_never_stalled() -> TestResult {
    let beats = Heartbeats::default();
    let beat = beats.beat("releve", after(Duration::ZERO)?);
    let _other = beats.beat("envoi", after(Duration::ZERO)?);
    beat.retire();
    assert_eq!(beats.stalled(after(TASK_STALL_GRACE * 10)?), ["envoi"]);
    beat.mark(after(SECOND)?, Duration::ZERO);
    assert_eq!(beats.stalled(after(TASK_STALL_GRACE * 10)?), ["envoi"], "retirée pour de bon");
    Ok(())
}

/// Une attente annoncée démesurée ne déborde pas : la boucle n'est simplement jamais dite muette avant son prochain battement.
#[test]
fn ac_p1_t18_huge_rest_does_not_overflow() -> TestResult {
    let beats = Heartbeats::default();
    let beat = beats.beat("envoi", after(Duration::ZERO)?);
    beat.mark(after(Duration::ZERO)?, Duration::MAX);
    assert_eq!(beats.stalled(after(TASK_STALL_GRACE * 1000)?), [""; 0]);
    beat.mark(after(SECOND)?, Duration::ZERO);
    assert_eq!(beats.stalled(after(TASK_STALL_GRACE + SECOND * 2)?), ["envoi"], "un battement normal reprend la main");
    Ok(())
}
