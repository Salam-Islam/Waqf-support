//! Audit du 22 déc. 2026 (E3) : `ImapIdleSource` contre un serveur IMAP scripté, en TLS sur la boucle locale, pour ce
//! que Dovecot ne montre jamais : un email présent que le serveur n'arrive pas à décrire ou à rendre. async-imap lit le
//! `NO` final d'un `FETCH` comme un succès : seul ce qui manque dans la réponse le trahit. Données inventées.

use std::collections::BTreeSet;
use std::error::Error;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use domain::limits;
use domain::mailbox::{Fetched, MailCursor, MailFolder, SecretName, SourceError, UidValidity};
use domain::ports::{InboundMailSource, MailboxListing};
use mail::imap::tls_with_roots;
use mail::{ImapIdleSource, ImapSettings, SecretRef};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

type R<T> = Result<T, Box<dyn Error>>;

/// La boîte du serveur : ses UID, ceux dont il ne rend pas la taille, et ceux dont il ne rend pas le contenu.
#[derive(Default)]
struct Mailbox {
    uids: BTreeSet<u32>,
    no_size: BTreeSet<u32>,
    no_body: BTreeSet<u32>,
    /// `SEARCH` ne trouve rien, même ce que `FETCH` décrit.
    broken_search: bool,
}

type Shared = Arc<Mutex<Mailbox>>;

fn raw(uid: u32) -> String {
    format!("Message-ID: <{uid}@example.net>\r\n\r\nSalam {uid}")
}

/// `12`, `1:200` ou `13:*` (qui désigne toujours au moins le dernier email).
fn selected(mailbox: &Mailbox, set: &str) -> Vec<u32> {
    let last = mailbox.uids.last().copied().unwrap_or(0);
    let number = |n: &str| if n == "*" { last } else { n.parse().unwrap_or(0) };
    let (a, b) = set.split_once(':').unwrap_or((set, set));
    let (a, b) = (number(a).min(number(b)), number(a).max(number(b)));
    mailbox.uids.range(a..=b).copied().collect()
}

/// Réponse à une commande `UID …` : les lignes, et « tout a été rendu » (sinon la réponse finale est `NO`).
fn answer(mailbox: &Mailbox, command: &str) -> (String, bool) {
    let mut words = command.split(' ').skip(2);
    let (verb, what) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
    if verb == "SEARCH" {
        let set = if what == "UID" { words.next().unwrap_or_default() } else { "1:*" };
        let found: String = selected(mailbox, set).iter().map(|uid| format!(" {uid}")).collect();
        return (format!("* SEARCH{}\r\n", if mailbox.broken_search { "" } else { &found }), true);
    }
    let (mut lines, mut complete) = (String::new(), true);
    for (n, uid) in selected(mailbox, what).into_iter().enumerate() {
        let (size, headers) = (command.contains("RFC822.SIZE"), command.contains("HEADER.FIELDS"));
        if (if size { &mailbox.no_size } else { &mailbox.no_body }).contains(&uid) {
            complete = false;
            continue;
        }
        let raw = raw(uid);
        let n = n + 1;
        lines.push_str(&if size {
            format!("* {n} FETCH (UID {uid} RFC822.SIZE {})\r\n", raw.len())
        } else if headers {
            let head = format!("Message-ID: <{uid}@example.net>\r\n\r\n");
            format!("* {n} FETCH (UID {uid} BODY[HEADER.FIELDS (MESSAGE-ID)] {{{}}}\r\n{head})\r\n", head.len())
        } else {
            format!("* {n} FETCH (UID {uid} BODY[] {{{}}}\r\n{raw})\r\n", raw.len())
        });
    }
    (lines, complete)
}

async fn converse(tcp: TcpStream, acceptor: TlsAcceptor, mailbox: Shared) {
    let Ok(tls) = acceptor.accept(tcp).await else { return };
    let mut stream = BufReader::new(tls);
    let _ = stream.get_mut().write_all(b"* OK test\r\n").await;
    let mut line = String::new();
    loop {
        line.clear();
        if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
            return;
        }
        let command = line.trim_end();
        let tag = command.split(' ').next().unwrap_or_default();
        let (data, complete) = match command.split(' ').nth(1) {
            Some("SELECT" | "EXAMINE") => ("* 1 EXISTS\r\n* OK [UIDVALIDITY 7] ok\r\n".to_owned(), true),
            Some("UID") => mailbox.lock().map(|m| answer(&m, command)).unwrap_or_default(),
            _ => (String::new(), true),
        };
        let done = if complete { "OK fait" } else { "NO [SERVERBUG] certains messages n'ont pas pu etre lus" };
        let _ = stream.get_mut().write_all(format!("{data}{tag} {done}\r\n").as_bytes()).await;
    }
}

