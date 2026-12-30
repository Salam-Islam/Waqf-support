//! P1-T1b : `ImapIdleSource` sur un vrai serveur IMAP (Dovecot, `just mail-test` ; profil nextest `mail`). Le contrat
//! de `memory_source.rs` est rejoué tel quel, plus ce que seul un vrai serveur montre : TLS, mot de passe, reprise après
//! redémarrage, IDLE, email trop gros. Chaque test a sa propre boîte (nom d'utilisateur unique).

mod contract;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_imap::Session;
use contract::{Error, TestMailbox, TestResult, uids};
use domain::limits;
use domain::mailbox::{Fetched, ImapUid, MailCursor, MailFolder, SecretName, SentMessageId, SourceError, UidValidity};
use domain::ports::{Deposited, InboundMailSource, SentDeposit, SentLookup};
use futures_util::TryStreamExt;
use mail::imap::{system_tls, tls_with_roots};
use mail::{ImapIdleSource, ImapSettings, SecretRef};
use rustls::ClientConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

const PORT: u16 = 31993;
/// Mot de passe de test de `deploy/dev/compose.mail.yaml` (aucune valeur secrète).
const PASSWORD: &str = "aaaa-bbbb";

/// Autorité de test générée par `just mail-up`.
fn test_tls() -> Result<Arc<ClientConfig>, Error> {
    let ca = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/dev-mail/tls/ca.crt");
    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from_pem_file(ca)?)?;
    Ok(tls_with_roots(roots)?)
}

/// Le secret de la boîte, écrit comme en production (fichier `mailbox-…` en 0400).
fn secret(test: &str, value: &str) -> Result<SecretRef, Error> {
    use std::os::unix::fs::PermissionsExt;
    let dir: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR")).join("imap").join(test);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let file = dir.join("mailbox-test");
    std::fs::write(&file, value)?;
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o400))?;
    Ok(SecretRef::check(SecretName::parse("mailbox-test")?, &dir)?)
}

fn settings(user: &str) -> ImapSettings {
    ImapSettings {
        host: "localhost".into(),
        port: PORT,
        user: user.into(),
        junk_folder: Some("Junk".into()),
        sent_folder: Some("Sent".into()),
    }
}

/// La source à tester, et à côté une session « humaine » qui dépose les emails et lit les drapeaux.
struct Dovecot {
    source: ImapIdleSource,
    admin: Session<TlsStream<TcpStream>>,
    user: String,
}

fn folder_name(folder: MailFolder) -> &'static str {
    match folder {
        MailFolder::Inbox => "INBOX",
        MailFolder::Junk => "Junk",
    }
}

impl Dovecot {
    async fn open(test: &str) -> Result<Self, Error> {
        // Un nom unique par exécution : une boîte vide à chaque fois.
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_nanos();
        let user = format!("{test}-{stamp}");
        let source = ImapIdleSource::new(settings(&user), secret(test, PASSWORD)?, test_tls()?);
        let tcp = TcpStream::connect(("127.0.0.1", PORT)).await?;
        let tls = TlsConnector::from(test_tls()?).connect(ServerName::try_from("localhost")?, tcp).await?;
        let mut client = async_imap::Client::new(tls);
        client.read_response().await?;
        let admin = client.login(&user, PASSWORD).await.map_err(|(e, _)| e)?;
        Ok(Self { source, admin, user })
    }
}

impl TestMailbox for Dovecot {
    type Source = ImapIdleSource;
    fn source(&mut self) -> &mut ImapIdleSource {
        &mut self.source
    }
    async fn deposit(&mut self, folder: MailFolder, raw: Vec<u8>) -> Result<ImapUid, Error> {
        self.admin.append(folder_name(folder), None, None, raw).await?;
        self.admin.examine(folder_name(folder)).await?;
        let last = self.admin.uid_search("ALL").await?.into_iter().max().ok_or("dossier vide")?;
        Ok(ImapUid::new(last).ok_or("UID nul")?)
    }
    async fn seen(&mut self, folder: MailFolder, uid: ImapUid) -> Result<Option<bool>, Error> {
        self.admin.examine(folder_name(folder)).await?;
        let fetches: Vec<_> = self.admin.uid_fetch(uid.get().to_string(), "FLAGS").await?.try_collect().await?;
        Ok(fetches.first().map(|f| f.flags().any(|flag| flag == async_imap::types::Flag::Seen)))
    }
}

