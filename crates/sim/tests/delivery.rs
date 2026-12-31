//! P2-T1c1 : les règles de livraison de `MemoryRepo`, une par une (`tests/postgres` les confronte ensuite au vrai code).

use domain::authz::{can_assign, can_reply};
use domain::conversation::ConversationStatus;
use domain::decide::{Command, Event, State, decide};
use domain::ports::SendFailure;
use domain::reply::CancelWindow;
use domain::role::Role;
use domain::sla::AutoDelays;
use domain::{AgentId, ConversationId, MessageId, Timestamp, limits};
use sim::memory::{
    AgentState, Claim, DeadReason, Delivery, EmailKey, Inbound, Ingested, MemoryRepo, Outboxed, ReplyState, Swept,
};
use sim::repo::Repo;
use store::conversation::{Change, OutboxKind, RepoError};
use testkit::active_principal;

type Error = Box<dyn std::error::Error>;
type TestResult = Result<(), Error>;

const T0: i64 = 1_796_205_600_000_000;
const TEMPORARY: SendFailure = SendFailure::Transient { code: Some(451) };
const DAY: i64 = 24 * 3600;

fn at(secs: i64) -> Result<Timestamp, Error> {
    Ok(Timestamp::from_unix_micros(T0 + secs * 1_000_000)?)
}

fn agent(n: u8) -> Result<AgentId, Error> {
    Ok(AgentId::parse(&format!("0190a8f0-0000-7000-8000-0000000000a{n}"))?)
}

fn demand() -> Result<ConversationId, Error> {
    Ok(ConversationId::parse("0190a8f0-0000-7000-8000-0000000000c1")?)
}

fn message(n: u8) -> Result<MessageId, Error> {
    Ok(MessageId::parse(&format!("0190a8f0-0000-7000-8000-0000000000e{n}"))?)
}

/// Une demande ouverte, deux agents actifs.
fn repo() -> Result<MemoryRepo, Error> {
    filled(MemoryRepo::new())
}

fn filled(repo: MemoryRepo) -> Result<MemoryRepo, Error> {
    repo.add_agent(agent(1)?, Role::Agent, AgentState::Active)?;
    repo.add_agent(agent(2)?, Role::Agent, AgentState::Active)?;
    repo.ingest(EmailKey(1), None, demand()?, None, at(0)?)?;
    Ok(repo)
}

async fn state(repo: &MemoryRepo) -> Result<State, Error> {
    Ok(State::Opened(Box::new(repo.load(demand()?).await?.ok_or("demande absente")?)))
}

async fn status(repo: &MemoryRepo) -> Result<ConversationStatus, Error> {
    Ok(repo.load(demand()?).await?.ok_or("demande absente")?.status())
}

/// L'agent 1 répond ; la réponse part au plus tôt 10 s après.
async fn reply(repo: &MemoryRepo, n: u8, secs: i64) -> TestResult {
    let state = state(repo).await?;
    let State::Opened(current) = &state else { return Err("demande fermée".into()) };
    let cap = can_reply(&active_principal(agent(1)?, Role::Agent)?)?;
    let command = Command::SendPublicReply { cap, expected: current.version(), message: message(n)? };
    repo.queue_reply(&decide(&state, command, at(secs)?)?, CancelWindow::default(), at(secs)?)?;
    Ok(())
}

/// L'agent 1 assigne la demande à l'agent 2 : une annonce.
async fn assign(repo: &MemoryRepo, secs: i64) -> TestResult {
    let cap = can_assign(&active_principal(agent(1)?, Role::Agent)?)?;
    let decided = decide(&state(repo).await?, Command::Assign { cap, agent: agent(2)? }, at(secs)?)?;
    repo.commit(Change { decided: &decided, now: at(secs)?, outbox: &[], audit: None }).await?;
    Ok(())
}

fn claim(repo: &MemoryRepo, kind: OutboxKind, secs: i64) -> Result<Claim, Error> {
    Ok(repo.claim(kind, at(secs)?)?.ok_or_else(|| format!("rien de prêt à {secs} s"))?)
}

/// Les lignes sans l'annonce d'échec (P2-T31), que chaque échec définitif ajoute.
fn rows(repo: &MemoryRepo) -> Vec<Outboxed> {
    repo.outbox().into_iter().filter(|o| !o.key.starts_with("conversation_reply_failed:")).collect()
}

fn last(repo: &MemoryRepo) -> Result<Delivery, Error> {
    Ok(rows(repo).last().ok_or("outbox vide")?.delivery)
}

fn state_of(repo: &MemoryRepo, n: u8) -> Result<ReplyState, Error> {
    let id = message(n)?;
    Ok(repo.replies().iter().find(|(m, _)| *m == id).ok_or("réponse absente")?.1.state)
}

