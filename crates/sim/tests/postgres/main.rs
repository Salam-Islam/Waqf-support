//! P2-T1c1 : la même vie jouée par le vrai code (`jobs`, `store`) sur un vrai PostgreSQL et par le modèle `MemoryRepo`,
//! comparés après chaque pas (VERIFICATION §4). La graine choisit : un email arrive (parfois en double, d'un autre
//! expéditeur, ou en réponse), la relève, le traitement, un geste d'agent (parfois sur un état périmé), une réponse
//! publique, son annulation ou son renvoi, un compte qui change, les échéances, l'envoi des annonces et des réponses, le
//! temps. Le processus peut mourir à n'importe quel ordre SQL (`gate`), réponse de la base perdue comprise.
//!
//! Deux processus à la fois (P2-T1c2, `life::interleave`) : le premier retenu devant chacun de ses ordres SQL pendant que
//! le second joue son geste ; l'état final est toujours celui d'un ordre en série.
//!
//! Un seul fil. L'heure de la base suit l'heure simulée pour les colonnes que l'outbox compare (`sim_now`) ; ailleurs,
//! l'heure est un paramètre du vrai code. Données inventées, domaines `example.*`.
//!
//! L'ordre du journal, des emails et des lignes à égalité d'heure est celui des identifiants : la comparaison suppose que
//! les `uuidv7()` d'une même base croissent (PostgreSQL le garantit dans une session, pas entre deux ; ici les écritures
//! se suivent ; croisées, les écritures d'une même demande s'attendent).

mod follow;
mod gate;
mod life;
mod snapshot;

use life::{Fault, Life, Meetings, Odd, Outcome, Pair, Scene, Step};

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
    let seeds = first.parse()?..=last.parse()?;
    if seeds.is_empty() { Err(format!("SIM_PG_SEEDS={text} : aucune graine").into()) } else { Ok(seeds) }
}

/// Une série verte où il ne se passe rien ne prouve rien : chaque événement qui compte arrive au moins une fois dans les
/// graines de `just check`.
fn busy(lives: &[Outcome]) -> TestResult {
    let sum = |count: fn(&Outcome) -> usize| lives.iter().map(count).sum::<usize>();
    let floor = [
        ("arrêts brutaux", lives.iter().map(|o| o.crashes).sum::<u32>() > 0),
        ("refus sur état dépassé", lives.iter().map(|o| o.stale).sum::<u32>() > 0),
        ("réponses parties", sum(|o| o.sent_replies) > 0),
        ("réponses perdues", sum(|o| o.lost_replies) > 0),
        ("emails en double", sum(|o| o.duplicates) > 0),
        ("annonces parties", sum(|o| o.notices_sent) > 0),
    ];
    let missing: Vec<&str> = floor.iter().filter(|(_, seen)| !seen).map(|(name, _)| *name).collect();
    if missing.is_empty() { Ok(()) } else { Err(format!("jamais arrivé : {}", missing.join(", ")).into()) }
}