#[tokio::test]
async fn ac_p1_t1_imap_fetch_never_marks_seen() -> TestResult {
    contract::fetch_never_marks_seen(&mut Dovecot::open("never-seen").await?).await
}

#[tokio::test]
async fn ac_p1_t1_imap_resume_from_cursor() -> TestResult {
    contract::resume_from_cursor(&mut Dovecot::open("resume").await?).await
}

#[tokio::test]
async fn ac_p1_t1_junk_folder_ingested() -> TestResult {
    contract::junk_folder_fetched(&mut Dovecot::open("junk").await?).await
}

#[tokio::test]
async fn ac_p1_t1_imap_fetch_batch_bounded() -> TestResult {
    contract::fetch_batch_bounded_by_source(&mut Dovecot::open("bounded").await?).await
}

/// Audit du 7 déc. (S7) : un trou d'UID plus large que la fenêtre de relève (emails supprimés de la boîte) ne bloque
/// pas la relève. Sans email dans la fenêtre, une recherche (réponse compacte) trouve le suivant.
#[tokio::test]
async fn ac_p1_t1_imap_fetch_crosses_uid_gap() -> TestResult {
    let mut boxes = Dovecot::open("gap").await?;
    let deleted = limits::IMAP_UID_WINDOW + 2;
    for _ in 0..deleted {
        boxes.admin.append("INBOX", None, None, b"Subject: x\r\n\r\nx".to_vec()).await?;
    }
    boxes.admin.select("INBOX").await?;
    let stored = boxes.admin.uid_store(format!("1:{deleted}"), "+FLAGS.SILENT (\\Deleted)").await?;
    stored.try_collect::<Vec<_>>().await?;
    boxes.admin.expunge().await?.try_collect::<Vec<_>>().await?;
    let kept = boxes.deposit(MailFolder::Inbox, b"Subject: garde\r\n\r\nx".to_vec()).await?;
    assert_eq!(kept.get(), deleted + 1);
    assert_eq!(uids(boxes.source.fetch(MailFolder::Inbox, None).await?.items()), [kept.get()]);
    // Rien de neuf après le curseur : lot vide, pas d'erreur.
    let cursor = MailCursor {
        uid_validity: boxes.source.fetch(MailFolder::Inbox, None).await?.uid_validity(),
        last_uid: kept.get(),
    };
    assert!(boxes.source.fetch(MailFolder::Inbox, Some(cursor)).await?.items().is_empty());
    Ok(())
}

/// Redémarrage du service entre deux relèves : une nouvelle connexion reprend au curseur, sans perte ni doublon.
#[tokio::test]
async fn ac_p1_t1_resume_after_restart_no_loss() -> TestResult {
    let mut boxes = Dovecot::open("restart").await?;
    let first = boxes.deposit(MailFolder::Inbox, b"Subject: 1\r\n\r\nx".to_vec()).await?;
    let batch = boxes.source.fetch(MailFolder::Inbox, None).await?;
    boxes.source.mark_seen(MailFolder::Inbox, batch.uid_validity(), first).await?;
    let cursor = MailCursor { uid_validity: batch.uid_validity(), last_uid: first.get() };
    // Le service s'arrête ; un email arrive pendant l'arrêt ; une nouvelle source reprend au curseur enregistré.
    boxes.source = ImapIdleSource::new(settings(&boxes.user), secret("restart-2", PASSWORD)?, test_tls()?);
    let second = boxes.deposit(MailFolder::Inbox, b"Subject: 2\r\n\r\nx".to_vec()).await?;
    assert_eq!(uids(boxes.source.fetch(MailFolder::Inbox, Some(cursor)).await?.items()), [second.get()]);
    Ok(())
}

/// Email annoncé au-delà de 25 Mio : jamais chargé ; l'email suivant arrive normalement.
#[tokio::test]
async fn ac_p1_t1_imap_oversized_never_loaded() -> TestResult {
    let mut boxes = Dovecot::open("oversized").await?;
    let mut big = b"Subject: gros\r\n\r\n".to_vec();
    big.resize(limits::MAX_RAW_EMAIL_BYTES + 1, b'a');
    let size = u64::try_from(big.len())?;
    let over = boxes.deposit(MailFolder::Inbox, big).await?;
    let fine = boxes.deposit(MailFolder::Inbox, b"Subject: ok\r\n\r\nx".to_vec()).await?;
    let batch = boxes.source.fetch(MailFolder::Inbox, None).await?;
    let raw = b"Subject: ok\r\n\r\nx".to_vec();
    assert_eq!(batch.items(), [Fetched::TooLarge { uid: over, size }, Fetched::Message { uid: fine, raw }]);
    Ok(())
}