/// Une réponse partie met la demande « en attente » ; elle ne se réserve pas avant la fin du délai d'annulation.
#[tokio::test]
async fn ac_p2_t1_memory_reply_sent_waits_for_client() -> TestResult {
    let repo = repo()?;
    reply(&repo, 1, 0).await?;
    assert_eq!(status(&repo).await?, ConversationStatus::Open, "rien n'est encore parti");
    assert_eq!(repo.claim(OutboxKind::SendEmail, at(9)?)?, None);
    assert_eq!(repo.claim(OutboxKind::NotifyAgent, at(10)?)?, None, "une réponse n'est pas une annonce");
    let held = claim(&repo, OutboxKind::SendEmail, 10)?;
    assert!(repo.finish(&held, Ok(()), at(12)?)?);
    assert_eq!(status(&repo).await?, ConversationStatus::Pending { since: at(12)? });
    assert_eq!((last(&repo)?, state_of(&repo, 1)?), (Delivery::Sent, ReplyState::Sent));
    assert!(!repo.finish(&held, Ok(()), at(13)?)?, "une issue ne se note qu'une fois");
    Ok(())
}

/// Le client a écrit depuis la mise en file : la réponse part, la demande reste devant l'équipe.
#[tokio::test]
async fn ac_p2_t1_memory_reply_sent_after_client_wrote_stays_open() -> TestResult {
    let repo = repo()?;
    reply(&repo, 1, 0).await?;
    let to = Some(demand()?);
    assert_eq!(repo.ingest(EmailKey(2), to, demand()?, None, at(5)?)?, Ingested::Added(demand()?));
    repo.finish(&claim(&repo, OutboxKind::SendEmail, 10)?, Ok(()), at(12)?)?;
    assert_eq!((status(&repo).await?, state_of(&repo, 1)?), (ConversationStatus::Open, ReplyState::Sent));
    // Le message est entré avant la réponse suivante : il ne la retient pas.
    reply(&repo, 2, 20).await?;
    repo.finish(&claim(&repo, OutboxKind::SendEmail, 30)?, Ok(()), at(31)?)?;
    assert_eq!(status(&repo).await?, ConversationStatus::Pending { since: at(31)? });
    Ok(())
}

/// Une autre réponse a échoué depuis la mise en file, et n'est toujours pas partie : la demande reste ouverte. Son propre
/// échec, suivi d'un renvoi qui part, ne compte pas.
#[tokio::test]
async fn ac_p2_t1_memory_reply_failure_keeps_team_in_front() -> TestResult {
    let repo = repo()?;
    reply(&repo, 1, 0).await?;
    reply(&repo, 2, 0).await?;
    let first = claim(&repo, OutboxKind::SendEmail, 10)?;
    repo.finish(&first, Err(SendFailure::Unknown), at(11)?)?;
    assert_eq!((status(&repo).await?, state_of(&repo, 1)?), (ConversationStatus::Open, ReplyState::Failed));
    repo.finish(&claim(&repo, OutboxKind::SendEmail, 12)?, Ok(()), at(13)?)?;
    assert_eq!(status(&repo).await?, ConversationStatus::Open, "la première attend toujours quelqu'un");
    repo.resend_reply(message(1)?, at(20)?)?;
    repo.finish(&claim(&repo, OutboxKind::SendEmail, 20)?, Ok(()), at(21)?)?;
    assert_eq!(status(&repo).await?, ConversationStatus::Pending { since: at(21)? });
    Ok(())
}

/// Une réponse au bail expiré finit « résultat inconnu », devant l'équipe, et ne repart que si une personne le demande,
/// `REPLY_RESEND_MAX` fois au plus.
#[tokio::test]
async fn ac_p2_t1_memory_reply_resent_only_after_unknown_result() -> TestResult {
    let repo = repo()?;
    reply(&repo, 1, 0).await?;
    let refused = |r: Result<(), RepoError>| matches!(r, Err(RepoError::NotResendable));
    assert!(refused(repo.resend_reply(message(1)?, at(1)?)), "encore en file");
    let mut secs = 10;
    for rows in 1..=limits::REPLY_RESEND_MAX + 1 {
        claim(&repo, OutboxKind::SendEmail, secs)?;
        assert!(repo.lost_replies(at(secs + 299)?).is_empty(), "bail encore tenu");
        let lost = repo.lost_replies(at(secs + 300)?);
        assert_eq!(lost.len(), 1);
        repo.end_lost(&lost[0], at(secs + 300)?)?;
        assert_eq!((last(&repo)?, state_of(&repo, 1)?), (Delivery::Dead(DeadReason::Unknown), ReplyState::Failed));
        assert_eq!(u32::try_from(self::rows(&repo).len())?, rows);
        secs += 400;
        assert_eq!(refused(repo.resend_reply(message(1)?, at(secs)?)), rows > limits::REPLY_RESEND_MAX);
    }
    let keys: Vec<String> = self::rows(&repo).into_iter().map(|o| o.key).collect();
    assert_eq!(keys[1], format!("send_email:{}:1", message(1)?));
    // Un refus définitif ne se renvoie pas.
    reply(&repo, 2, secs).await?;
    repo.finish(
        &claim(&repo, OutboxKind::SendEmail, secs + 10)?,
        Err(SendFailure::Permanent { code: None }),
        at(secs + 11)?,
    )?;
    assert_eq!(last(&repo)?, Delivery::Dead(DeadReason::Permanent));
    assert!(refused(repo.resend_reply(message(2)?, at(secs + 12)?)));
    Ok(())
}