/// Un serveur, et la source qui s'y connecte.
async fn serve(test: &str, mailbox: Mailbox) -> R<(ImapIdleSource, Shared)> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("imap-scripted").join(test);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let openssl = |args: &str| -> R<()> {
        let out = std::process::Command::new("openssl").args(args.split(' ')).current_dir(&dir).output()?;
        if out.status.success() { Ok(()) } else { Err(format!("openssl {args} a échoué").into()) }
    };
    std::fs::write(dir.join("ext.cnf"), "subjectAltName=DNS:localhost\n")?;
    let key = "-newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes";
    openssl(&format!("req -x509 {key} -days 2 -subj /CN=Test -keyout ca.key -out ca.crt"))?;
    openssl(&format!("req {key} -subj /CN=localhost -keyout tls.key -out tls.csr"))?;
    openssl("x509 -req -in tls.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 2 -extfile ext.cnf -out tls.crt")?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let server = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from_pem_file(dir.join("tls.crt"))?],
            PrivateKeyDer::from_pem_file(dir.join("tls.key"))?,
        )?;
    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from_pem_file(dir.join("ca.crt"))?)?;
    std::fs::write(dir.join("mailbox-test"), "aaaa-bbbb")?;
    std::fs::set_permissions(dir.join("mailbox-test"), std::fs::Permissions::from_mode(0o400))?;

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let settings = ImapSettings {
        host: "localhost".into(),
        port: listener.local_addr()?.port(),
        user: "test".into(),
        junk_folder: None,
        sent_folder: None,
    };
    let shared = Arc::new(Mutex::new(mailbox));
    let (acceptor, seen) = (TlsAcceptor::from(Arc::new(server)), Arc::clone(&shared));
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            tokio::spawn(converse(tcp, acceptor.clone(), Arc::clone(&seen)));
        }
    });
    let secret = SecretRef::check(SecretName::parse("mailbox-test")?, &dir)?;
    Ok((ImapIdleSource::new(settings, secret, tls_with_roots(roots)?), shared))
}

fn mailbox(uids: impl IntoIterator<Item = u32>, no_size: &[u32], no_body: &[u32]) -> Mailbox {
    let set = |uids: &[u32]| uids.iter().copied().collect();
    Mailbox { uids: uids.into_iter().collect(), no_size: set(no_size), no_body: set(no_body), ..Mailbox::default() }
}

fn after(last_uid: u32) -> R<Option<MailCursor>> {
    Ok(Some(MailCursor { uid_validity: UidValidity::new(7).ok_or("nulle")?, last_uid }))
}

fn message(uid: u32) -> R<Fetched> {
    Ok(Fetched::Message { uid: domain::mailbox::ImapUid::new(uid).ok_or("nul")?, raw: raw(uid).into_bytes() })
}

/// Le lot s'arrête avant l'email 12, qui n'est ni décrit ni rendu : le curseur ne peut pas le dépasser.
#[tokio::test]
async fn ac_p1_t1_undescribed_email_stops_the_batch() -> R<()> {
    let (mut source, server) = serve("stops", mailbox([11, 12, 13], &[12], &[12])).await?;
    assert_eq!(source.fetch(MailFolder::Inbox, after(10)?).await?.items(), [message(11)?]);
    // Panne passagère : une fois réparée, rien n'a été perdu.
    *server.lock().map_err(|_| "verrou")? = mailbox([11, 12, 13], &[], &[]);
    assert_eq!(source.fetch(MailFolder::Inbox, after(11)?).await?.items(), [message(12)?, message(13)?]);
    Ok(())
}

/// Premier de la relève, cet email est une erreur, jamais « rien de neuf ».
#[tokio::test]
async fn ac_p1_t1_undescribed_first_email_is_an_error() -> R<()> {
    for (test, uids) in [("first", vec![12, 13]), ("alone", vec![12]), ("far", vec![12 + limits::IMAP_UID_WINDOW])] {
        let hidden: Vec<u32> = uids.iter().take(1).copied().collect();
        let (mut source, _server) = serve(test, mailbox(uids, &hidden, &hidden)).await?;
        assert_eq!(source.fetch(MailFolder::Inbox, after(10)?).await.err(), Some(SourceError::Protocol), "{test}");
    }
    Ok(())
}