/// TLS vérifié et mot de passe exigé : mauvais mot de passe, autorité inconnue ou mauvais nom d'hôte, rien n'est relevé.
#[tokio::test]
async fn ac_p1_t1_imap_refuses_bad_password_or_certificate() -> TestResult {
    let mut wrong = ImapIdleSource::new(settings("intrus"), secret("bad-password", "zzzz")?, test_tls()?);
    assert_eq!(wrong.fetch(MailFolder::Inbox, None).await.err(), Some(SourceError::AuthFailed));
    // Autorités du système : l'autorité de test n'en fait pas partie, la connexion est refusée avant tout LOGIN.
    let untrusted = system_tls().or_else(|_| tls_with_roots(rustls::RootCertStore::empty()))?;
    let mut spoofed = ImapIdleSource::new(settings("intrus"), secret("bad-cert", PASSWORD)?, untrusted);
    assert_eq!(spoofed.fetch(MailFolder::Inbox, None).await.err(), Some(SourceError::Unavailable));
    // Bonne autorité, mauvais nom d'hôte : le certificat de test ne couvre que « localhost ».
    let by_ip = ImapSettings { host: "127.0.0.1".into(), ..settings("intrus") };
    let mut wrong_name = ImapIdleSource::new(by_ip, secret("bad-name", PASSWORD)?, test_tls()?);
    assert_eq!(wrong_name.fetch(MailFolder::Inbox, None).await.err(), Some(SourceError::Unavailable));
    Ok(())
}

/// IDLE rend la main dès qu'un email arrive, bien avant le repli en scrutation.
#[tokio::test]
async fn ac_p1_t1_imap_idle_wakes_on_new_mail() -> TestResult {
    let mut boxes = Dovecot::open("idle").await?;
    let started = Instant::now();
    let (waited, deposited) = tokio::join!(boxes.source.wait_for_new(MailFolder::Inbox), async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        boxes.admin.append("INBOX", None, None, b"Subject: idle\r\n\r\nx").await
    });
    waited?;
    deposited?;
    assert!(started.elapsed() < limits::IMAP_IDLE_TIMEOUT / 2, "{:?}", started.elapsed());
    Ok(())
}

/// `\Seen` refusé si l'UIDVALIDITY n'est plus celle de la relève.
#[tokio::test]
async fn ac_p1_t1_imap_seen_refused_on_validity_change() -> TestResult {
    let mut boxes = Dovecot::open("validity").await?;
    let uid = boxes.deposit(MailFolder::Inbox, b"Subject: v\r\n\r\nx".to_vec()).await?;
    let validity = boxes.source.fetch(MailFolder::Inbox, None).await?.uid_validity();
    let other = UidValidity::new(validity.get().wrapping_add(1).max(1)).ok_or("nulle")?;
    assert_eq!(boxes.source.mark_seen(MailFolder::Inbox, other, uid).await, Err(SourceError::UidValidityMismatch));
    assert_eq!(boxes.seen(MailFolder::Inbox, uid).await?, Some(false));
    Ok(())
}

// ---- P1-T9c : contrôle du dossier « Envoyés » (EMAIL §4.4, `sent_copy = server`) ----

fn sent_id(n: u8) -> Result<SentMessageId, Error> {
    Ok(SentMessageId::parse(&format!("<0190a8f0-0000-7000-8000-0000000000{n:02x}@reply.example.org>"))?)
}