/// L'échec d'une autre réponse, renvoyée et partie avant celle-ci, ne retient plus la demande.
#[tokio::test]
async fn ac_p2_t1_memory_reply_sent_after_other_recovered_waits() -> TestResult {
    let repo = repo()?;
    reply(&repo, 1, 0).await?;
    let first = claim(&repo, OutboxKind::SendEmail, 10)?;
    reply(&repo, 2, 10).await?;
    repo.finish(&first, Err(SendFailure::Unknown), at(11)?)?;
    repo.resend_reply(message(1)?, at(12)?)?;
    repo.finish(&claim(&repo, OutboxKind::SendEmail, 12)?, Ok(()), at(13)?)?;
    repo.finish(&claim(&repo, OutboxKind::SendEmail, 20)?, Ok(()), at(21)?)?;
    assert_eq!((state_of(&repo, 1)?, state_of(&repo, 2)?), (ReplyState::Sent, ReplyState::Sent));
    assert!(matches!(status(&repo).await?, ConversationStatus::Pending { .. }), "{:?}", status(&repo).await?);
    Ok(())
}

async fn act(repo: &MemoryRepo, secs: i64, command: Command) -> TestResult {
    let decided = decide(&state(repo).await?, command, at(secs)?)?;
    repo.commit(Change { decided: &decided, now: at(secs)?, outbox: &[], audit: None }).await?;
    Ok(())
}

/// Un statut choisi par un agent après sa réponse reste quand elle part ; défait par le système, il ne compte plus.
#[tokio::test]
async fn ac_p2_t1_memory_reply_sent_keeps_status_chosen_since() -> TestResult {
    let cap = || -> Result<_, Error> { Ok(can_assign(&active_principal(agent(1)?, Role::Agent)?)?) };
    for woken in [false, true] {
        let repo = repo()?;
        reply(&repo, 1, 0).await?;
        act(&repo, 1, Command::Snooze { cap: cap()?, until: at(5)? }).await?;
        if woken {
            act(&repo, 5, Command::WakeSnoozed).await?;
        }
        repo.finish(&claim(&repo, OutboxKind::SendEmail, 10)?, Ok(()), at(11)?)?;
        let expected = if woken {
            ConversationStatus::Pending { since: at(11)? }
        } else {
            ConversationStatus::Snoozed { until: at(5)? }
        };
        assert_eq!(status(&repo).await?, expected, "réveillée : {woken}");
    }
    Ok(())
}

/// Un geste d'agent qui ne touche pas au statut ne retient pas la réponse.
#[tokio::test]
async fn ac_p2_t1_memory_reply_sent_after_assignment_waits() -> TestResult {
    let repo = repo()?;
    reply(&repo, 1, 0).await?;
    assign(&repo, 1).await?;
    repo.finish(&claim(&repo, OutboxKind::SendEmail, 10)?, Ok(()), at(11)?)?;
    assert_eq!(status(&repo).await?, ConversationStatus::Pending { since: at(11)? });
    Ok(())
}

/// Seule la dernière mise en file compte : un renvoi demandé après le choix du statut l'emporte.
#[tokio::test]
async fn ac_p2_t1_memory_reply_resent_after_status_waits() -> TestResult {
    let repo = repo()?;
    reply(&repo, 1, 0).await?;
    repo.finish(&claim(&repo, OutboxKind::SendEmail, 10)?, Err(SendFailure::Unknown), at(11)?)?;
    let cap = can_assign(&active_principal(agent(1)?, Role::Agent)?)?;
    act(&repo, 12, Command::Snooze { cap, until: at(500)? }).await?;
    repo.resend_reply(message(1)?, at(20)?)?;
    repo.finish(&claim(&repo, OutboxKind::SendEmail, 20)?, Ok(()), at(21)?)?;
    assert_eq!(status(&repo).await?, ConversationStatus::Pending { since: at(21)? });
    Ok(())
}

/// Une réponse occupe une ligne comme le reste : demande, deux agents, message reçu, email, outbox, événement, réponse.
#[tokio::test]
async fn ac_p2_t1_memory_reply_counts_as_row() -> TestResult {
    let repo = filled(MemoryRepo::with_max_rows(8))?;
    repo.add_inbound(demand()?, at(0)?, Inbound::Contact)?;
    reply(&repo, 1, 0).await?;
    let full = repo.add_agent(agent(3)?, Role::Agent, AgentState::Active);
    assert!(matches!(&full, Err(e) if e.is_outage()), "{full:?}");
    Ok(())
}

