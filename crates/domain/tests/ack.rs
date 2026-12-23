//! P1-T16a : qui peut recevoir un accusé de réception automatique (EMAIL §4.2). Données inventées, domaines `example.*`.

use domain::ack::{ack_to, form_ack_to};
use domain::auth::{AuthResults, AuthVerdict, Verified};
use domain::classify::{AutoReplySignal, Category};
use domain::parsed::{IdempotenceKey, ParsedEmail, Sender, SuspicionReason};
use domain::threading::{SenderCheck, ThreadDecision, ThreadVia};
use domain::{ConversationId, EmailAddress, Timestamp, limits};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NOW: i64 = 1_796_205_600;

fn now() -> Result<Timestamp, Box<dyn std::error::Error>> {
    Ok(Timestamp::from_unix_micros(NOW * 1_000_000)?)
}

fn dmarc(verdict: AuthVerdict, domain: &str) -> AuthResults {
    AuthResults::Trusted(Verified { dmarc: Some(verdict), dmarc_from: Some(domain.into()), ..Verified::default() })
}

/// L'email d'une personne, authentifié par le serveur de la boîte, reçu à l'instant.
fn email(from: &str) -> ParsedEmail {
    let domain = from.rsplit_once('@').map_or("", |(_, d)| d);
    ParsedEmail {
        message_id: None,
        key: IdempotenceKey::Raw,
        in_reply_to: vec![],
        references: vec![],
        from: Sender { raw: Some(from.into()), display_name: None, address: EmailAddress::parse(from).ok() },
        recipients: vec![],
        subject: "Écran noir".into(),
        date: Some(NOW),
        classification_headers: vec![],
        report: None,
        text: None,
        html: None,
        attachments: vec![],
        auth: dmarc(AuthVerdict::Pass, domain),
        suspicion: vec![],
        dsn: None,
        language: None,
    }
}

fn ack(email: &ParsedEmail) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let to = ack_to(email, Category::Human, &ThreadDecision::New, now()?);
    Ok(to.map(|to| to.as_str().to_owned()))
}

#[test]
fn ac_p1_t16_new_request_from_a_person_gets_an_ack() -> TestResult {
    assert_eq!(ack(&email("nadia@example.net"))?.as_deref(), Some("nadia@example.net"));
    // Un mot d'une adresse de machine dans un vrai nom ne suffit pas.
    for person in ["bounceur@example.net", "root.martin@example.net", "reply@example.net", "owner@example.net"] {
        assert_eq!(ack(&email(person))?.as_deref(), Some(person));
    }
    Ok(())
}

/// Seul un email classé « humain » : ni auto-réponse (en-tête ou sujet seul), ni avis de non-remise, liste, accusé de
/// lecture, boucle ou indésirable.
#[test]
fn ac_p1_t16_no_ack_outside_the_human_category() -> TestResult {
    let mail = email("nadia@example.net");
    for category in [
        Category::Loop,
        Category::Bounce,
        Category::ReadReceipt,
        Category::AutoReply(AutoReplySignal::Header),
        Category::AutoReply(AutoReplySignal::Subject),
        Category::Bulk,
        Category::Spam,
    ] {
        assert_eq!(ack_to(&mail, category, &ThreadDecision::New, now()?), None, "{category:?}");
    }
    Ok(())
}

/// Une nouvelle demande seulement : un message rattaché n'en reçoit pas. La suite d'une demande fermée en est une, sauf si
/// l'expéditeur n'est pas son contact.
#[test]
fn ac_p1_t16_no_ack_unless_the_request_is_new() -> TestResult {
    let mail = email("nadia@example.net");
    let id = ConversationId::from_uuid(Uuid::from_u128(7))?;
    let attached = |sender| ThreadDecision::Attach { conversation: id, via: ThreadVia::Token, sender };
    let linked = |sender| ThreadDecision::NewLinked { previous: id, sender };
    for thread in [attached(SenderCheck::Contact), attached(SenderCheck::Mismatch), linked(SenderCheck::Mismatch)] {
        assert_eq!(ack_to(&mail, Category::Human, &thread, now()?), None, "{thread:?}");
    }
    assert!(ack_to(&mail, Category::Human, &linked(SenderCheck::Contact), now()?).is_some());
    Ok(())
}

/// Sans preuve que l'adresse a bien écrit (DMARC `pass` du serveur de confiance pour ce domaine), rien ne part.
#[test]
fn ac_p1_t16_no_ack_without_dmarc_pass() -> TestResult {
    let spf_only = Verified { spf: Some(AuthVerdict::Pass), ..Verified::default() };
    for auth in [
        AuthResults::Unknown,
        AuthResults::Trusted(Verified::default()),
        AuthResults::Trusted(spf_only),
        dmarc(AuthVerdict::Fail, "example.net"),
        dmarc(AuthVerdict::None, "example.net"),
        dmarc(AuthVerdict::Pass, "example.com"),
    ] {
        assert_eq!(ack(&ParsedEmail { auth: auth.clone(), ..email("nadia@example.net") })?, None, "{auth:?}");
    }
    Ok(())
}

#[test]
fn ac_p1_t16_no_ack_to_a_suspicious_sender() -> TestResult {
    for reason in [SuspicionReason::DisplayNameImpersonation, SuspicionReason::AmbiguousFrom] {
        assert_eq!(ack(&ParsedEmail { suspicion: vec![reason], ..email("nadia@example.net") })?, None);
    }
    let mut unreadable = email("nadia@example.net");
    unreadable.from.address = None;
    assert_eq!(ack(&unreadable)?, None);
    Ok(())
}

