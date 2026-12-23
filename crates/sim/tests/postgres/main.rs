//! P2-T1c1 : la même vie jouée par le vrai code (`jobs`, `store`) sur un vrai PostgreSQL et par le modèle `MemoryRepo`,
//! comparés après chaque pas (VERIFICATION §4). La graine choisit : un email arrive (parfois en double, d'un autre
//! expéditeur, ou en réponse), la relève, le traitement, un geste d'agent (parfois sur un état périmé), une réponse
//! publique, son annulation ou son renvoi, un compte qui change, les échéances, l'envoi des annonces et des réponses, le
//! temps. Le processus peut mourir à n'importe quel ordre SQL (`gate`), réponse de la base perdue comprise.
//!
//! Un seul fil. L'heure de la base suit l'heure simulée pour les colonnes que l'outbox compare (`sim_now`) ; ailleurs,
//! l'heure est un paramètre du vrai code. Données inventées, domaines `example.*`.

mod follow;
mod gate;
mod life;
mod snapshot;

use life::{Fault, Life, Outcome, Scene};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

async fn live(seed: u64, steps: u32, fault: Fault) -> TestResult<Outcome> {
    let (admin, db) = testkit::db::fresh().await?;
    let outcome = Life::start(seed, admin, fault).await?.play(steps).await;
    drop(db);
    outcome.map_err(|e| format!("graine {seed} : {e}").into())
}

/// Pas d'une vie avant sa vidange.
const STEPS: u32 = 120;

/// Graines jouées à chaque `just check` ; `SIM_PG_SEEDS=<première>-<dernière>` en joue d'autres (`just sim-pg`).
fn seeds() -> TestResult<std::ops::RangeInclusive<u64>> {
    let Ok(text) = std::env::var("SIM_PG_SEEDS") else { return Ok(1..=6) };
    let (first, last) = text.split_once('-').unwrap_or((&text, &text));
    Ok(first.parse()?..=last.parse()?)
}

#[tokio::test]
async fn ac_p2_t1_pg_seeds_match_model() -> TestResult {
    let mut failed = Vec::new();
    for seed in seeds()? {
        match live(seed, STEPS, Fault::None).await {
            Ok(outcome) => println!("graine {seed} : {outcome:?}"),
            Err(error) => {
                println!("{error}");
                failed.push(error.to_string());
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
    Ok(())
}

/// Même graine, mêmes ordres SQL, mêmes arrêts, même bilan.
#[tokio::test]
async fn ac_p2_t1_pg_same_seed_same_run() -> TestResult {
    let first = live(7, 60, Fault::None).await?;
    assert_eq!(live(7, 60, Fault::None).await?, first);
    Ok(())
}

/// Chaque ordre SQL de chaque scène est une mort possible : aucune ne laisse un état à moitié écrit.
async fn killed(scenes: &[Scene]) -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let lengths = Life::start(1, admin, Fault::None).await?.kill_everywhere(scenes).await?;
    println!("{lengths:?}");
    assert!(lengths.iter().all(|(_, statements)| *statements > 3), "{lengths:?}");
    Ok(())
}

#[tokio::test]
async fn ac_p2_t1_pg_reception_survives_kill_at_every_statement() -> TestResult {
    killed(&[Scene::Fetch, Scene::Process]).await
}

#[tokio::test]
async fn ac_p2_t1_pg_gestures_survive_kill_at_every_statement() -> TestResult {
    killed(&[Scene::Assign, Scene::Timers, Scene::Notices, Scene::Queue]).await
}

#[tokio::test]
async fn ac_p2_t1_pg_replies_survive_kill_at_every_statement() -> TestResult {
    killed(&[Scene::Cancel, Scene::Replies, Scene::Lost, Scene::Resend]).await
}

/// La comparaison a des dents : un défaut écrit dans la base est vu, avec la graine et le pas.
async fn caught(fault: Fault) -> TestResult<String> {
    for seed in 1..=20 {
        if let Err(error) = live(seed, STEPS, fault).await {
            return Ok(error.to_string());
        }
    }
    Err("aucune graine n'a vu le défaut".into())
}

#[tokio::test]
async fn ac_p2_t1_pg_catches_requeue_after_crash() -> TestResult {
    let error = caught(Fault::RequeueAfterCrash).await?;
    assert!(error.contains("envoi en double"), "{error}");
    Ok(())
}

#[tokio::test]
async fn ac_p2_t1_pg_catches_silent_write() -> TestResult {
    let error = caught(Fault::SilentWrite).await?;
    assert!(error.contains("demande ") && error.contains("Urgent"), "{error}");
    Ok(())
}