/// Annulation : seulement par l'auteur, avant la fin du délai, avant toute réservation, une fois.
#[tokio::test]
async fn ac_p2_t1_memory_reply_cancelled_only_in_time() -> TestResult {
    let repo = repo()?;
    reply(&repo, 1, 0).await?;
    let refused = |r: Result<(), RepoError>| matches!(r, Err(RepoError::NotCancellable));
    assert!(refused(repo.cancel_reply(agent(2)?, message(1)?, at(5)?)), "pas l'auteur");
    assert!(refused(repo.cancel_reply(agent(1)?, message(1)?, at(10)?)), "trop tard");
    assert!(refused(repo.cancel_reply(agent(1)?, message(2)?, at(5)?)), "inconnue");
    repo.cancel_reply(agent(1)?, message(1)?, at(9)?)?;
    assert_eq!((last(&repo)?, state_of(&repo, 1)?), (Delivery::Cancelled, ReplyState::Cancelled));
    assert!(refused(repo.cancel_reply(agent(1)?, message(1)?, at(9)?)), "déjà annulée");
    assert_eq!(repo.claim(OutboxKind::SendEmail, at(20)?)?, None);
    Ok(())
}

/// Échecs passagers d'une réponse : le barème, puis l'échec. Boîte refusée (`Tls`, `Auth`) : la ligne attend un jour.
#[tokio::test]
async fn ac_p2_t1_memory_reply_retry_schedule() -> TestResult {
    for (failure, held) in [
        (TEMPORARY, false),
        (SendFailure::Transient { code: Some(421) }, true),
        (SendFailure::Network, true),
        (SendFailure::Tls, true),
    ] {
        let repo = repo()?;
        reply(&repo, 1, 0).await?;
        let mut secs = 10;
        for (tries, delay) in (1..).zip([60, 300, 900, 3_600]) {
            let held = claim(&repo, OutboxKind::SendEmail, secs)?;
            assert_eq!(held.attempts, tries);
            repo.finish(&held, Err(failure), at(secs)?)?;
            assert_eq!(repo.claim(OutboxKind::SendEmail, at(secs + delay - 1)?)?, None);
            secs += delay;
        }
        repo.finish(&claim(&repo, OutboxKind::SendEmail, secs)?, Err(failure), at(secs)?)?;
        if held {
            let not_before = at(secs + 3_600)?;
            assert_eq!(last(&repo)?, Delivery::Queued { attempts: 4, not_before });
            let late = claim(&repo, OutboxKind::SendEmail, 10 + DAY)?;
            repo.finish(&late, Err(failure), at(10 + DAY)?)?;
        }
        assert_eq!((last(&repo)?, state_of(&repo, 1)?), (Delivery::Dead(DeadReason::Exhausted), ReplyState::Failed));
    }
    Ok(())
}

/// Aucun refus temporaire ne clôt une annonce (EMAIL §4.5, P2-T40a) : un 421 vise la boîte et ne compte pas d'essai, un autre 4xx
/// suit le barème, puis chaque heure.
#[tokio::test]
async fn ac_p2_t1_memory_notice_outlives_temporary_refusals() -> TestResult {
    let down = SendFailure::Transient { code: Some(421) };
    for (failure, steps) in
        [(down, [(60, 0); 6]), (TEMPORARY, [(60, 1), (300, 2), (900, 3), (3_600, 3), (3_600, 3), (3_600, 3)])]
    {
        let repo = repo()?;
        assign(&repo, 0).await?;
        let mut secs = 0;
        for (delay, attempts) in steps {
            repo.finish(&claim(&repo, OutboxKind::NotifyAgent, secs)?, Err(failure), at(secs)?)?;
            secs += delay;
            assert_eq!(last(&repo)?, Delivery::Queued { attempts, not_before: at(secs)? });
        }
    }
    Ok(())
}

/// Un refus définitif ne clôt pas une annonce tant que rien d'autre ne part de la boîte ; sinon, au cinquième compté (P2-T40a6).
#[tokio::test]
async fn ac_p2_t40_memory_refused_notice_waits_until_others_leave() -> TestResult {
    let repo = repo()?;
    assign(&repo, 0).await?;
    let refusal = Err(SendFailure::Permanent { code: Some(550) });
    let mut hour = 0;
    // Une réponse part entre deux refus, ou non ; le compte après le refus suivant.
    for (n, attempts) in [(None, 0), (Some(1), 1), (None, 1), (Some(2), 2), (Some(3), 3), (Some(4), 4)] {
        let secs = hour * 3_600;
        if let Some(n) = n {
            reply(&repo, n, secs - 1_000).await?;
            repo.finish(&claim(&repo, OutboxKind::SendEmail, secs - 900)?, Ok(()), at(secs - 900)?)?;
        }
        let notice = claim(&repo, OutboxKind::NotifyAgent, secs)?;
        repo.finish(&notice, refusal, at(secs)?)?;
        let row = rows(&repo).into_iter().find(|o| o.key == notice.key).map(|o| o.delivery);
        assert_eq!(row, Some(Delivery::Queued { attempts, not_before: at(secs + 3_600)? }), "heure {hour}");
        hour += 1;
    }
    let secs = hour * 3_600;
    reply(&repo, 5, secs - 1_000).await?;
    repo.finish(&claim(&repo, OutboxKind::SendEmail, secs - 900)?, Ok(()), at(secs - 900)?)?;
    let notice = claim(&repo, OutboxKind::NotifyAgent, secs)?;
    repo.finish(&notice, refusal, at(secs)?)?;
    let row = rows(&repo).into_iter().find(|o| o.key == notice.key).map(|o| o.delivery);
    assert_eq!(row, Some(Delivery::Dead(DeadReason::Permanent)));
    Ok(())
}

