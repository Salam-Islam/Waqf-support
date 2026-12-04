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
use domain::mailbox::{Fetched, ImapUid, MailCursor, MailFolder, SecretName, SourceError, UidValidity};
use domain::ports::InboundMailSource;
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
    ImapSettings { host: "localhost".into(), port: PORT, user: user.into(), junk_folder: Some("Junk".into()) }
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