#[tokio::test]
async fn ac_p2_t1_pg_seeds_match_model() -> TestResult {
    let (mut failed, mut lives) = (Vec::new(), Vec::new());
    for seed in seeds()? {
        match live(seed, STEPS, Fault::None).await {
            Ok(outcome) => {
                println!("graine {seed} : {outcome:?}");
                lives.push(outcome);
            }
            Err(error) => {
                println!("{error}");
                failed.push(error.to_string());
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
    // Une graine rejouée seule peut être calme.
    if std::env::var("SIM_PG_SEEDS").is_err() { busy(&lives) } else { Ok(()) }
}

#[test]
fn ac_p2_t1_pg_quiet_seeds_rejected() {
    let quiet = busy(&[Outcome::default()]).map_err(|e| e.to_string());
    assert!(quiet.as_ref().is_err_and(|e| e.contains("réponses perdues")), "{quiet:?}");
}

/// AC-COLLAB-2 : jamais deux réponses publiques pour une même `version` (gestes successifs).
#[tokio::test]
async fn ac_p2_t1_pg_second_reply_same_version_refused() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    Life::start(1, admin, Fault::None).await?.second_reply_refused().await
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
    assert!(error.contains("un email de plus que prévu"), "{error}");
    Ok(())
}

#[tokio::test]
async fn ac_p2_t1_pg_catches_silent_write() -> TestResult {
    let error = caught(Fault::SilentWrite).await?;
    assert!(error.contains("demande ") && error.contains("Urgent"), "{error}");
    Ok(())
}

/// Chaque paire, la première opération retenue devant chacun de ses ordres.
async fn crossed(pairs: &[Pair], fault: Fault) -> TestResult<Vec<(Pair, Meetings)>> {
    let mut all = Vec::new();
    for pair in pairs {
        let (admin, _db) = testkit::db::fresh().await?;
        all.push((*pair, Life::start(1, admin, fault).await?.cross_everywhere(*pair).await?));
    }
    println!("{all:?}");
    Ok(all)
}

/// AC-COLLAB-2, INV-4 : deux réponses de la même version, croisées à chaque ordre SQL ; exactement une en file.
#[tokio::test]
async fn ac_p2_t1_pg_crossed_replies_same_version_queue_one() -> TestResult {
    let all = crossed(&[Pair::TwoReplies], Fault::None).await?;
    // Avant le verrou de la demande la seconde passe ; après, elle attend.
    assert!(all.iter().all(|(_, m)| m.passed > 0 && m.waited > 0), "{all:?}");
    Ok(())
}

#[tokio::test]
async fn ac_p2_t1_pg_crossed_reply_and_colleague_serial() -> TestResult {
    let pairs = [Pair::ReplyThenMail, Pair::MailThenReply, Pair::ReplyThenAssign, Pair::AssignThenReply];
    let all = crossed(&pairs, Fault::None).await?;
    assert!(all.iter().all(|(_, m)| m.passed > 0 && m.waited > 0), "{all:?}");
    Ok(())
}

#[tokio::test]
async fn ac_p2_t1_pg_crossed_send_and_mail_serial() -> TestResult {
    let all = crossed(&[Pair::SendThenMail, Pair::MailThenSend], Fault::None).await?;
    assert!(all.iter().all(|(_, m)| m.passed > 0 && m.waited > 0), "{all:?}");
    Ok(())
}

/// Une réponse n'est jamais envoyée **et** annulée, ni envoyée par deux travailleurs.
#[tokio::test]
async fn ac_p2_t1_pg_crossed_cancel_never_sent() -> TestResult {
    let all = crossed(&[Pair::SendThenCancel, Pair::CancelThenSend, Pair::TwoSenders], Fault::None).await?;
    assert!(all.iter().all(|(_, m)| m.passed > 0), "{all:?}");
    Ok(())
}

async fn odd(pair: Odd) -> TestResult<Meetings> {
    let (admin, _db) = testkit::db::fresh().await?;
    let met = Life::start(1, admin, Fault::None).await?.cross_odd(pair).await?;
    println!("{pair:?} : {met:?}");
    assert!(met.passed > 0, "{met:?}");
    Ok(met)
}

#[tokio::test]
async fn ac_p2_t1_pg_crossed_tag_merge_serial() -> TestResult {
    for pair in [Odd::MergeAndTag, Odd::MergeAndUntag] {
        assert!(odd(pair).await?.waited > 0, "{pair:?}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p2_t1_pg_crossed_bounce_and_retry_serial() -> TestResult {
    odd(Odd::RetryAndBounce).await.map(|_| ())
}

/// Le harnais trouve une course : une annulation qui vérifie puis écrit en deux ordres est juste en série, fautive
/// seulement quand l'envoi passe entre les deux.
#[tokio::test]
async fn ac_p2_t1_pg_catches_blind_cancel() -> TestResult {
    let found = crossed(&[Pair::CancelThenSend], Fault::BlindCancel).await.map_err(|e| e.to_string());
    assert!(found.as_ref().is_err_and(|e| e.contains("ordre 2") && e.contains("annulée mais partie")), "{found:?}");
    Ok(())
}

/// Un interblocage que le code avalerait est quand même vu.
#[tokio::test]
async fn ac_p2_t1_pg_catches_swallowed_deadlock() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let found = Life::start(1, admin, Fault::None).await?.cross_deadlock().await.map_err(|e| e.to_string());
    assert!(found.as_ref().is_err_and(|e| e.contains("40P01")), "{found:?}");
    Ok(())
}

/// Comptes et jetons, sur la même base : chaque paire, chacun des deux gestes retenu à son tour.
async fn accesses(pairs: &[(Step, Step)]) -> TestResult {
    for (one, two) in pairs {
        assert!(odd(Odd::Access(*one, *two)).await?.waited > 0, "{one:?}, {two:?}");
    }
    Ok(())
}

/// INV-8 : deux propriétaires partent en même temps, un reste ; un administrateur rétrogradé en plein geste.
#[tokio::test]
async fn ac_p2_t1_pg_crossed_owners_one_remains() -> TestResult {
    accesses(&[(Step::Leave(11), Step::Leave(12)), (Step::DemoteAdmin, Step::DisableWorker)]).await
}

/// Un compte désactivé (ou lecteur) pendant qu'il reçoit une demande, répond, ou entre par un code.
#[tokio::test]
async fn ac_p2_t1_pg_crossed_disabled_account_serial() -> TestResult {
    accesses(&[
        (Step::DisableWorker, Step::AssignWorker),
        (Step::DemoteWorker, Step::AssignWorker),
        (Step::DisableWorker, Step::WorkerReplies),
        (Step::DisableWorker, Step::Recover),
    ])
    .await
}

/// INV-9, usage unique et expiration : le même lien ou le même code deux fois à la fois, ou pendant qu'on le retire.
#[tokio::test]
async fn ac_p2_t1_pg_crossed_tokens_used_once() -> TestResult {
    accesses(&[
        (Step::Accept, Step::Accept),
        (Step::Accept, Step::AcceptLate),
        (Step::Accept, Step::RevokeInvitation),
        (Step::Accept, Step::DisableAdmin),
        (Step::Recover, Step::Recover),
        (Step::Recover, Step::ResetWorker),
    ])
    .await
}

/// Le harnais voit deux départs qui comptent les propriétaires sans verrou.
#[tokio::test]
async fn ac_p2_t1_pg_catches_blind_owner_leave() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let life = Life::start(1, admin, Fault::BlindLeave).await?;
    let found = life.cross_odd(Odd::Access(Step::Leave(11), Step::Leave(12))).await.map_err(|e| e.to_string());
    assert!(found.as_ref().is_err_and(|e| e.contains("ordre 2") && e.contains("INV-8")), "{found:?}");
    Ok(())
}