/// Un email parti à l'instant même du refus précédent ne prouve rien : il est peut-être parti juste avant lui (P2-T40a6).
#[tokio::test]
async fn ac_p2_t40_memory_email_sent_with_the_refusal_is_no_proof() -> TestResult {
    let repo = repo()?;
    assign(&repo, 0).await?;
    reply(&repo, 1, 0).await?;
    let refusal = Err(SendFailure::Permanent { code: Some(550) });
    let notice = claim(&repo, OutboxKind::NotifyAgent, 60)?;
    repo.finish(&claim(&repo, OutboxKind::SendEmail, 60)?, Ok(()), at(60)?)?;
    repo.finish(&notice, refusal, at(60)?)?;
    repo.finish(&claim(&repo, OutboxKind::NotifyAgent, 3_660)?, refusal, at(3_660)?)?;
    let row = rows(&repo).into_iter().find(|o| o.key == notice.key).map(|o| o.delivery);
    assert_eq!(row, Some(Delivery::Queued { attempts: 0, not_before: at(7_260)? }));
    Ok(())
}

/// Mot de passe refusé : une réponse essaie pour toute la boîte, les autres attendent son heure puis son issue, et elle
/// passe devant. Les annonces attendent aussi.
#[tokio::test]
async fn ac_p2_t1_memory_refused_reply_tries_for_mailbox() -> TestResult {
    let repo = repo()?;
    reply(&repo, 1, 0).await?;
    reply(&repo, 2, 0).await?;
    assign(&repo, 0).await?;
    let first = claim(&repo, OutboxKind::SendEmail, 10)?;
    repo.finish(&first, Err(SendFailure::Auth { code: Some(535) }), at(10)?)?;
    assert_eq!(repo.claim(OutboxKind::SendEmail, at(69)?)?, None, "la seconde attend l'heure de la première");
    assert_eq!(repo.claim(OutboxKind::NotifyAgent, at(69)?)?, None, "l'annonce aussi");
    let again = claim(&repo, OutboxKind::SendEmail, 70)?;
    assert_eq!((again.key.as_str(), again.attempts), (first.key.as_str(), 2), "la première passe devant");
    assert_eq!(repo.claim(OutboxKind::SendEmail, at(71)?)?, None, "la seconde attend son issue");
    repo.finish(&again, Err(TEMPORARY), at(72)?)?;
    assert_ne!(claim(&repo, OutboxKind::SendEmail, 72)?.key, first.key, "un autre échec ne retient personne");
    Ok(())
}

/// Deux réponses refusées ensemble ne s'attendent pas l'une l'autre : la seconde porte la suite du barème, et la première part à
/// l'heure exacte de ce délai commun.
#[tokio::test]
async fn ac_p2_t1_memory_refused_replies_never_deadlock() -> TestResult {
    let repo = repo()?;
    reply(&repo, 1, 0).await?;
    reply(&repo, 2, 0).await?;
    let both = [claim(&repo, OutboxKind::SendEmail, 10)?, claim(&repo, OutboxKind::SendEmail, 10)?];
    for held in &both {
        repo.finish(held, Err(SendFailure::Auth { code: Some(535) }), at(10)?)?;
    }
    assert!(repo.claim(OutboxKind::SendEmail, at(309)?)?.is_none());
    assert_eq!(claim(&repo, OutboxKind::SendEmail, 310)?.key, both[0].key);
    Ok(())
}

/// Le barème du mot de passe refusé compte pour toute la boîte : une annonce qui prend le relais d'une réponse continue le
/// rythme, puis un essai par heure, sans jamais épuiser les siens.
#[tokio::test]
async fn ac_p2_t1_memory_refusals_share_schedule() -> TestResult {
    let repo = repo()?;
    let refused = Err(SendFailure::Auth { code: Some(535) });
    reply(&repo, 1, 0).await?;
    assign(&repo, 0).await?;
    repo.finish(&claim(&repo, OutboxKind::SendEmail, 10)?, refused, at(10)?)?;
    let mut secs = 70;
    for (attempts, delay) in [(2, 300), (3, 900), (3, 3_600), (3, 3_600)] {
        let notice = claim(&repo, OutboxKind::NotifyAgent, secs)?;
        repo.finish(&notice, refused, at(secs)?)?;
        let delivery = repo.outbox().into_iter().find(|o| o.key == notice.key).map(|o| o.delivery);
        assert_eq!(delivery, Some(Delivery::Queued { attempts, not_before: at(secs + delay)? }));
        assert_eq!(repo.claim(OutboxKind::SendEmail, at(secs + delay - 1)?)?, None);
        secs += delay;
    }
    Ok(())
}