#[test]
fn ac_p1_t16_no_ack_to_an_unattended_address() -> TestResult {
    for local in [
        "noreply",
        "no-reply",
        "no_reply",
        "No.Reply",
        "noreply-123",
        "billing-noreply",
        "noreply+abc",
        "donotreply",
        "do-not-reply",
        "dont-reply",
        "ne-pas-repondre",
        "nepasrepondre",
        "non-rispondere",
        "no-responder",
        "mailer-daemon",
        "postmaster",
        "bounce",
        "bounces+nadia=example.org",
        "root",
        "listserv",
        "majordomo",
        "owner-mosquees",
        "mosquees-request",
        "notifications",
        "newsletter",
    ] {
        assert_eq!(ack(&email(&format!("{local}@example.net")))?, None, "{local}");
    }
    Ok(())
}

/// Ce que l'enveloppe ou les en-têtes de l'email demandent : pas de réponse automatique (RFC 3834, Exchange).
#[test]
fn ac_p1_t16_no_ack_when_the_email_refuses_one() -> TestResult {
    let with = |name: &str, value: &str| ParsedEmail {
        classification_headers: vec![(name.into(), value.into())],
        ..email("nadia@example.net")
    };
    assert_eq!(ack(&with("return-path", " <> "))?, None);
    assert!(ack(&with("return-path", "<nadia@example.net>"))?.is_some());
    assert_eq!(ack(&with("x-auto-response-suppress", "OOF, AutoReply"))?, None);
    // Jugé indésirable par un serveur, on ne sait pas lequel : la demande s'ouvre, mais rien ne part tout seul (T12).
    assert_eq!(ack(&with("x-spam-flag", " YES"))?, None);
    assert_eq!(ack(&with("x-spam-status", "Yes, score=9.1 required=5.0"))?, None);
    assert!(ack(&with("x-spam-flag", "NO"))?.is_some());
    assert!(ack(&with("x-spam-status", "No, score=0.1"))?.is_some());
    Ok(())
}

/// Un ancien email (boîte relevée pour la première fois, longue panne) ou sans date ne reçoit rien.
#[test]
fn ac_p1_t16_no_ack_to_an_old_email() -> TestResult {
    let dated = |date| ParsedEmail { date, ..email("nadia@example.net") };
    assert_eq!(ack(&dated(None))?, None);
    assert_eq!(ack(&dated(Some(NOW - 24 * 3600 - 1)))?, None);
    assert!(ack(&dated(Some(NOW - 24 * 3600)))?.is_some());
    assert!(ack(&dated(Some(NOW + 3600)))?.is_some(), "horloge en avance");
    assert_eq!(ack(&dated(Some(NOW + 3601)))?, None, "date future : on ne sait pas son âge");
    assert_eq!(ack(&dated(Some(i64::MAX)))?, None);
    assert_eq!(ack(&dated(Some(i64::MIN)))?, None);
    Ok(())
}

#[test]
fn ac_p1_t16_reply_tag_is_ignored_to_know_our_own_address() -> TestResult {
    let to = ack_to(&email("Support+r.abc@example.org"), Category::Human, &ThreadDecision::New, now()?);
    assert_eq!(to.map(|to| to.untagged()).as_deref(), Some("support@example.org"));
    let plain = ack_to(&email("nadia@example.net"), Category::Human, &ThreadDecision::New, now()?);
    assert_eq!(plain.map(|to| to.untagged()).as_deref(), Some("nadia@example.net"));
    Ok(())
}

/// Formulaire de contact : une personne reçoit l'accusé, une adresse que personne ne lit n'en reçoit pas.
#[test]
fn ac_p3_t1c_form_ack_only_to_a_read_address() -> TestResult {
    let to = |address: &str| Ok::<_, Box<dyn std::error::Error>>(form_ack_to(&EmailAddress::parse(address)?));
    assert_eq!(to("omar@example.net")?.map(|to| to.as_str().to_owned()).as_deref(), Some("omar@example.net"));
    assert!(to("no-reply@example.net")?.is_none());
    Ok(())
}

/// P3-T1c (SPEC F-WIDGET-4) : accusés du formulaire et jeton de suivi.
#[test]
fn ac_p3_t1c_tracking_limits_match_spec() {
    assert_eq!((limits::WIDGET_ACK_MAX_PER_HOUR, limits::WIDGET_ACK_DOMAIN_MAX_PER_HOUR), (30, 15));
    assert_eq!(limits::WIDGET_ACK_DEFER_MAX_HOURS, 3);
    assert!(std::time::Duration::from_hours(24) <= limits::ACK_MAX_AGE, "un accusé différé part encore");
    assert_eq!(limits::TRACKING_TOKEN_BYTES, 16);
    assert_eq!(limits::TRACKING_TOKEN_VALIDITY, std::time::Duration::from_hours(2160));
}

/// P3-T3 : bornes de la page de suivi.
#[test]
fn ac_p3_t3_tracking_page_limits() {
    assert_eq!((limits::TRACKING_MESSAGES_MAX, limits::TRACKING_REPLIES_PER_HOUR), (100, 10));
    assert_eq!(limits::TRACKING_REPEAT_WINDOW, std::time::Duration::from_mins(10));
    assert_eq!((limits::TRACKING_RATE_PER_IP, limits::TRACKING_RATE_PER_NETWORK), (60, 300));
}