/// Le `Message-ID` écrit par l'application est trouvé dans « Envoyés », un autre non, et la recherche ne change rien :
/// ni drapeau `\Seen`, ni dossier de réception touché.
#[tokio::test]
async fn ac_p1_t9c_sent_lookup_finds_only_the_written_message_id() -> TestResult {
    let mut boxes = Dovecot::open("sent-lookup").await?;
    boxes.admin.create("Sent").await?;
    let copy =
        b"Message-ID: <0190a8f0-0000-7000-8000-0000000000e1@reply.example.org>\r\nSubject: Re: test\r\n\r\nSalam";
    boxes.admin.append("Sent", None, None, copy).await?;
    // Un message d'identifiant voisin (même domaine, autre identifiant) et une citation dans un autre en-tête.
    let other = b"Message-ID: <0190a8f0-0000-7000-8000-0000000000e2@reply.example.org>\r\nReferences: <0190a8f0-0000-7000-8000-0000000000e3@reply.example.org>\r\n\r\nx";
    boxes.admin.append("Sent", None, None, other).await?;
    assert!(boxes.source.has_message_id(&sent_id(0xe1)?).await?);
    assert!(boxes.source.has_message_id(&sent_id(0xe2)?).await?);
    assert!(!boxes.source.has_message_id(&sent_id(0xe3)?).await?, "une citation dans References n'est pas une copie");
    assert!(!boxes.source.has_message_id(&sent_id(0xe4)?).await?);
    boxes.admin.examine("Sent").await?;
    let flags: Vec<_> = boxes.admin.fetch("1:*", "FLAGS").await?.try_collect().await?;
    assert!(flags.iter().all(|f| f.flags().all(|flag| flag != async_imap::types::Flag::Seen)));
    Ok(())
}

/// Pas de dossier réglé, ou dossier absent du serveur : `FolderMissing`, jamais « absent » (ce serait relancer à tort).
#[tokio::test]
async fn ac_p1_t9c_sent_lookup_missing_folder_is_an_error() -> TestResult {
    let boxes = Dovecot::open("sent-missing").await?;
    // Dovecot crée « Sent » à la demande : un dossier réglé mais inconnu du serveur s'appelle autrement.
    let absent = ImapSettings { sent_folder: Some("Dossier-inconnu".into()), ..settings(&boxes.user) };
    let mut source = ImapIdleSource::new(absent, secret("sent-absent", PASSWORD)?, test_tls()?);
    assert_eq!(source.has_message_id(&sent_id(0xe1)?).await, Err(SourceError::FolderMissing));
    let unset = ImapSettings { sent_folder: None, ..settings(&boxes.user) };
    let mut source = ImapIdleSource::new(unset, secret("sent-unset", PASSWORD)?, test_tls()?);
    assert_eq!(source.has_message_id(&sent_id(0xe1)?).await, Err(SourceError::FolderMissing));
    Ok(())
}

// ---- P1-T9b3 : dépôt de la copie d'une réponse dans « Envoyés » (EMAIL §4.4, `sent_copy = append`) ----

/// Une réponse, avec un corps d'au moins `len` octets.
fn reply_raw(n: u8, len: usize) -> Vec<u8> {
    let head =
        format!("Message-ID: <0190a8f0-0000-7000-8000-0000000000{n:02x}@reply.example.org>\r\nSubject: Re: test\r\n");
    let line = "Salam, c'est corrigé. {12}\r\n";
    format!("{head}Content-Type: text/plain; charset=utf-8\r\n\r\n{}", line.repeat(len / line.len() + 1)).into_bytes()
}

/// Les emails de « Sent » : leur contenu, et sont-ils marqués lus.
async fn sent_copies(boxes: &mut Dovecot) -> Result<Vec<(Vec<u8>, bool)>, Error> {
    boxes.admin.examine("Sent").await?;
    let found: Vec<_> = boxes.admin.fetch("1:*", "(FLAGS BODY.PEEK[])").await?.try_collect().await?;
    let seen = |f: &async_imap::types::Fetch| f.flags().any(|flag| flag == async_imap::types::Flag::Seen);
    Ok(found.iter().map(|f| (f.body().unwrap_or_default().to_vec(), seen(f))).collect())
}

/// Dossier réglé, ou trouvé par son attribut `\Sent` : la copie y est, à l'octet près et marquée lue ; la redéposer, par la
/// même connexion ou une autre, ne fait pas de doublon, et une autre réponse s'ajoute.
#[tokio::test]
async fn ac_p1_t9b_deposit_is_exact_seen_and_single() -> TestResult {
    for (test, folder) in [("copy-set", Some("Sent")), ("copy-special", None)] {
        let mut boxes = Dovecot::open(test).await?;
        boxes.source = ImapIdleSource::new(
            ImapSettings { sent_folder: folder.map(str::to_owned), ..settings(&boxes.user) },
            secret(test, PASSWORD)?,
            test_tls()?,
        );
        let (first, second) = (reply_raw(0xe1, 10), reply_raw(0xe2, 10));
        assert_eq!(boxes.source.deposit_sent(&sent_id(0xe1)?, &first).await?, Deposited::Added, "{test}");
        assert_eq!(boxes.source.deposit_sent(&sent_id(0xe1)?, &first).await?, Deposited::AlreadyThere, "{test}");
        assert_eq!(boxes.source.deposit_sent(&sent_id(0xe2)?, &second).await?, Deposited::Added, "{test}");
        let mut other = ImapIdleSource::new(settings(&boxes.user), secret(test, PASSWORD)?, test_tls()?);
        assert_eq!(other.deposit_sent(&sent_id(0xe2)?, &second).await?, Deposited::AlreadyThere, "{test}");
        assert_eq!(sent_copies(&mut boxes).await?, [(first, true), (second, true)], "{test}");
    }
    Ok(())
}