/// Une réponse close après un jour de refus retient encore la boîte une heure, et son compte une heure de plus.
#[tokio::test]
async fn ac_p2_t1_memory_closed_refusal_holds_mailbox() -> TestResult {
    let refused = Err(SendFailure::Auth { code: Some(535) });
    for (late, attempts) in [(DAY + 3_600, 3), (DAY + 7_199, 3), (DAY + 7_200, 1)] {
        let repo = repo()?;
        reply(&repo, 1, 0).await?;
        let mut secs = 10;
        for delay in [60, 300, 900, 3_600] {
            repo.finish(&claim(&repo, OutboxKind::SendEmail, secs)?, refused, at(secs)?)?;
            secs += delay;
        }
        repo.finish(&claim(&repo, OutboxKind::SendEmail, DAY + 10)?, refused, at(DAY + 10)?)?;
        assert_eq!(state_of(&repo, 1)?, ReplyState::Failed);
        assign(&repo, DAY + 10).await?;
        assert_eq!(repo.claim(OutboxKind::NotifyAgent, at(DAY + 3_609)?)?, None, "la boîte attend encore");
        let notice = claim(&repo, OutboxKind::NotifyAgent, late + 10)?;
        repo.finish(&notice, refused, at(late + 10)?)?;
        let delivery = repo.outbox().into_iter().find(|o| o.key == notice.key).map(|o| o.delivery);
        assert!(
            matches!(delivery, Some(Delivery::Queued { attempts: tries, .. }) if tries == attempts),
            "{delivery:?}"
        );
    }
    Ok(())
}

/// Mot de passe refusé cinq fois en moins d'un jour : la réponse attend encore, un essai par heure.
#[tokio::test]
async fn ac_p2_t1_memory_refused_reply_waits_a_day() -> TestResult {
    let repo = repo()?;
    reply(&repo, 1, 0).await?;
    for secs in [10, 70, 370, 1_270, 4_870] {
        repo.finish(
            &claim(&repo, OutboxKind::SendEmail, secs)?,
            Err(SendFailure::Auth { code: Some(535) }),
            at(secs)?,
        )?;
    }
    assert_eq!(last(&repo)?, Delivery::Queued { attempts: 4, not_before: at(8_470)? });
    Ok(())
}

/// Annonce balayée après un refus du mot de passe : abandonnée, elle retient encore la boîte jusqu'à l'essai suivant ;
/// au résultat inconnu, son refus ne compte plus.
#[tokio::test]
async fn ac_p2_t1_memory_swept_notice_refusal() -> TestResult {
    let refused = Err(SendFailure::Auth { code: Some(535) });
    let stale = repo()?;
    assign(&stale, 0).await?;
    stale.finish(&claim(&stale, OutboxKind::NotifyAgent, 2 * DAY - 1)?, refused, at(2 * DAY - 1)?)?;
    assert_eq!(stale.sweep(at(2 * DAY)?)?.stale, 1);
    reply(&stale, 1, 2 * DAY).await?;
    assert_eq!(stale.claim(OutboxKind::SendEmail, at(2 * DAY + 58)?)?, None);
    claim(&stale, OutboxKind::SendEmail, 2 * DAY + 59)?;

    let lost = repo()?;
    assign(&lost, 0).await?;
    lost.finish(&claim(&lost, OutboxKind::NotifyAgent, 0)?, refused, at(0)?)?;
    claim(&lost, OutboxKind::NotifyAgent, 60)?;
    assert_eq!(lost.sweep(at(3_000)?)?.lost, 1);
    reply(&lost, 1, 3_000).await?;
    lost.finish(&claim(&lost, OutboxKind::SendEmail, 3_010)?, refused, at(3_010)?)?;
    assert_eq!(last(&lost)?, Delivery::Queued { attempts: 1, not_before: at(3_070)? });
    Ok(())
}

/// Une réponse close sans essai, parce que le mot de passe est refusé, retient la boîte une heure.
#[tokio::test]
async fn ac_p2_t1_memory_given_up_reply_holds_mailbox() -> TestResult {
    let repo = repo()?;
    reply(&repo, 1, 0).await?;
    for key in repo.claim_overdue(at(DAY + 15)?)? {
        repo.give_up(&key, at(DAY + 15)?)?;
    }
    assign(&repo, DAY + 15).await?;
    assert_eq!(repo.claim(OutboxKind::NotifyAgent, at(DAY + 3_614)?)?, None);
    claim(&repo, OutboxKind::NotifyAgent, DAY + 3_615)?;
    Ok(())
}

