//! Audit du 22 déc. 2026 (E3) : `ImapIdleSource` contre un serveur IMAP scripté, en TLS sur la boucle locale, pour ce
//! que Dovecot ne montre jamais : un email présent que le serveur n'arrive pas à décrire ou à rendre. async-imap lit le
//! `NO` final d'un `FETCH` comme un succès : seul ce qui manque dans la réponse le trahit. Données inventées.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use domain::limits;
use domain::mailbox::{Fetched, ImapUid, MailCursor, MailFolder, SecretName, SentMessageId, SourceError, UidValidity};
use domain::ports::{InboundMailSource, MailboxArchive, MailboxListing, SentDeposit, SentLookup};
use mail::imap::{Folder, FolderRole, tls_with_roots};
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
    /// `SEARCH` finit par `NO` ou `BAD`, après une ligne vide.
    refused_search: Option<&'static str>,
    /// Seules les recherches dont l'intervalle finit ainsi sont refusées ; vide : toutes.
    refused_range: &'static str,
    /// Emails dont le serveur annonce une petite taille, puis envoie bien plus que le maximum admis.
    lying: BTreeSet<u32>,
    /// Email supprimé juste après avoir été décrit.
    deleted_after_listing: Option<u32>,
    /// Tailles annoncées, si ce ne sont pas les vraies.
    announced: BTreeMap<u32, usize>,
    /// Email dont la lecture coupe la connexion.
    cut: Option<u32>,
    idle: Idle,
    logins: usize,
    /// Dossier « Envoyés » non réglé dans la source.
    unset: bool,
    /// Lignes de la réponse à `LIST` ; vide : la connexion est coupée.
    list: &'static str,
    /// Réponse à `APPEND`, sans attendre le contenu ; vide : la commande n'est pas attendue.
    append: &'static str,
    appends: usize,
    /// `EXAMINE` et `SELECT` sont refusés par `NO`.
    refused_folder: bool,
    /// `MOVE` est annoncé ; et la fin d'un déplacement est refusée par `NO`.
    moves: bool,
    refused_move: bool,
    /// Nom du dossier (entre guillemets) dont `CREATE` est refusé ; `Archive"` : tous ; vide : aucun.
    refused_create: &'static str,
    /// Recherches demandées, et commandes qui changent la boîte, sans leur étiquette.
    searched: Vec<String>,
    changes: Vec<String>,
    /// `LOGIN` est refusé par `NO`.
    refused_login: bool,
}

/// Ce que fait le serveur d'une commande `IDLE`.
#[derive(Default, Clone, Copy)]
enum Idle {
    /// Il ne l'annonce pas dans ses capacités.
    #[default]
    Absent,
    /// Annoncée, puis `BAD`.
    Refused,
    /// Annoncée, puis la connexion est coupée.
    Cut,
    /// Acceptée, puis « je suis là » sans arrêt, sans rien de neuf.
    Chatty,
}

type Shared = Arc<Mutex<Mailbox>>;

fn raw(uid: u32) -> String {
    format!("Message-ID: <{uid}@example.net>\r\n\r\nSalam {uid}")
}

/// Le `Message-ID` que l'application aurait écrit pour l'email `uid` d'« Envoyés ».
fn sent_id(uid: u32) -> String {
    format!("<0190a8f0-0000-7000-8000-{uid:012}@example.net>")
}

/// `12`, `1:200`, `13:*` (qui désigne toujours au moins le dernier email) ou une liste (`11:12,14`).
fn selected(mailbox: &Mailbox, set: &str) -> Vec<u32> {
    let last = mailbox.uids.last().copied().unwrap_or(0);
    let number = |n: &str| if n == "*" { last } else { n.parse().unwrap_or(0) };
    let ranges = set.split(',').map(|part| {
        let (a, b) = part.split_once(':').unwrap_or((part, part));
        (number(a).min(number(b)), number(a).max(number(b)))
    });
    let found: BTreeSet<u32> = ranges.flat_map(|(a, b)| mailbox.uids.range(a..=b).copied()).collect();
    found.into_iter().collect()
}