/// Le serveur a déjà rangé sa propre copie : rien n'est ajouté ni changé.
#[tokio::test]
async fn ac_p1_t9b_copy_made_by_the_server_is_kept_alone() -> TestResult {
    let mut boxes = Dovecot::open("copy-server").await?;
    boxes.admin.create("Sent").await?;
    let own = reply_raw(0xe1, 10);
    boxes.admin.append("Sent", None, None, &own).await?;
    assert_eq!(boxes.source.deposit_sent(&sent_id(0xe1)?, &reply_raw(0xe1, 50)).await?, Deposited::AlreadyThere);
    assert_eq!(sent_copies(&mut boxes).await?, [(own, false)]);
    Ok(())
}

/// Dossier réglé que le serveur ne connaît pas : `FolderMissing`, rien n'est créé.
#[tokio::test]
async fn ac_p1_t9b_unknown_folder_is_not_created() -> TestResult {
    let mut boxes = Dovecot::open("copy-unknown").await?;
    let unknown = ImapSettings { sent_folder: Some("Dossier-inconnu".into()), ..settings(&boxes.user) };
    let mut source = ImapIdleSource::new(unknown, secret("copy-unknown", PASSWORD)?, test_tls()?);
    let raw = reply_raw(0xe1, 10);
    assert_eq!(source.deposit_sent(&sent_id(0xe1)?, &raw).await, Err(SourceError::FolderMissing));
    let names: Vec<_> = boxes.admin.list(Some(""), Some("*")).await?.try_collect().await?;
    assert!(names.iter().all(|name| name.name() != "Dossier-inconnu"));
    Ok(())
}

/// L'accord du serveur se perd : un relais laisse passer le contenu, puis coupe la connexion à la première réponse qui
/// suit. La reprise trouve la copie : une seule.
#[tokio::test]
async fn ac_p1_t9b_answer_lost_after_the_content_gives_one_copy() -> TestResult {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    const CONTENT: usize = 300_000;
    let mut boxes = Dovecot::open("copy-lost").await?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let relay = tokio::spawn(async move {
        let (mut client, _) = listener.accept().await?;
        let mut server = TcpStream::connect(("127.0.0.1", PORT)).await?;
        let (mut up, mut down, mut sent) = (vec![0; 16_384], vec![0; 16_384], 0);
        loop {
            tokio::select! {
                read = client.read(&mut up) => match read? {
                    0 => return Ok(false),
                    n => { sent += n; server.write_all(&up[..n]).await?; }
                },
                read = server.read(&mut down) => match read? {
                    0 => return Ok(false),
                    _ if sent > CONTENT => return Ok::<_, std::io::Error>(true),
                    n => client.write_all(&down[..n]).await?,
                },
            }
        }
    });
    let through = ImapSettings { port, ..settings(&boxes.user) };
    let mut source = ImapIdleSource::new(through, secret("copy-lost", PASSWORD)?, test_tls()?);
    let raw = reply_raw(0xe1, CONTENT);
    assert_eq!(source.deposit_sent(&sent_id(0xe1)?, &raw).await, Err(SourceError::Unavailable));
    assert!(relay.await??, "le serveur a répondu après le contenu");
    assert_eq!(boxes.source.deposit_sent(&sent_id(0xe1)?, &raw).await?, Deposited::AlreadyThere);
    assert_eq!(sent_copies(&mut boxes).await?, [(raw, true)]);
    Ok(())
}

// ---- P2-T10b : liste d'un dossier pour le rapprochement (EMAIL §4.7) ----