/// Mot de passe toujours refusé : ce qui attend depuis un jour finit en échec, la plus ancienne d'abord, le reste non.
#[tokio::test]
async fn ac_p2_t1_memory_overdue_replies_given_up() -> TestResult {
    let repo = repo()?;
    reply(&repo, 1, 5).await?;
    reply(&repo, 2, 0).await?;
    reply(&repo, 3, 6).await?;
    assign(&repo, 0).await?;
    let overdue = repo.claim_overdue(at(DAY + 15)?)?;
    assert_eq!(overdue, [format!("send_email:{}", message(2)?), format!("send_email:{}", message(1)?)]);
    assert!(repo.claim_overdue(at(DAY + 15)?)?.is_empty(), "déjà réservées");
    for key in &overdue {
        repo.give_up(key, at(DAY + 15)?)?;
    }
    let states = (state_of(&repo, 1)?, state_of(&repo, 2)?, state_of(&repo, 3)?);
    assert_eq!(states, (ReplyState::Failed, ReplyState::Failed, ReplyState::Queued));
    assert!(repo.outbox().iter().any(|o| o.delivery == Delivery::Dead(DeadReason::Exhausted)));
    Ok(())
}

/// Boîte injoignable : l'annonce est rendue pour une minute sans compter d'essai, autant de fois qu'il faut.
#[tokio::test]
async fn ac_p2_t1_memory_notice_unreachable_mailbox_costs_no_attempt() -> TestResult {
    let repo = repo()?;
    assign(&repo, 0).await?;
    for (round, failure) in (0..).zip([SendFailure::Network, SendFailure::Tls]) {
        let held = claim(&repo, OutboxKind::NotifyAgent, round * 60)?;
        assert_eq!(held.attempts, 1);
        repo.finish(&held, Err(failure), at(round * 60)?)?;
        assert_eq!(last(&repo)?, Delivery::Queued { attempts: 0, not_before: at(round * 60 + 60)? });
    }
    repo.finish(&claim(&repo, OutboxKind::NotifyAgent, 120)?, Err(TEMPORARY), at(120)?)?;
    assert_eq!(last(&repo)?, Delivery::Queued { attempts: 1, not_before: at(180)? });
    Ok(())
}

/// Balayage : bail expiré, assignation de deux jours (elle peut attendre un résumé, P2-T12d), lecteur qui n'a plus la demande ou ne peut plus la traiter. Chacune comptée, aucune
/// ne part ensuite.
#[tokio::test]
async fn ac_p2_t1_memory_notice_sweep_counts_each_reason() -> TestResult {
    let lost = repo()?;
    assign(&lost, 0).await?;
    claim(&lost, OutboxKind::NotifyAgent, 0)?;
    assert_eq!(lost.sweep(at(299)?)?, Swept::default());
    assert_eq!(lost.sweep(at(300)?)?, Swept { lost: 1, ..Swept::default() });
    assert_eq!(last(&lost)?, Delivery::Dead(DeadReason::Unknown));

    let stale = repo()?;
    assign(&stale, 0).await?;
    assert_eq!(stale.sweep(at(2 * DAY - 1)?)?, Swept::default());
    assert_eq!(stale.claim(OutboxKind::NotifyAgent, at(2 * DAY)?)?, None, "trop ancienne, même avant le balayage");
    assert_eq!(stale.sweep(at(2 * DAY)?)?, Swept { stale: 1, ..Swept::default() });
    assert_eq!(last(&stale)?, Delivery::Cancelled);

    for (role, account) in [(Role::Viewer, AgentState::Active), (Role::Agent, AgentState::Disabled)] {
        let gone = repo()?;
        assign(&gone, 0).await?;
        assert_eq!(gone.orphaned(), []);
        gone.add_agent(agent(2)?, role, account)?;
        assert_eq!(gone.orphaned(), [demand()?]);
        assert_eq!(gone.claim(OutboxKind::NotifyAgent, at(1)?)?, None);
        assert_eq!(gone.sweep(at(1)?)?, Swept { ineligible: 1, ..Swept::default() });
    }

    // Le balayage des annonces ne touche jamais une réponse.
    let reply_only = repo()?;
    reply(&reply_only, 1, 0).await?;
    claim(&reply_only, OutboxKind::SendEmail, 10)?;
    assert_eq!(reply_only.sweep(at(2 * DAY)?)?, Swept::default());
    Ok(())
}

