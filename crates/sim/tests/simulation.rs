//! Simulation déterministe (P2-T1b, VERIFICATION §4) : graines, rejeu, arrêt brutal, défaut injecté.

use sim::world::{Config, Crashes, Recovery, SIM_MAX_STEPS, SIM_STEPS, regressions, run};
use testkit::active_principal;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// 200 graines en test normal : aucun invariant violé, arrêts brutaux compris.
#[test]
fn ac_p2_t1_sim_200_seeds_hold_invariants() -> TestResult {
    let mut crashes = 0;
    let mut sent = 0;
    let (mut replies, mut refused, mut cancelled) = (0, 0, 0);
    for seed in 1..=200 {
        let report = run(seed, Config::default(), active_principal).map_err(|v| v.to_string())?;
        assert_eq!(report.steps, SIM_STEPS);
        crashes += report.crashes;
        sent += report.sent;
        replies += report.replies;
        refused += report.refused_replies;
        cancelled += report.cancelled_replies;
    }
    // Le scénario fait vraiment ce qu'il prétend : des arrêts, des emails, des envois.
    assert!(crashes > 200, "{crashes} arrêts brutaux seulement");
    assert!(sent > 100, "{sent} envois seulement");
    // INV-4 (AC-COLLAB-2) : des réponses acceptées, et d'autres refusées sur la même version.
    assert!(replies > 500 && refused > 200, "{replies} réponses acceptées, {refused} refusées");
    assert!(cancelled > 20, "{cancelled} réponses annulées seulement");
    Ok(())
}

/// Les graines de `regressions.txt` sont rejouées à chaque fois.
#[test]
fn ac_p2_t1_sim_regressions_replayed() -> TestResult {
    for seed in regressions(include_str!("../regressions.txt"))? {
        run(seed, Config::default(), active_principal).map_err(|v| v.to_string())?;
    }
    assert_eq!(regressions("# commentaire\n\n 42 \n7\n")?, [42, 7]);
    assert!(regressions("42\nquarante-deux\n").is_err(), "une ligne illisible n'est pas ignorée");
    Ok(())
}

/// Même graine, même scénario, même bilan ; une autre graine, un autre scénario.
#[test]
fn ac_p2_t1_sim_same_seed_same_run() -> TestResult {
    let first = run(42, Config::default(), active_principal).map_err(|v| v.to_string())?;
    assert_eq!(run(42, Config::default(), active_principal).map_err(|v| v.to_string())?, first);
    assert_ne!(run(43, Config::default(), active_principal).map_err(|v| v.to_string())?.trace, first.trace);
    Ok(())
}

/// Panne brutale : arrêts à un pas quelconque, puis reprise. Aucune demande perdue (vérifié à la vidange), aucun email
/// envoyé deux fois ; un envoi interrompu finit « résultat inconnu », avec son alerte, jamais renvoyé.
#[test]
fn ac_p2_t1_sim_crash_loses_nothing_sends_once() -> TestResult {
    let config = Config { steps: 600, ..Config::default() };
    let (mut crashes, mut unknown, mut emails) = (0, 0, 0);
    for seed in 1_000..1_050 {
        let report = run(seed, config, active_principal).map_err(|v| v.to_string())?;
        crashes += report.crashes;
        unknown += report.unknown;
        emails += report.emails;
    }
    assert!(crashes > 100 && emails > 1_000, "{crashes} arrêts, {emails} emails");
    assert!(unknown > 0, "aucun arrêt n'est tombé pendant un envoi : la panne n'est pas exercée");
    // Sans arrêt, rien n'est jamais inconnu.
    for seed in 1_000..1_020 {
        let report =
            run(seed, Config { crashes: Crashes::Never, ..config }, active_principal).map_err(|v| v.to_string())?;
        assert_eq!((report.crashes, report.unknown), (0, 0));
    }
    Ok(())
}

/// La simulation attrape un vrai défaut : un travailleur qui, après un arrêt, renvoie ce qu'il croit inachevé au lieu
/// de balayer, envoie deux fois.
#[test]
fn ac_p2_t1_sim_catches_resend_after_crash() {
    let faulty = Config { recovery: Recovery::ResendUnfinished, ..Config::default() };
    let caught = (1..=200).find_map(|seed| run(seed, faulty, active_principal).err());
    let caught = caught.map(|v| v.rule);
    assert_eq!(caught, Some("envoi en double"));
}

/// Un scénario finit toujours : le nombre de pas est borné.
#[test]
fn ac_p2_t1_sim_steps_bounded() -> TestResult {
    let report =
        run(7, Config { steps: u32::MAX, crashes: Crashes::Never, recovery: Recovery::Sweep }, active_principal);
    assert_eq!(report.map_err(|v| v.to_string())?.steps, SIM_MAX_STEPS);
    Ok(())
}
