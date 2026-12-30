//! Classification d'un email reçu (P1-T4a), sur des en-têtes déjà lus : la catégorie de chaque signal, seul puis avec
//! d'autres. Les emails complets sont dans `crates/mail/tests/classify.rs`.

use domain::EmailAddress;
use domain::auth::AuthResults;
use domain::classify::{AutoReplySignal, Category, ReportKind, classify};
use domain::limits;
use domain::mailbox::MailFolder;
use domain::parsed::{IdempotenceKey, ParsedEmail, Sender, SuspicionReason};

fn email(headers: &[(&str, &str)]) -> ParsedEmail {
    email_from("nadia@example.net", headers)
}

fn email_from(from: &str, headers: &[(&str, &str)]) -> ParsedEmail {
    ParsedEmail {
        message_id: None,
        key: IdempotenceKey::Raw,
        in_reply_to: vec![],
        references: vec![],
        from: Sender { raw: Some(from.into()), display_name: None, address: EmailAddress::parse(from).ok() },
        recipients: vec![],
        subject: "Écran noir".into(),
        date: None,
        classification_headers: headers.iter().map(|(n, v)| ((*n).into(), (*v).into())).collect(),
        report: None,
        text: None,
        html: None,
        attachments: vec![],
        auth: AuthResults::Unknown,
        suspicion: vec![],
        dsn: None,
        language: None,
    }
}

/// Audit du 22 déc. 2026 (T12) : seul le dossier des indésirables classe en spam ; un en-tête `X-Spam-*` ne change pas la
/// catégorie, quels que soient les autres signaux.
#[test]
fn ac_p1_t4_only_the_junk_folder_means_spam() {
    let auto = Category::AutoReply(AutoReplySignal::Header);
    let cases: [(&[(&str, &str)], Category); 10] = [
        (&[], Category::Human),
        (&[("auto-submitted", "no")], Category::Human),
        (&[("auto-submitted", "auto-replied")], auto),
        (&[("x-autoreply", "yes")], auto),
        (&[("x-autorespond", "vacation")], auto),
        (&[("x-autoreply", "no")], Category::Human),
        (&[("precedence", "auto_reply")], auto),
        (&[("precedence", "first-class")], Category::Human),
        (&[("list-id", "<lot.example.net>")], Category::Bulk),
        (&[("x-waqf-loop", "1a2b3c")], Category::Loop),
    ];
    for (headers, expected) in cases {
        assert_eq!(classify(&email(headers), MailFolder::Inbox, &[], 0), expected, "{headers:?}");
        let marked = [headers, &[("x-spam-flag", "YES"), ("x-spam-status", "Yes, score=9.1")]].concat();
        assert_eq!(classify(&email(&marked), MailFolder::Inbox, &[], 0), expected, "{marked:?}");
        assert_eq!(classify(&email(headers), MailFolder::Junk, &[], 0), Category::Spam, "indésirables {headers:?}");
    }
}

/// Contrôle hebdomadaire du 30 déc. 2026 (P2-T2b) : notre propre boîte suffit pour une boucle, le débit seul aussi. Un email
/// suspect qui porte notre adresse n'est pas une boucle : il doit rester visible comme une usurpation.
#[test]
fn ac_p2_t2b_loop_needs_our_mailbox_or_the_rate() {
    let own = ["support@example.org".to_owned()];
    let max = limits::LOOP_MAX_PER_SENDER_PER_HOUR;
    let ours = email_from("Support@example.org", &[]);
    assert_eq!(classify(&ours, MailFolder::Inbox, &own, 0), Category::Loop, "notre boîte, sans débit");
    assert_eq!(classify(&email(&[]), MailFolder::Inbox, &own, max), Category::Loop, "débit seul");
    assert_eq!(classify(&email(&[]), MailFolder::Inbox, &own, max - 1), Category::Human, "sous le débit");
    let forged = ParsedEmail { suspicion: vec![SuspicionReason::DmarcNotPass], ..ours };
    assert_eq!(classify(&forged, MailFolder::Inbox, &own, 0), Category::Human, "usurpation");
}

/// P2-T2b : un avis de non-remise se reconnaît à son rapport standard seul, ou à l'expéditeur système **et** au sujet ;
/// l'un des deux ne suffit pas, sinon le message d'une personne serait pris pour un avis.
#[test]
fn ac_p2_t2b_bounce_needs_report_or_system_sender_and_subject() {
    let (person, system) = ("nadia@example.net", "MAILER-DAEMON@example.net");
    let (plain, failed) = ("Écran noir", "Undelivered Mail Returned to Sender");
    for (from, subject, report, expected) in [
        (person, plain, Some(ReportKind::DeliveryStatus), Category::Bounce),
        (system, failed, None, Category::Bounce),
        ("postmaster@example.net", failed, None, Category::Bounce),
        (system, plain, None, Category::Human),
        (person, failed, None, Category::Human),
    ] {
        let email = ParsedEmail { subject: subject.into(), report, ..email_from(from, &[]) };
        assert_eq!(classify(&email, MailFolder::Inbox, &[], 0), expected, "{from} {subject} {report:?}");
    }
}