/// Réponse à une commande `UID …` : les lignes, et « tout a été rendu » (sinon la réponse finale est `NO`).
fn answer(mailbox: &Mailbox, command: &str) -> (String, bool) {
    let mut words = command.split(' ').skip(2);
    let (verb, what) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
    if verb == "SEARCH" && what == "HEADER" {
        let id = command.rsplit('"').nth(1).unwrap_or_default();
        let found = mailbox.uids.iter().filter(|uid| id == sent_id(**uid)).map(|uid| format!(" {uid}"));
        // La fin d'une autre commande ne vaut pas réponse à celle-ci.
        let lines = format!("Z0 OK autre commande\r\n* SEARCH{}\r\n", found.collect::<String>());
        return (lines, mailbox.refused_search.is_none());
    }
    if verb == "SEARCH" {
        let set = if what == "UID" { words.next().unwrap_or_default() } else { "1:*" };
        let found: String = selected(mailbox, set).iter().map(|uid| format!(" {uid}")).collect();
        let refused = mailbox.refused_search.is_some() && set.ends_with(mailbox.refused_range);
        return (format!("* SEARCH{}\r\n", if mailbox.broken_search || refused { "" } else { &found }), !refused);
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
        if !size && mailbox.lying.contains(&uid) {
            let huge = limits::MAX_RAW_EMAIL_BYTES + 2 * limits::IMAP_RESPONSE_SLACK_BYTES;
            lines.push_str(&format!("* {n} FETCH (UID {uid} BODY[] {{{huge}}}\r\n{})\r\n", "x".repeat(huge)));
            continue;
        }
        lines.push_str(&if size {
            format!("* {n} FETCH (UID {uid} RFC822.SIZE {})\r\n", mailbox.announced.get(&uid).unwrap_or(&raw.len()))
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
        if mailbox.lock().is_ok_and(|m| m.cut.is_some_and(|uid| command.contains(&format!("{uid} BODY.PEEK[]")))) {
            return;
        }
        let tag = command.split(' ').next().unwrap_or_default().to_owned();
        if command.ends_with(" IDLE") {
            let idle = mailbox.lock().map(|m| m.idle).unwrap_or_default();
            if matches!(idle, Idle::Cut) {
                return;
            }
            if !matches!(idle, Idle::Chatty) {
                let _ = stream.get_mut().write_all(format!("{tag} BAD commande inconnue\r\n").as_bytes()).await;
                continue;
            }
            let _ = stream.get_mut().write_all(b"+ attente\r\n").await;
            let mut done = String::new();
            while tokio::time::timeout(Duration::from_millis(20), stream.read_line(&mut done)).await.is_err() {
                let _ = stream.get_mut().write_all(b"* OK Still here\r\n").await;
            }
            let _ = stream.get_mut().write_all(format!("{tag} OK fini\r\n").as_bytes()).await;
            continue;
        }
        let (data, complete) = match command.split(' ').nth(1) {
            Some("CAPABILITY") => {
                let absent = mailbox.lock().is_ok_and(|m| matches!(m.idle, Idle::Absent));
                let moves = if mailbox.lock().is_ok_and(|m| m.moves) { " MOVE" } else { "" };
                (format!("* CAPABILITY IMAP4rev1{}{moves}\r\n", if absent { "" } else { " IDLE" }), true)
            }
            Some("LOGIN") => {
                if let Ok(mut m) = mailbox.lock() {
                    m.logins += 1;
                }
                (String::new(), !mailbox.lock().is_ok_and(|m| m.refused_login))
            }
            Some("LIST") => match mailbox.lock().map(|m| m.list).unwrap_or_default() {
                "" => return,
                list => (list.to_owned(), true),
            },
            Some("APPEND") => {
                let answer = mailbox.lock().map(|mut m| {
                    m.appends += 1;
                    m.append
                });
                let _ =
                    stream.get_mut().write_all(format!("{tag} {}\r\n", answer.unwrap_or_default()).as_bytes()).await;
                continue;
            }
            Some("SELECT" | "EXAMINE") if mailbox.lock().is_ok_and(|m| m.refused_folder) => (String::new(), false),
            Some("SELECT" | "EXAMINE") => ("* 1 EXISTS\r\n* OK [UIDVALIDITY 7] ok\r\n".to_owned(), true),
            Some("CREATE" | "SUBSCRIBE") => {
                let bare = command.split_once(' ').map(|(_, bare)| bare).unwrap_or_default();
                let accepted = mailbox.lock().is_ok_and(|mut m| {
                    m.changes.push(bare.to_owned());
                    let refused = !m.refused_create.is_empty() && bare == format!("CREATE {}", m.refused_create);
                    !(refused || (m.refused_create == "Archive\"" && bare.starts_with("CREATE")))
                });
                (String::new(), accepted)
            }
            Some("UID") if command.split(' ').nth(2) == Some("MOVE") => {
                let bare = command.split_once(' ').map(|(_, bare)| bare).unwrap_or_default();
                let accepted = mailbox.lock().is_ok_and(|mut m| {
                    m.changes.push(bare.to_owned());
                    !m.refused_move
                });
                (String::new(), accepted)
            }
            Some("UID") => mailbox
                .lock()
                .map(|mut m| {
                    if let Some((_, query)) = command.split_once(" UID SEARCH ") {
                        m.searched.push(query.to_owned());
                    }
                    let answered = answer(&m, command);
                    if let Some(uid) = m.deleted_after_listing.take() {
                        m.uids.remove(&uid);
                    }
                    answered
                })
                .unwrap_or_default(),
            _ => (String::new(), true),
        };
        let refused = mailbox.lock().ok().and_then(|m| m.refused_search).filter(|_| !complete);
        let done = if let Some(refused) = refused {
            refused
        } else if complete {
            "OK fait"
        } else {
            "NO [SERVERBUG] certains messages n'ont pas pu etre lus"
        };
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
        junk_folder: Some("Junk".into()),
        sent_folder: (!mailbox.unset).then(|| "Sent".into()),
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
    Ok(Fetched::Message { uid: ImapUid::new(uid).ok_or("nul")?, raw: raw(uid).into_bytes() })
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
        assert_eq!(source.fetch(MailFolder::Inbox, after(10)?).await.err(), Some(SourceError::Unreadable), "{test}");
    }
    Ok(())
}

/// Décrit mais jamais rendu, l'email bloque aussi ; rendu sans avoir été décrit, il est lu normalement.
#[tokio::test]
async fn ac_p1_t1_email_without_content_or_size() -> R<()> {
    let (mut source, _server) = serve("no-body", mailbox([11, 12, 13], &[], &[12])).await?;
    assert_eq!(source.fetch(MailFolder::Inbox, after(10)?).await?.items(), [message(11)?]);
    assert_eq!(source.fetch(MailFolder::Inbox, after(11)?).await.err(), Some(SourceError::Unreadable));
    let (mut source, _server) = serve("no-size", mailbox([12, 13], &[12], &[])).await?;
    assert_eq!(source.fetch(MailFolder::Inbox, after(10)?).await?.items(), [message(12)?, message(13)?]);
    Ok(())
}

/// Une recherche en panne ne fait pas croire que la boîte est vide.
#[tokio::test]
async fn ac_p1_t1_search_that_contradicts_the_listing_is_an_error() -> R<()> {
    let broken = Mailbox { broken_search: true, ..mailbox([11], &[], &[]) };
    let (mut source, _server) = serve("search", broken).await?;
    assert_eq!(source.fetch(MailFolder::Inbox, after(10)?).await.err(), Some(SourceError::Protocol));
    // Un email supprimé entre les deux réponses n'est pas une panne.
    let deleted = Mailbox { deleted_after_listing: Some(12), ..mailbox([11, 12, 13], &[], &[]) };
    let (mut source, _server) = serve("deleted", deleted).await?;
    assert_eq!(source.fetch(MailFolder::Inbox, after(10)?).await?.items(), [message(11)?, message(13)?]);
    Ok(())
}

/// Un email jamais rendu ne bloque pas la boîte pour toujours : après l'attente, il est dépassé et signalé, à condition
/// qu'un email plus récent soit rendu. Sinon tout le serveur est en panne, et la relève continue d'attendre.
#[tokio::test]
async fn ac_p1_t1_unreadable_email_is_passed_and_reported() -> R<()> {
    let unreadable = |uid| Ok::<_, Box<dyn Error>>(Fetched::Unreadable { uid: ImapUid::new(uid).ok_or("nul")? });
    let (source, server) = serve("passed", mailbox([12, 13, 14, 15], &[12, 13], &[12, 13, 15])).await?;
    let mut source = source.with_patience(Duration::from_millis(300));
    assert_eq!(source.fetch(MailFolder::Inbox, after(11)?).await.err(), Some(SourceError::Unreadable));
    tokio::time::sleep(Duration::from_millis(350)).await;
    // 12 et 13 ont attendu ensemble ; 15, dernier de la boîte, commence son attente.
    let batch = source.fetch(MailFolder::Inbox, after(11)?).await?;
    assert_eq!(batch.items(), [unreadable(12)?, unreadable(13)?, message(14)?]);
    for _ in 0..2 {
        assert!(source.fetch(MailFolder::Inbox, after(14)?).await.is_err());
        tokio::time::sleep(Duration::from_millis(350)).await;
    }
    server.lock().map_err(|_| "verrou")?.uids.insert(16);
    assert_eq!(source.fetch(MailFolder::Inbox, after(14)?).await?.items(), [unreadable(15)?, message(16)?]);
    Ok(())
}

/// Un lot entier d'emails non rendus ne bloque pas non plus la boîte : l'email lisible qui les suit suffit, même au-delà
/// du lot, et même s'il faut encore attendre pour l'un de ceux qui les séparent.
#[tokio::test]
async fn ac_p1_t1_unreadable_run_longer_than_a_batch_is_passed() -> R<()> {
    let batch = u32::try_from(limits::INGEST_BATCH_MAX_MESSAGES)?;
    let hidden: Vec<u32> = (1..=batch + 5).collect();
    let (source, _server) = serve("run", mailbox(1..=batch + 6, &hidden, &hidden)).await?;
    let mut source = source.with_patience(Duration::from_millis(300));
    assert_eq!(source.fetch(MailFolder::Inbox, None).await.err(), Some(SourceError::Unreadable));
    tokio::time::sleep(Duration::from_millis(350)).await;
    let first = source.fetch(MailFolder::Inbox, None).await?;
    let uids: Vec<u32> = first.items().iter().map(|item| item.uid().get()).collect();
    assert_eq!(uids, (1..=batch).collect::<Vec<_>>());
    assert!(first.items().iter().all(|item| matches!(item, Fetched::Unreadable { .. })));
    let second = source.fetch(MailFolder::Inbox, after(batch)?).await?;
    assert_eq!((second.items().len(), second.items().last()), (6, Some(&message(batch + 6)?)));

    // Contenu refusé, taille connue : l'attente du second ne commence qu'à sa première lecture.
    let (source, _server) = serve("run-body", mailbox([1, 2, 3], &[], &[1, 2])).await?;
    let mut source = source.with_patience(Duration::from_millis(300));
    assert_eq!(source.fetch(MailFolder::Inbox, None).await.err(), Some(SourceError::Unreadable));
    tokio::time::sleep(Duration::from_millis(350)).await;
    let passed = Fetched::Unreadable { uid: ImapUid::new(1).ok_or("nul")? };
    assert_eq!(source.fetch(MailFolder::Inbox, None).await?.items(), [passed]);
    Ok(())
}

/// Un email non rendu, puis un email qui déclenche la garde de taille : le second prouve que le serveur rend les emails.
#[tokio::test]
async fn ac_p1_t1_unreadable_email_before_a_lying_one_is_passed() -> R<()> {
    let lying = Mailbox { lying: BTreeSet::from([13]), ..mailbox([12, 13, 14], &[12], &[12]) };
    let (source, _server) = serve("lying", lying).await?;
    let mut source = source.with_patience(Duration::ZERO);
    let batch = source.fetch(MailFolder::Inbox, after(11)?).await?;
    let [Fetched::Unreadable { uid: first }, Fetched::TooLarge { uid: second, .. }] = batch.items() else {
        return Err(format!("{} emails", batch.items().len()).into());
    };
    assert_eq!((first.get(), second.get()), (12, 13));
    assert_eq!(source.fetch(MailFolder::Inbox, after(13)?).await?.items(), [message(14)?]);
    Ok(())
}

/// Au-delà de l'attente, sans aucun email rendu après lui, le dossier est bloqué : une erreur distincte.
#[tokio::test]
async fn ac_p1_t1_folder_blocked_beyond_the_wait_is_distinct() -> R<()> {
    let (source, _server) = serve("blocked", mailbox([12, 13], &[12, 13], &[12, 13])).await?;
    let mut source = source.with_patience(Duration::from_millis(300));
    assert_eq!(source.fetch(MailFolder::Inbox, after(11)?).await.err(), Some(SourceError::Unreadable));
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert_eq!(source.fetch(MailFolder::Inbox, after(11)?).await.err(), Some(SourceError::Blocked));
    Ok(())
}

/// La taille annoncée décide seule : au maximum, l'email est lu ; au-delà, il est « trop gros » sans être lu. Un email
/// trop gros ne prouve pas que le serveur rend les emails : la taille ne demande que l'index.
#[tokio::test]
async fn ac_p1_t1_announced_size_decides_at_the_limit() -> R<()> {
    let max = limits::MAX_RAW_EMAIL_BYTES;
    let sizes = Mailbox { announced: BTreeMap::from([(11, max), (12, max + 1)]), ..mailbox([11, 12], &[], &[]) };
    let (mut source, _server) = serve("sizes", sizes).await?;
    let large = Fetched::TooLarge { uid: ImapUid::new(12).ok_or("nul")?, size: u64::try_from(max + 1)? };
    assert_eq!(source.fetch(MailFolder::Inbox, after(10)?).await?.items(), [message(11)?, large.clone()]);
    assert_eq!(source.fetch(MailFolder::Inbox, after(11)?).await?.items(), [large]);
    let stuck = Mailbox { announced: BTreeMap::from([(12, max + 1)]), ..mailbox([11, 12], &[11], &[11]) };
    let (source, _server) = serve("sizes-stuck", stuck).await?;
    let mut source = source.with_patience(Duration::ZERO);
    assert_eq!(source.fetch(MailFolder::Inbox, after(10)?).await.err(), Some(SourceError::Blocked));
    Ok(())
}

/// Une connexion coupée est une panne, pas un email trop gros.
#[tokio::test]
async fn ac_p1_t1_lost_connection_is_not_a_large_email() -> R<()> {
    let cut = Mailbox { cut: Some(11), ..mailbox([11, 12], &[], &[]) };
    let (mut source, _server) = serve("cut", cut).await?;
    assert_eq!(source.fetch(MailFolder::Inbox, after(10)?).await.err(), Some(SourceError::Unavailable));
    Ok(())
}

/// L'attente d'un email survit à la relève de l'autre dossier, mais pas à une relève où il n'est plus dans la liste.
#[tokio::test]
async fn ac_p1_t1_unreadable_wait_kept_per_folder() -> R<()> {
    let (source, _server) = serve("folders", mailbox([12, 13], &[12], &[12])).await?;
    let mut source = source.with_patience(Duration::from_millis(500));
    for folder in [MailFolder::Inbox, MailFolder::Junk] {
        assert_eq!(source.fetch(folder, after(11)?).await.err(), Some(SourceError::Unreadable));
        tokio::time::sleep(Duration::from_millis(550)).await;
    }
    assert_eq!(source.fetch(MailFolder::Inbox, after(11)?).await?.items().len(), 2);
    assert_eq!(source.fetch(MailFolder::Inbox, after(12)?).await?.items(), [message(13)?]);
    assert_eq!(source.fetch(MailFolder::Inbox, after(11)?).await.err(), Some(SourceError::Unreadable));
    Ok(())
}

/// L'attente est propre à une numérotation : un email rendu entre-temps, ou un autre numéro, ne compte pas.
#[tokio::test]
async fn ac_p1_t1_unreadable_wait_restarts_after_a_recovery() -> R<()> {
    let (source, server) = serve("restarts", mailbox([12, 13], &[], &[12])).await?;
    let mut source = source.with_patience(Duration::from_millis(500));
    assert_eq!(source.fetch(MailFolder::Inbox, after(11)?).await.err(), Some(SourceError::Unreadable));
    tokio::time::sleep(Duration::from_millis(550)).await;
    *server.lock().map_err(|_| "verrou")? = mailbox([12, 13, 14], &[], &[13]);
    assert_eq!(source.fetch(MailFolder::Inbox, after(11)?).await?.items(), [message(12)?]);
    assert_eq!(source.fetch(MailFolder::Inbox, after(12)?).await.err(), Some(SourceError::Unreadable));
    Ok(())
}

/// Le rapprochement quotidien voit aussi l'email que le serveur trouve sans le rendre : sans lui, l'email dépassé
/// disparaîtrait sans trace.
#[tokio::test]
async fn ac_p2_t10_undescribed_email_stays_in_the_listing() -> R<()> {
    let (mut source, _server) = serve("listing", mailbox([11, 12, 13], &[12], &[12])).await?;
    let since = domain::Timestamp::from_unix_micros(1_796_205_600_000_000)?;
    let listing = source.list_since(MailFolder::Inbox, since).await?;
    let found: Vec<_> = listing.emails.iter().map(|(uid, id, _)| (uid.get(), id.as_deref())).collect();
    assert_eq!(found, [(11, Some("11@example.net")), (12, None), (13, Some("13@example.net"))]);
    Ok(())
}

/// Audit du 22 déc. 2026 (E8) : une recherche que le serveur refuse n'est jamais « absent d'Envoyés » : le contrôle est
/// impossible, il n'est pas compté. Une recherche menée au bout dit trouvé ou absent, sur la même connexion.
#[tokio::test]
async fn ac_p1_t9c_refused_search_is_never_absent() -> R<()> {
    let id = |uid: u32| SentMessageId::parse(&sent_id(uid));
    let (mut source, server) = serve("sent-search", mailbox([11, 12], &[], &[])).await?;
    assert_eq!(source.has_message_id(&id(12)?).await, Ok(true));
    assert_eq!(source.has_message_id(&id(99)?).await, Ok(false));
    for refused in ["NO [UNAVAILABLE] trop occupe", "BAD recherche impossible"] {
        server.lock().map_err(|_| "verrou")?.refused_search = Some(refused);
        assert_eq!(source.has_message_id(&id(99)?).await, Err(SourceError::Protocol), "{refused}");
    }
    server.lock().map_err(|_| "verrou")?.refused_search = None;
    assert_eq!(source.has_message_id(&id(99)?).await, Ok(false));
    Ok(())
}

/// Même cause (audit du 22 déc. 2026, E8) : une recherche refusée n'est pas « rien de neuf ». La relève échoue et
/// l'email suivant est relevé au passage d'après, que ce soit la recherche de la fenêtre ou celle du prochain email.
#[tokio::test]
async fn ac_p1_t1_refused_search_is_not_an_empty_folder() -> R<()> {
    for range in ["", ":*"] {
        for refused in ["NO [UNAVAILABLE] trop occupe", "BAD recherche impossible"] {
            // Loin après 11, le prochain email est hors de la première fenêtre : il faut les deux recherches pour le voir.
            let far = Mailbox { refused_search: Some(refused), refused_range: range, ..mailbox([11, 5_000], &[], &[]) };
            let (mut source, server) = serve("refused-fetch", far).await?;
            let got = source.fetch(MailFolder::Inbox, after(11)?).await;
            assert_eq!(got.err(), Some(SourceError::Protocol), "« {range} » {refused}");
            server.lock().map_err(|_| "verrou")?.refused_search = None;
            assert_eq!(source.fetch(MailFolder::Inbox, after(11)?).await?.items(), [message(5_000)?]);
        }
    }
    Ok(())
}

/// Le rapprochement quotidien non plus : une recherche refusée n'est pas une période sans email.
#[tokio::test]
async fn ac_p2_t10_refused_search_is_not_an_empty_listing() -> R<()> {
    let since = domain::Timestamp::from_unix_micros(1_796_205_600_000_000)?;
    for refused in ["NO [UNAVAILABLE] trop occupe", "BAD recherche impossible"] {
        let stuck = Mailbox { refused_search: Some(refused), ..mailbox([11], &[], &[]) };
        let (mut source, server) = serve("refused-listing", stuck).await?;
        assert_eq!(source.list_since(MailFolder::Inbox, since).await.err(), Some(SourceError::Protocol), "{refused}");
        server.lock().map_err(|_| "verrou")?.refused_search = None;
        assert_eq!(source.list_since(MailFolder::Inbox, since).await?.emails.len(), 1);
    }
    Ok(())
}

/// Audit du 22 déc. 2026 (07, E12, E14) : un serveur sans IDLE, ou qui parle sans arrêt sans rien de neuf, n'est pas une
/// relève en échec (elle attendrait jusqu'à 5 minutes) : l'attente dure ce qui était prévu, puis la relève continue.
#[tokio::test]
async fn ac_p1_t1_idle_falls_back_to_polling() -> R<()> {
    let wait = Duration::from_secs(1);
    // Un refus coûte sa connexion, une fois : ensuite, plus d'IDLE ni de nouvelle identification.
    for (test, idle, logins) in
        [("idle-absent", Idle::Absent, 1), ("idle-refused", Idle::Refused, 2), ("idle-chatty", Idle::Chatty, 1)]
    {
        let (source, server) = serve(test, Mailbox { idle, ..mailbox([11], &[], &[]) }).await?;
        let mut source = source.with_idle_wait(wait);
        for _ in 0..3 {
            let started = std::time::Instant::now();
            let waited = tokio::time::timeout(Duration::from_secs(20), source.wait_for_new(MailFolder::Inbox)).await;
            assert_eq!(waited.map_err(|_| test)?, Ok(()), "{test}");
            assert!(started.elapsed() >= wait, "{test} : pas de relève en boucle serrée");
            assert!(started.elapsed() < wait * 5 / 2, "{test} : une fois et demie l'attente au plus");
        }
        assert_eq!(source.fetch(MailFolder::Inbox, after(10)?).await?.items(), [message(11)?], "{test}");
        assert_eq!(server.lock().map_err(|_| "verrou")?.logins, logins, "{test}");
    }
    Ok(())
}

/// Relecture : une connexion coupée pendant la demande d'IDLE est une panne, pas un serveur sans IDLE : l'attente croissante
/// de la relève continue.
#[tokio::test]
async fn ac_p1_t1_connection_cut_at_idle_is_a_failure() -> R<()> {
    let (source, _server) = serve("idle-cut", Mailbox { idle: Idle::Cut, ..mailbox([11], &[], &[]) }).await?;
    let mut source = source.with_idle_wait(Duration::from_secs(1));
    assert_eq!(source.wait_for_new(MailFolder::Inbox).await, Err(SourceError::Unavailable));
    Ok(())
}

/// P1-T9b3 : un dépôt que le serveur refuse (boîte pleine) n'accuse pas le dossier ; une recherche en panne ne fait pas
/// déposer une copie de plus.
#[tokio::test]
async fn ac_p1_t9b_refused_deposit_or_search_adds_nothing() -> R<()> {
    let id = SentMessageId::parse(&sent_id(12))?;
    let full = Mailbox { append: "NO [OVERQUOTA] boite pleine", ..mailbox([11], &[], &[]) };
    let (mut source, server) = serve("append-full", full).await?;
    assert_eq!(source.deposit_sent(&id, b"Salam").await, Err(SourceError::Protocol));
    assert_eq!(server.lock().map_err(|_| "verrou")?.appends, 1);
    for (test, refused) in [("append-no", "NO [SERVERBUG] panne"), ("append-bad", "BAD commande inconnue")] {
        let broken = Mailbox { refused_search: Some(refused), ..mailbox([11], &[], &[]) };
        let (mut source, server) = serve(test, broken).await?;
        assert!(source.deposit_sent(&id, b"Salam").await.is_err(), "{refused}");
        assert_eq!(server.lock().map_err(|_| "verrou")?.appends, 0, "{refused}");
    }
    let (mut source, server) = serve("append-big", mailbox([11], &[], &[])).await?;
    let big = vec![b'x'; limits::MAX_RAW_EMAIL_BYTES + 1];
    assert_eq!(source.deposit_sent(&id, &big).await, Err(SourceError::TooLarge));
    assert_eq!(server.lock().map_err(|_| "verrou")?.logins, 0, "refusé avant toute connexion");
    let largest = vec![b'x'; limits::MAX_RAW_EMAIL_BYTES];
    let full = Mailbox { append: "NO [OVERQUOTA] boite pleine", ..mailbox([11], &[], &[]) };
    let (mut source, server) = serve("append-largest", full).await?;
    assert_eq!(source.deposit_sent(&id, &largest).await, Err(SourceError::Protocol));
    assert_eq!(server.lock().map_err(|_| "verrou")?.appends, 1, "la taille maximale est encore déposée");
    Ok(())
}

/// P1-T9b3 : dossier non réglé. Aucun dossier `\Sent` annoncé : `FolderMissing`, rien n'est deviné d'après un nom ;
/// connexion coupée pendant la liste : une panne, pas un dossier introuvable.
#[tokio::test]
async fn ac_p1_t9b_unset_folder_is_never_guessed() -> R<()> {
    let id = SentMessageId::parse(&sent_id(12))?;
    let plain = "* LIST () \"/\" INBOX\r\n* LIST (\\Drafts) \"/\" Brouillons\r\n* LIST () \"/\" Sent\r\n";
    for (test, list, error) in
        [("list-none", plain, SourceError::FolderMissing), ("list-cut", "", SourceError::Unavailable)]
    {
        let (mut source, server) = serve(test, Mailbox { unset: true, list, ..mailbox([11], &[], &[]) }).await?;
        assert_eq!(source.deposit_sent(&id, b"Salam").await, Err(error), "{test}");
        assert_eq!(server.lock().map_err(|_| "verrou")?.appends, 0, "{test}");
    }
    Ok(())
}

/// P1-T9b3 : dossier réglé que le serveur refuse d'ouvrir. Il le liste : refus passager, pas un dossier introuvable. Il ne
/// le liste pas, ou comme un simple nœud : introuvable.
#[tokio::test]
async fn ac_p1_t9b_refused_folder_is_missing_only_if_unlisted() -> R<()> {
    let id = SentMessageId::parse(&sent_id(12))?;
    for (test, list, error) in [
        ("no-listed", "* LIST () \"/\" INBOX\r\n* LIST () \"/\" Sent\r\n", SourceError::Protocol),
        ("no-unlisted", "* LIST () \"/\" INBOX\r\n", SourceError::FolderMissing),
        ("no-select", "* LIST () \"/\" INBOX\r\n* LIST (\\Noselect) \"/\" Sent\r\n", SourceError::FolderMissing),
        ("no-cut", "", SourceError::Unavailable),
    ] {
        let refused = Mailbox { refused_folder: true, list, ..mailbox([11], &[], &[]) };
        let (mut source, server) = serve(test, refused).await?;
        assert_eq!(source.deposit_sent(&id, b"Salam").await, Err(error), "{test}");
        assert_eq!(server.lock().map_err(|_| "verrou")?.appends, 0, "{test}");
    }
    Ok(())
}

// ---- P2-T16 : rangement des vieux emails (EMAIL §4.8) ----

const INBOX_ONLY: &str = "* LIST () \".\" INBOX\r\n";

fn tidy(uids: &[u32], list: &'static str) -> Mailbox {
    Mailbox { moves: true, list, ..mailbox(uids.iter().copied(), &[], &[]) }
}

fn numbered(uids: &[u32]) -> R<(UidValidity, Vec<ImapUid>)> {
    Ok((UidValidity::new(7).ok_or("nulle")?, uids.iter().copied().filter_map(ImapUid::new).collect()))
}

/// Les commandes qui changent la boîte, depuis le dernier appel.
fn changes(server: &Shared) -> R<Vec<String>> {
    Ok(std::mem::take(&mut server.lock().map_err(|_| "verrou")?.changes))
}

/// La recherche demande la veille du jour limite : jamais un email trop jeune, quel que soit le fuseau du serveur.
#[tokio::test]
async fn ac_p2_t16_search_keeps_a_day_of_margin() -> R<()> {
    let (mut source, server) = serve("archive-search", tidy(&[4, 9], INBOX_ONLY)).await?;
    // 2 décembre 2026, 10 h UTC.
    let before = domain::Timestamp::from_unix_micros(1_796_205_600_000_000)?;
    assert_eq!(source.arrived_before(before).await?, numbered(&[4, 9])?);
    let asked = server.lock().map_err(|_| "verrou")?.searched.clone();
    assert_eq!(asked, ["BEFORE 1-Dec-2026"]);
    assert_eq!(changes(&server)?, [""; 0]);
    server.lock().map_err(|_| "verrou")?.refused_search = Some("NO panne");
    assert_eq!(
        source.arrived_before(before).await,
        Err(SourceError::Protocol),
        "une panne n'est pas « rien de vieux »"
    );
    Ok(())
}

/// Le dossier annoncé d'abord, sinon un dossier « Archive » à sa place habituelle ; un dossier rangé ailleurs, ou qui ne
/// peut rien contenir, n'est jamais pris. Une seule commande déplace, aucune ne supprime.
#[tokio::test]
async fn ac_p2_t16_archive_folder_is_found() -> R<()> {
    for (test, list, folder) in [
        ("announced", "* LIST () \".\" Archives\r\n* LIST (\\Archive) \".\" Vieux\r\n", "Vieux"),
        (
            "plain",
            "* LIST () \".\" INBOX\r\n* LIST () \".\" Projet.Archive\r\n* LIST () \".\" archives\r\n",
            "archives",
        ),
        ("below", "* LIST () \"/\" INBOX\r\n* LIST () \"/\" INBOX/Archive\r\n", "INBOX/Archive"),
        ("closed", "* LIST (\\Noselect \\Archive) \".\" Tout\r\n* LIST () \".\" Archive\r\n", "Archive"),
        ("node", "* LIST (\\Noselect) \".\" Archive\r\n* LIST () \".\" INBOX.Archive\r\n", "INBOX.Archive"),
        ("flat", "* LIST (\\Archive) NIL Vieux\r\n", "Vieux"),
        ("inside", "* LIST (\\Archive) \".\" INBOX.Vieux\r\n", "INBOX.Vieux"),
        ("shared", "* LIST (\\Archive) \"/\" Partage/autre/Archive\r\n* LIST () \"/\" Archive\r\n", "Archive"),
    ] {
        let (mut source, server) = serve(&format!("archive-{test}"), tidy(&[4, 5, 9], list)).await?;
        let (validity, uids) = numbered(&[4, 9])?;
        source.archive(validity, &uids).await?;
        assert_eq!(changes(&server)?, [format!("UID MOVE 4,9 \"{folder}\"")], "{test}");
    }
    Ok(())
}

/// Sans dossier d'archives, il est créé une fois, là où le serveur l'accepte ; s'il refuse partout, rien ne bouge.
#[tokio::test]
async fn ac_p2_t16_archive_folder_is_created_once() -> R<()> {
    let (validity, uids) = numbered(&[4])?;
    let (mut source, server) = serve("archive-create", tidy(&[4, 5], INBOX_ONLY)).await?;
    source.archive(validity, &uids).await?;
    source.archive(validity, &numbered(&[5])?.1).await?;
    let expected = ["CREATE \"Archive\"", "SUBSCRIBE \"Archive\"", "UID MOVE 4 \"Archive\"", "UID MOVE 5 \"Archive\""];
    assert_eq!(changes(&server)?, expected);

    let refused = Mailbox { refused_create: "\"Archive\"", ..tidy(&[4], "* LIST () \"/\" INBOX\r\n") };
    let (mut source, server) = serve("archive-below", refused).await?;
    source.archive(validity, &uids).await?;
    let expected = [
        "CREATE \"Archive\"",
        "CREATE \"INBOX/Archive\"",
        "SUBSCRIBE \"INBOX/Archive\"",
        "UID MOVE 4 \"INBOX/Archive\"",
    ];
    assert_eq!(changes(&server)?, expected);

    let refused = Mailbox { refused_create: "Archive\"", ..tidy(&[4], INBOX_ONLY) };
    let (mut source, server) = serve("archive-refused", refused).await?;
    assert_eq!(source.archive(validity, &uids).await, Err(SourceError::FolderMissing));
    assert_eq!(changes(&server)?, ["CREATE \"Archive\"", "CREATE \"INBOX.Archive\""]);
    Ok(())
}

/// Serveur sans `MOVE`, dossier renuméroté, déplacement refusé : une erreur nommée, et jamais une copie suivie d'une suppression.
#[tokio::test]
async fn ac_p2_t16_nothing_moves_when_unsure() -> R<()> {
    let (seven, uids) = numbered(&[4])?;
    let old = Mailbox { moves: false, ..tidy(&[4], INBOX_ONLY) };
    let (mut source, server) = serve("archive-old", old).await?;
    assert_eq!(source.archive(seven, &uids).await, Err(SourceError::MoveUnsupported));
    assert_eq!(changes(&server)?, [""; 0]);

    let (mut source, server) = serve("archive-validity", tidy(&[4], "* LIST () \".\" Archive\r\n")).await?;
    let eight = UidValidity::new(8).ok_or("nulle")?;
    assert_eq!(source.archive(eight, &uids).await, Err(SourceError::UidValidityMismatch));
    assert_eq!(changes(&server)?, [""; 0]);

    let refused = Mailbox { refused_move: true, ..tidy(&[4], "* LIST () \".\" Archive\r\n") };
    let (mut source, server) = serve("archive-no", refused).await?;
    assert_eq!(source.archive(seven, &uids).await, Err(SourceError::MoveRefused));
    assert_eq!(changes(&server)?, ["UID MOVE 4 \"Archive\""]);
    // La connexion reste bonne : le lot suivant part, sans rien rouvrir.
    let logins = server.lock().map_err(|_| "verrou")?.logins;
    server.lock().map_err(|_| "verrou")?.refused_move = false;
    source.archive(seven, &uids).await?;
    assert_eq!(server.lock().map_err(|_| "verrou")?.logins, logins);
    Ok(())
}

/// P2-T38b : l'essai rend les dossiers qui s'ouvrent, avec ce que le serveur en dit, sans rien lire ; un mot de passe refusé,
/// une boîte fermée et une coupure restent distincts.
#[tokio::test]
async fn ac_p2_t38_reception_try_out_reads_the_folders() -> R<()> {
    let list = "* LIST () \"/\" INBOX\r\n* LIST (\\Noselect) \"/\" Archives\r\n* LIST (\\Junk) \"/\" Spam\r\n\
                * LIST (\\HasNoChildren \\Sent) \"/\" Envoyes\r\n";
    let folder = |name: &str, role| Folder { name: name.to_owned(), role };
    let (mut source, _) = serve("essai-ok", Mailbox { list, ..mailbox([11], &[], &[]) }).await?;
    let want =
        vec![folder("INBOX", None), folder("Spam", Some(FolderRole::Junk)), folder("Envoyes", Some(FolderRole::Sent))];
    assert_eq!(source.try_out().await, Ok(want));
    for (test, server, error) in [
        ("essai-mdp", Mailbox { refused_login: true, list, ..Mailbox::default() }, SourceError::AuthFailed),
        ("essai-ferme", Mailbox { refused_folder: true, list, ..Mailbox::default() }, SourceError::FolderMissing),
        ("essai-coupe", Mailbox::default(), SourceError::Unavailable),
    ] {
        let (mut source, _) = serve(test, server).await?;
        assert_eq!(source.try_out().await, Err(error), "{test}");
    }
    Ok(())
}

/// AC-ADMIN-5-1 : un dossier accentué ou arabe se lit ; un nom mal codé reste tel quel.
#[test]
fn ac_p2_t38_folder_names_are_readable() {
    for (name, shown) in [
        ("INBOX", "INBOX"),
        ("Envoy&AOk-s", "Envoyés"),
        ("&BicGRAZFBjEGMwZE-", "ا\u{644}\u{645}\u{631}\u{633}\u{644}"),
        ("&ZeVnLIqe-/&U,BTFw-", "日本語/台北"),
        ("A&-B &- C", "A&B & C"),
        ("&2D3eAA-", "😀"),
        ("&A+A-", "Ϡ"),
        ("Reste & seul", "Reste & seul"),
        ("&*-", "&*-"),
        ("&2D0-", "&2D0-"),
    ] {
        assert_eq!(mail::imap::readable(name), shown, "{name}");
    }
}
