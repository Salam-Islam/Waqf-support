//! P2-T4c2 : un avis de non-remise ne compte que s'il cite exactement un Message-ID de la forme des nôtres et nomme
//! l'adresse de la réponse. Données inventées, domaines `example.*`.

use domain::bounce::{BounceOutcome, CitedReply, bounce_thread, cited_reply, outcome_for};
use domain::parsed::DsnReport;
use domain::threading::{ConversationState, SenderCheck, ThreadDecision};
use domain::{ConversationId, MessageId};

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
        let dsn = DsnReport { failed, delayed, original_message_id: None };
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