/// Un message du contact rouvre la demande ; en indésirable il entre sans bruit ; fermée, il en ouvre une autre, avec la
/// langue lue dans l'email.
#[tokio::test]
async fn ac_p2_t1_memory_contact_message_reopens() -> TestResult {
    let repo = repo()?;
    let cap = || active_principal(agent(1)?, Role::Agent).and_then(|p| can_assign(&p)).map_err(Error::from);
    let write = |key, secs| {
        repo.ingest(
            EmailKey(key),
            Some(demand()?),
            ConversationId::parse("0190a8f0-0000-7000-8000-0000000000c2")?,
            Some(domain::Locale::parse("fr")?),
            at(secs)?,
        )
        .map_err(Error::from)
    };
    let decided = decide(&state(&repo).await?, Command::Resolve { cap: cap()? }, at(1)?)?;
    repo.commit(Change { decided: &decided, now: at(1)?, outbox: &[], audit: None }).await?;
    assert_eq!(write(2, 2)?, Ingested::Added(demand()?));
    assert_eq!(status(&repo).await?, ConversationStatus::Open);
    assert_eq!(repo.load(demand()?).await?.ok_or("absente")?.language(), None, "expéditeur non prouvé");

    let decided = decide(&state(&repo).await?, Command::MarkSpam { cap: cap()? }, at(3)?)?;
    let spam = repo.commit(Change { decided: &decided, now: at(3)?, outbox: &[], audit: None }).await?;
    assert_eq!(write(3, 4)?, Ingested::Added(demand()?));
    let now = repo.load(demand()?).await?.ok_or("absente")?;
    assert!(matches!(now.status(), ConversationStatus::Spam { .. }) && now.version() == spam.version);

    let closed = MemoryRepo::new();
    closed.add_agent(agent(1)?, Role::Agent, AgentState::Active)?;
    let second = ConversationId::parse("0190a8f0-0000-7000-8000-0000000000c2")?;
    closed.insert(demand()?, ConversationStatus::Closed { at: at(0)? }, at(0)?)?;
    let french = Some(domain::Locale::parse("fr")?);
    assert_eq!(closed.ingest(EmailKey(1), Some(demand()?), second, french, at(1)?)?, Ingested::Opened(second));
    let opened = closed.conversations().into_iter().find(|(id, ..)| *id == second).ok_or("absente")?;
    assert_eq!((opened.1.language().copied(), opened.1.version().get(), opened.2), (french, 1, at(1)?));

    // Un second message entre dans la suite ouverte ; en spam, elle n'en reçoit plus.
    let third = ConversationId::parse("0190a8f0-0000-7000-8000-0000000000c3")?;
    let write =
        |key: u64, new_id| closed.ingest(EmailKey(key), Some(demand()?), new_id, None, at(2)?).map_err(Error::from);
    assert_eq!(write(2, third)?, Ingested::Added(second));
    let suite = State::Opened(Box::new(closed.load(second).await?.ok_or("absente")?));
    let decided = decide(&suite, Command::MarkSpam { cap: cap()? }, at(3)?)?;
    closed.commit(Change { decided: &decided, now: at(3)?, outbox: &[], audit: None }).await?;
    assert_eq!(write(3, third)?, Ingested::Opened(third));
    let fourth = ConversationId::parse("0190a8f0-0000-7000-8000-0000000000c4")?;
    assert_eq!(
        closed.ingest(EmailKey(4), Some(second), fourth, None, at(4)?)?,
        Ingested::Added(second),
        "spam : sans bruit"
    );
    let other = ConversationId::parse("0190a8f0-0000-7000-8000-0000000000c5")?;
    closed.insert(other, ConversationStatus::Closed { at: at(0)? }, at(0)?)?;
    assert_eq!(
        closed.ingest(EmailKey(5), Some(other), fourth, None, at(5)?)?,
        Ingested::Opened(fourth),
        "autre demande"
    );

    // Fermée à son tour, la suivante garde sa langue si l'email ne dit pas la sienne.
    let (delays, late) = (AutoDelays::default(), at(3_000_000)?);
    let first = ConversationId::parse("0190a8f0-0000-7000-8000-0000000000c6")?;
    closed.ingest(EmailKey(6), None, first, french, at(5)?)?;
    for (command, now) in [(Command::Resolve { cap: cap()? }, at(6)?), (Command::AutoClose { delays }, late)] {
        let current = State::Opened(Box::new(closed.load(first).await?.ok_or("absente")?));
        closed.commit(Change { decided: &decide(&current, command, now)?, now, outbox: &[], audit: None }).await?;
    }
    let next = ConversationId::parse("0190a8f0-0000-7000-8000-0000000000c7")?;
    assert_eq!(closed.ingest(EmailKey(7), Some(first), next, None, late)?, Ingested::Opened(next));
    assert_eq!(closed.load(next).await?.ok_or("absente")?.language().copied(), french);
    Ok(())
}

/// P1-T24 : comme `store::routing`, la suite d'une demande fermée revient à qui la suivait s'il est présent, sinon au hasard.
#[tokio::test]
async fn ac_p1_t24_sim_follow_up_given_back() -> TestResult {
    for (present, given) in [
        (vec![agent(1)?, agent(2)?], Event::GivenBack { agent: agent(2)? }),
        (vec![agent(1)?], Event::Assigned { agent: agent(1)?, rule: None }),
    ] {
        let repo = repo()?;
        assign(&repo, 1).await?;
        let cap = can_assign(&active_principal(agent(1)?, Role::Agent)?)?;
        let delays = AutoDelays::default();
        for (command, secs) in [(Command::Resolve { cap }, 2), (Command::AutoClose { delays }, 60 * DAY)] {
            let decided = decide(&state(&repo).await?, command, at(secs)?)?;
            repo.commit(Change { decided: &decided, now: at(secs)?, outbox: &[], audit: None }).await?;
        }
        repo.set_present(present);
        let next = ConversationId::parse("0190a8f0-0000-7000-8000-0000000000c2")?;
        repo.ingest(EmailKey(2), Some(demand()?), next, None, at(61 * DAY)?)?;
        let events = repo.events_of(next);
        assert!(events.iter().any(|(event, _)| *event == given), "{events:?}");
    }
    Ok(())
}