/// La liste rend les emails arrivés depuis la veille, avec leur `Message-ID` normalisé (ou rien s'il manque), dans
/// chaque dossier, sans rien marquer lu ; un email daté d'avant la période n'y est pas.
#[tokio::test]
async fn ac_p2_t10_imap_lists_recent_message_ids() -> TestResult {
    use domain::ports::MailboxListing;
    let mut boxes = Dovecot::open("reconcile-list").await?;
    let old = b"Message-ID: <old@example.net>\r\nSubject: vieux\r\n\r\nSalam".as_slice();
    boxes.admin.append("INBOX", None, Some("\"01-Jan-2020 00:00:00 +0000\""), old).await?;
    let with_id =
        boxes.deposit(MailFolder::Inbox, b"Message-ID: <Abc@Example.NET>\r\nSubject: a\r\n\r\nSalam".to_vec()).await?;
    let without = boxes.deposit(MailFolder::Inbox, b"Subject: sans identifiant\r\n\r\nSalam".to_vec()).await?;
    let junk = boxes.deposit(MailFolder::Junk, b"Message-ID: <j@example.net>\r\n\r\nPromo".to_vec()).await?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    let since =
        domain::Timestamp::from_unix_micros(i64::try_from(now.as_micros())?)?.checked_sub(limits::RECONCILE_PERIOD)?;
    let inbox = boxes.source.list_since(MailFolder::Inbox, since).await?;
    let ids: Vec<_> = inbox.emails.iter().map(|(uid, id, _)| (*uid, id.clone())).collect();
    assert_eq!(ids, [(with_id, Some("Abc@example.net".to_owned())), (without, None)]);
    // La date d'arrivée (`INTERNALDATE`) est lue : ce dépôt date de moins d'une période.
    assert!(inbox.emails.iter().all(|(_, _, arrived)| arrived.is_some_and(|at| at > since)), "{:?}", inbox.emails);
    // Le plus grand UID du dossier (UIDNEXT − 1) est lu, même pour un email hors de la période.
    assert_eq!(inbox.last_uid, Some(without));
    let junk_list = boxes.source.list_since(MailFolder::Junk, since).await?;
    let ids: Vec<_> = junk_list.emails.iter().map(|(uid, id, _)| (*uid, id.clone())).collect();
    assert_eq!(ids, [(junk, Some("j@example.net".to_owned()))]);
    assert_eq!(boxes.seen(MailFolder::Inbox, with_id).await?, Some(false), "la liste ne marque rien lu");
    Ok(())
}

// ---- P2-T16 : rangement des vieux emails dans le dossier d'archives (EMAIL §4.8) ----

/// Seul l'email d'avant la limite quitte la réception ; il est dans « Archive », créé pour lui, à l'octet près, avec sa
/// date et son état « lu ».
#[tokio::test]
async fn ac_p2_t16_imap_old_email_moves_to_archive() -> TestResult {
    use domain::ports::MailboxArchive;
    let mut boxes = Dovecot::open("archive").await?;
    let old = b"Message-ID: <old@example.net>\r\nSubject: vieux\r\n\r\nSalam".as_slice();
    boxes.admin.append("INBOX", Some("(\\Seen)"), Some("\"01-Jan-2020 00:00:00 +0000\""), old).await?;
    let recent = boxes.deposit(MailFolder::Inbox, b"Subject: neuf\r\n\r\nSalam".to_vec()).await?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    let before = domain::Timestamp::from_unix_micros(i64::try_from(now.as_micros())?)?
        .checked_sub(Duration::from_hours(731 * 24))?;
    let (validity, found) = boxes.source.arrived_before(before).await?;
    assert_eq!(found.len(), 1);
    boxes.source.archive(validity, &found).await?;
    assert_eq!(boxes.source.arrived_before(before).await?, (validity, vec![]));
    boxes.admin.examine("INBOX").await?;
    assert_eq!(boxes.admin.uid_search("ALL").await?.into_iter().collect::<Vec<_>>(), [recent.get()]);
    boxes.admin.examine("Archive").await?;
    let kept: Vec<_> = boxes.admin.fetch("1:*", "(FLAGS INTERNALDATE BODY.PEEK[])").await?.try_collect().await?;
    let [email] = kept.as_slice() else { return Err(format!("{} emails aux archives", kept.len()).into()) };
    assert_eq!(email.body(), Some(old));
    assert!(email.flags().any(|flag| flag == async_imap::types::Flag::Seen));
    assert_eq!(email.internal_date().map(|at| at.timestamp()), Some(1_577_836_800));
    // Une relève ne revoit pas l'email rangé.
    let left = boxes.source.fetch(MailFolder::Inbox, None).await?;
    assert_eq!(uids(left.items()), [recent.get()]);
    Ok(())
}
