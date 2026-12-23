//! Classification d'un email reçu (P1-T4a), sur des en-têtes déjà lus : la catégorie de chaque signal, seul puis avec
//! d'autres. Les emails complets sont dans `crates/mail/tests/classify.rs`.

use domain::EmailAddress;
use domain::auth::AuthResults;
use domain::classify::{AutoReplySignal, Category, classify};
use domain::mailbox::MailFolder;
use domain::parsed::{IdempotenceKey, ParsedEmail, Sender};

fn email(headers: &[(&str, &str)]) -> ParsedEmail {
    let from = "nadia@example.net";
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
