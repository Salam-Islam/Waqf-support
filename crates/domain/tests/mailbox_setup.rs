//! P2-T38c : réglages d'une boîte tapés à l'écran.

use domain::EmailAddress;
use domain::mailbox::SecretName;
use domain::mailbox_setup::{Field, MailboxSettings, SmtpPort, Typed, reply_domain};

fn typed() -> Typed {
    Typed {
        imap_host: " IMAP.example.org ".into(),
        smtp_host: "smtp.example.org".into(),
        smtp_port: "465".into(),
        secret: "mailbox-support".into(),
        ..Typed::default()
    }
}

#[test]
fn ac_p2_t38_mailbox_settings_are_read() {
    let read = MailboxSettings::parse(&typed()).unwrap();
    assert_eq!((read.imap_host.as_str(), read.smtp_host.as_str()), ("imap.example.org", "smtp.example.org"));
    assert_eq!((read.smtp_port, read.smtp_port.number()), (SmtpPort::Tls, 465));
    assert_eq!((read.send_login.clone(), read.junk_folder.clone(), read.sent_folder.clone()), (None, None, None));
    assert_eq!(
        (read.authserv_id.clone(), read.server_copies, read.plus_addressing, read.enabled),
        (None, false, false, false)
    );
    assert_eq!(read.secrets().map(SecretName::as_str).collect::<Vec<_>>(), ["mailbox-support"]);
    let full = Typed {
        smtp_port: "587".into(),
        send_user: "apikey".into(),
        send_secret: "mailbox-send".into(),
        junk_folder: " Courrier indésirable ".into(),
        sent_folder: "Envoyés".into(),
        authserv_id: "MX.example.org".into(),
        server_copies: true,
        plus_addressing: true,
        enabled: true,
        ..typed()
    };
    let read = MailboxSettings::parse(&full).unwrap();
    assert_eq!(read.smtp_port.number(), 587);
    assert_eq!(read.secrets().map(SecretName::as_str).collect::<Vec<_>>(), ["mailbox-support", "mailbox-send"]);
    assert_eq!(read.send_login.unwrap().user, "apikey");
    assert_eq!(
        (read.junk_folder.as_deref(), read.sent_folder.as_deref()),
        (Some("Courrier indésirable"), Some("Envoyés"))
    );
    assert_eq!(read.authserv_id.unwrap().as_str(), "mx.example.org");
    assert!(read.server_copies && read.plus_addressing && read.enabled);
    assert_eq!(reply_domain(&EmailAddress::parse("support@aide.example.org").unwrap()), "aide.example.org");
}

/// Une boîte réglée hors de l'écran sans dossier « Envoyés » se modifie sans le trouver d'abord (P1-T22t) ; le manque ne
/// peut pas être créé à l'écran.
#[test]
fn ac_p1_t22_mailbox_keeps_a_gap_it_already_had() {
    let gap = Typed { server_copies: true, ..typed() };
    let moved = Typed { smtp_port: "587".into(), ..gap.clone() };
    assert_eq!(MailboxSettings::parse_change(&gap, &moved).map(|read| read.smtp_port), Ok(SmtpPort::StartTls));
    let filled = Typed { sent_folder: "Envoyés".into(), ..gap.clone() };
    assert!(MailboxSettings::parse_change(&gap, &filled).is_ok());
    assert_eq!(MailboxSettings::parse_change(&filled, &gap), Err(Field::SentFolder), "dossier retiré");
    assert_eq!(MailboxSettings::parse_change(&typed(), &gap), Err(Field::SentFolder), "case cochée");
    let wrong = Typed { imap_host: "postgres".into(), ..gap.clone() };
    assert_eq!(MailboxSettings::parse_change(&gap, &wrong), Err(Field::ImapHost));
}

type Case = (&'static str, Field, fn(&mut Typed));

/// Un refus nomme son champ : serveur de la machine ou adresse IP, secret d'un autre usage, compte d'envoi à moitié rempli.
#[test]
fn ac_p2_t38_wrong_mailbox_field_is_named() {
    let cases: [Case; 18] = [
        ("vide", Field::ImapHost, |t| t.imap_host.clear()),
        ("machine", Field::ImapHost, |t| t.imap_host = "postgres".into()),
        ("adresse IP", Field::ImapHost, |t| t.imap_host = "192.0.2.1".into()),
        ("port collé", Field::SmtpHost, |t| t.smtp_host = "smtp.example.org:25".into()),
        ("port 25", Field::SmtpPort, |t| t.smtp_port = "25".into()),
        ("secret du serveur", Field::Secret, |t| t.secret = "csrf_key".into()),
        ("chemin", Field::Secret, |t| t.secret = "mailbox-../a".into()),
        ("sans identifiant", Field::SendUser, |t| t.send_secret = "mailbox-send".into()),
        ("identifiant avec espace", Field::SendUser, |t| t.send_user = "a b".into()),
        ("identifiant long", Field::SendUser, |t| t.send_user = "a".repeat(256)),
        ("sans secret d'envoi", Field::SendSecret, |t| t.send_user = "apikey".into()),
        ("secret de la réception", Field::SendSecret, |t| {
            t.send_user = "a".repeat(255);
            t.send_secret = "mailbox-support".into();
        }),
        ("dossier long", Field::JunkFolder, |t| t.junk_folder = "é".repeat(256)),
        ("dossier sur deux lignes", Field::JunkFolder, |t| t.junk_folder = "a\r\nb".into()),
        ("envoyés long", Field::SentFolder, |t| t.sent_folder = "é".repeat(256)),
        ("copie sans dossier", Field::SentFolder, |t| t.server_copies = true),
        ("serveur de confiance", Field::AuthservId, |t| t.authserv_id = "mx example".into()),
        ("port vide", Field::SmtpPort, |t| t.smtp_port.clear()),
    ];
    for (case, field, change) in cases {
        let mut wrong = typed();
        change(&mut wrong);
        assert_eq!(MailboxSettings::parse(&wrong), Err(field), "{case}");
    }
    let longest = Typed { junk_folder: "é".repeat(255), ..typed() };
    assert!(MailboxSettings::parse(&longest).is_ok());
    let names = [
        Field::Address,
        Field::ImapHost,
        Field::SmtpHost,
        Field::SmtpPort,
        Field::Secret,
        Field::SendUser,
        Field::SendSecret,
        Field::JunkFolder,
        Field::SentFolder,
        Field::AuthservId,
    ]
    .map(Field::name);
    assert_eq!(
        names,
        [
            "address",
            "imap_host",
            "smtp_host",
            "smtp_port",
            "secret",
            "send_user",
            "send_secret",
            "junk_folder",
            "sent_folder",
            "authserv_id"
        ]
    );
}
