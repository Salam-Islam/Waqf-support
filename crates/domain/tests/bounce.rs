//! P2-T4c2 : un avis de non-remise ne compte que s'il cite exactement un Message-ID de la forme des nôtres et nomme
//! l'adresse de la réponse. Données inventées, domaines `example.*`.

use domain::bounce::{
    BounceOutcome, CitedAck, CitedReply, EnhancedStatus, bounce_thread, cited_ack, cited_reply, outcome_for,
};
use domain::parsed::DsnReport;
use domain::threading::{ConversationState, SenderCheck, ThreadDecision};
use domain::{AckId, ConversationId, MessageId};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const MESSAGE: &str = "0190a8f0-0000-7000-8000-0000000000e1";
const CLIENT: &str = "nadia@example.net";

fn citing(original: Option<&str>) -> DsnReport {
    DsnReport { original_message_id: original.map(Into::into), ..DsnReport::default() }
}

#[test]
fn ac_p2_t4_bounce_reads_our_message_id_exactly() -> TestResult {
    let want = CitedReply { message: MessageId::parse(MESSAGE)?, domain: "reply.example.org".into() };
    assert_eq!(cited_reply(&citing(Some(&format!("{MESSAGE}@reply.example.org")))), Some(want));
    let upper = format!("{}@reply.example.org", MESSAGE.to_uppercase());
    let prefixed = format!("x{MESSAGE}@reply.example.org");
    for other in ["", MESSAGE, "0189dead@reply.example.org", &upper, &prefixed] {
        assert_eq!(cited_reply(&citing(Some(other))), None, "{other}");
    }
    assert_eq!(cited_reply(&citing(None)), None);
    Ok(())
}

/// Le Message-ID d'un accusé (`ack-<ligne>`) ne se confond pas avec celui d'une réponse, ni l'inverse.
#[test]
fn ac_p1_t16_ack_bounce_reads_our_message_id_exactly() -> TestResult {
    let ours = format!("ack-{MESSAGE}@reply.example.org");
    let want = CitedAck { ack: AckId::parse(MESSAGE)?, domain: "reply.example.org".into() };
    assert_eq!(cited_ack(&citing(Some(&ours))), Some(want));
    assert_eq!(cited_reply(&citing(Some(&ours))), None);
    let upper = format!("ack-{}@reply.example.org", MESSAGE.to_uppercase());
    let reply = format!("{MESSAGE}@reply.example.org");
    let twice = format!("ack-{ours}");
    for other in ["", "ack-", &format!("ack-{MESSAGE}"), "ack-0189dead@reply.example.org", &upper, &reply, &twice] {
        assert_eq!(cited_ack(&citing(Some(other))), None, "{other}");
    }
    assert_eq!(cited_ack(&citing(None)), None);
    Ok(())
}

/// Tout ce qui suit le premier `@` est comparé au domaine de la boîte : un suffixe ajouté ne passe pas pour le nôtre.
#[test]
fn ac_p2_t4_bounce_keeps_the_whole_domain() {
    let cited = cited_reply(&citing(Some(&format!("{MESSAGE}@reply.example.org@example.net"))));
    assert_eq!(cited.map(|c| c.domain), Some("reply.example.org@example.net".to_owned()));
}

#[test]
fn ac_p2_t4_bounce_outcome_is_about_the_reply_recipient() {
    let list = |addresses: &[&str]| addresses.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
    let other = "autre@example.net";
    for (failed, delayed, want) in [
        (list(&[other, CLIENT]), list(&[]), Some(BounceOutcome::Failed)),
        (list(&["NADIA@example.net"]), list(&[]), Some(BounceOutcome::Failed)),
        (list(&[other]), list(&[CLIENT]), Some(BounceOutcome::Delayed)),
        (list(&[CLIENT]), list(&[CLIENT]), Some(BounceOutcome::Failed)),
        (list(&[other]), list(&[other]), None),
        (list(&[]), list(&[]), None),
    ] {
        let dsn = DsnReport { failed, delayed, ..DsnReport::default() };
        assert_eq!(outcome_for(&dsn, CLIENT), want, "{dsn:?}");
    }
}

/// Fermée : une demande liée, jamais au nom du contact. Sinon l'avis entre dans la demande.
#[test]
fn ac_p2_t4_bounce_thread_by_request_state() -> TestResult {
    let conversation = ConversationId::parse("0190a8f0-0000-7000-8000-0000000000c1")?;
    let (message, outcome) = (MessageId::parse(MESSAGE)?, BounceOutcome::Failed);
    let thread = |state| bounce_thread(conversation, state, message, outcome);
    let joined = ThreadDecision::Bounce { conversation, message, outcome };
    assert_eq!(thread(ConversationState::Active), joined);
    assert_eq!(thread(ConversationState::Spam), joined);
    let linked = ThreadDecision::NewLinked { previous: conversation, sender: SenderCheck::Mismatch };
    assert_eq!(thread(ConversationState::Closed), linked);
    Ok(())
}

/// Seuls les codes `5.1.x` qui parlent de l'adresse du destinataire la disent morte : ni boîte pleine, ni refus de
/// contenu ou de politique, ni code sur notre propre adresse (5.1.7, 5.1.8), ni code temporaire ou absent.
#[test]
fn ac_p2_t27_only_address_codes_say_it_is_gone() {
    for code in ["5.1.0", "5.1.1", "5.1.2", "5.1.3", "5.1.6", "5.1.10", " 5.1.1 (user unknown)"] {
        assert!(EnhancedStatus::parse(code).is_some_and(EnhancedStatus::address_gone), "{code}");
    }
    for code in ["5.1.5", "5.1.7", "5.1.8", "5.2.1", "5.2.2", "5.7.1", "5.0.0", "4.1.1", "2.1.1"] {
        assert!(EnhancedStatus::parse(code).is_some_and(|s| !s.address_gone()), "{code}");
    }
}

#[test]
fn ac_p2_t27_status_code_is_bounded_and_validated() {
    assert!(EnhancedStatus::parse("5.999.999").is_some());
    for code in ["", "5", "5.1", "5.1.1.1", "3.1.1", "55.1.1", "5.1000.1", "5.1.1000", "5.+1.1", "5..1", "5.1.x", "x"] {
        assert_eq!(EnhancedStatus::parse(code), None, "{code}");
    }
}

#[test]
fn ac_p2_t27_a_dead_address_outcome_is_about_the_recipient() {
    let list = |addresses: &[&str]| addresses.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
    let dsn = DsnReport { failed: list(&[CLIENT]), gone: list(&["NADIA@example.net"]), ..DsnReport::default() };
    assert_eq!(outcome_for(&dsn, CLIENT), Some(BounceOutcome::AddressGone));
    let other = DsnReport { gone: list(&["autre@example.net"]), ..dsn };
    assert_eq!(outcome_for(&other, CLIENT), Some(BounceOutcome::Failed));
}
