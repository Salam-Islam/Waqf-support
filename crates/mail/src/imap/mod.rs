//! `ImapIdleSource` (P1-T1b, ADR 0015) : la source d'emails réelle, sur IMAP en TLS implicite (port 993). Jamais d'IMAP
//! en clair, jamais de certificat non vérifié : la configuration TLS est donnée par l'appelant (autorités du système en
//! production, autorité de test dans les tests). Les réponses du serveur ne sortent jamais d'ici : seule une
//! `SourceError` est rendue. Une connexion en erreur est jetée, puis rouverte à l'appel suivant.

mod guard;

use std::future::Future;
use std::sync::Arc;

use async_imap::error::Error as ImapError;
use async_imap::{Client, Session};
use domain::limits;
use domain::mailbox::{FetchBatch, Fetched, ImapUid, MailCursor, MailFolder, SentMessageId, SourceError, UidValidity};
use domain::ports::{InboundMailSource, MailboxListing, SentLookup};
use domain::timestamp::Timestamp;
use futures_util::TryStreamExt;
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

pub use guard::Guard;

use crate::SecretRef;

type ImapSession = Session<Guard<TlsStream<TcpStream>>>;

/// Réglages d'une boîte (table `mailboxes`), sans le secret.
#[derive(Debug, Clone)]
pub struct ImapSettings {
    pub host: String,
    pub port: u16,
    /// Identifiant de connexion (en général l'adresse de la boîte).
    pub user: String,
    /// Dossier des indésirables ; `None` : le dossier `Junk` est introuvable.
    pub junk_folder: Option<String>,
    /// Dossier « Envoyés » ; `None` : le contrôle du résultat inconnu est impossible (EMAIL §4.4).
    pub sent_folder: Option<String>,
}

pub struct ImapIdleSource {
    settings: ImapSettings,
    secret: SecretRef,
    tls: Arc<ClientConfig>,
    session: Option<ImapSession>,
}

/// Autorités de certification du système (`/etc/ssl/certs`), seule configuration TLS de production.
pub fn system_tls() -> Result<Arc<ClientConfig>, SourceError> {
    let mut roots = rustls::RootCertStore::empty();
    for cert in rustls_native_certs::load_native_certs().certs {
        // Une autorité illisible est ignorée ; aucune autorité du tout est une erreur.
        let _ = roots.add(cert);
    }
    if roots.is_empty() {
        return Err(SourceError::Unavailable);
    }
    tls_with_roots(roots)
}

/// TLS 1.2 et 1.3 avec aws-lc-rs (échange de clés post-quantique d'abord, ADR 0017), sans certificat client, contre ces autorités seulement.
pub fn tls_with_roots(roots: rustls::RootCertStore) -> Result<Arc<ClientConfig>, SourceError> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| SourceError::Protocol)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// Toute commande a un délai : un serveur muet ne bloque jamais la relève.
/// Fenêtre d'UID d'une commande de relève : `first` et le dernier UID demandé, au plus `IMAP_UID_WINDOW` numéros.
pub fn uid_window(first: u32) -> (u32, u32) {
    (first, first.saturating_add(limits::IMAP_UID_WINDOW - 1))
}

async fn bounded<T>(future: impl Future<Output = Result<T, ImapError>>) -> Result<T, SourceError> {
    match timeout(limits::IMAP_COMMAND_TIMEOUT, future).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(ImapError::No(_))) => Err(SourceError::FolderMissing),
        Ok(Err(ImapError::Io(_) | ImapError::ConnectionLost)) | Err(_) => Err(SourceError::Unavailable),
        Ok(Err(_)) => Err(SourceError::Protocol),
    }
}

impl ImapIdleSource {
    pub fn new(settings: ImapSettings, secret: SecretRef, tls: Arc<ClientConfig>) -> Self {
        Self { settings, secret, tls, session: None }
    }

    fn folder_name(&self, folder: MailFolder) -> Result<&str, SourceError> {
        match folder {
            MailFolder::Inbox => Ok("INBOX"),
            MailFolder::Junk => self.settings.junk_folder.as_deref().ok_or(SourceError::FolderMissing),
        }
    }

    /// La session ouverte, ou une nouvelle : TCP, TLS vérifié, accueil du serveur, LOGIN.
    async fn session(&mut self) -> Result<ImapSession, SourceError> {
        if let Some(session) = self.session.take() {
            return Ok(session);
        }
        let password = self.secret.read().map_err(|_| SourceError::SecretUnavailable)?;
        let password = std::str::from_utf8(password.expose()).map_err(|_| SourceError::SecretUnavailable)?;
        let name = ServerName::try_from(self.settings.host.clone()).map_err(|_| SourceError::Unavailable)?;
        let address = (self.settings.host.as_str(), self.settings.port);
        let tcp = timeout(limits::IMAP_COMMAND_TIMEOUT, TcpStream::connect(address)).await;
        let tcp = tcp.map_err(|_| SourceError::Unavailable)?.map_err(|_| SourceError::Unavailable)?;
        let tls = timeout(limits::IMAP_COMMAND_TIMEOUT, TlsConnector::from(self.tls.clone()).connect(name, tcp)).await;
        let tls = tls.map_err(|_| SourceError::Unavailable)?.map_err(|_| SourceError::Unavailable)?;
        let mut client = Client::new(Guard::new(tls));
        let greeting = timeout(limits::IMAP_COMMAND_TIMEOUT, client.read_response()).await;
        greeting.map_err(|_| SourceError::Unavailable)?.map_err(|_| SourceError::Unavailable)?;
        match timeout(limits::IMAP_COMMAND_TIMEOUT, client.login(&self.settings.user, password)).await {
            Ok(Ok(session)) => Ok(session),
            Ok(Err((ImapError::No(_) | ImapError::Bad(_), _))) => Err(SourceError::AuthFailed),
            _ => Err(SourceError::Unavailable),
        }
    }

    /// Sélectionne le dossier et rend son UIDVALIDITY.
    async fn select(&self, session: &mut ImapSession, folder: MailFolder) -> Result<UidValidity, SourceError> {
        session.get_mut().reset();
        let mailbox = bounded(session.select(self.folder_name(folder)?)).await?;
        mailbox.uid_validity.and_then(UidValidity::new).ok_or(SourceError::Protocol)
    }

    /// UID et tailles annoncées des emails à partir de `first`, par UID croissant, au plus un lot : une fenêtre d'UID,
    /// puis, si elle est vide (rien de neuf, ou un trou laissé par des suppressions), une recherche qui désigne le
    /// prochain email. La recherche ne rend que des numéros (environ 8 octets par email restant après le trou) ; comme
    /// toute commande, sa réponse est coupée par la garde de taille : au-delà, la relève échoue sans rien perdre.
    async fn sizes(session: &mut ImapSession, first: u32) -> Result<Vec<(ImapUid, u64)>, SourceError> {
        let found = Self::window_sizes(session, first).await?;
        if !found.is_empty() {
            return Ok(found);
        }
        session.get_mut().reset();
        let later = bounded(session.uid_search(format!("UID {first}:*"))).await?;
        // `n:*` désigne toujours le dernier email, même d'UID inférieur à n.
        match later.into_iter().filter(|uid| *uid >= first).min() {
            Some(next) => Self::window_sizes(session, next).await,
            None => Ok(Vec::new()),
        }
    }

    async fn window_sizes(session: &mut ImapSession, first: u32) -> Result<Vec<(ImapUid, u64)>, SourceError> {
        let (first, last) = uid_window(first);
        session.get_mut().reset();
        let fetches = bounded(session.uid_fetch(format!("{first}:{last}"), "(UID RFC822.SIZE)")).await?;
        let fetches: Vec<_> = bounded(fetches.try_collect::<Vec<_>>()).await?;
        let mut found: Vec<(ImapUid, u64)> = fetches
            .iter()
            .filter_map(|f| Some((ImapUid::new(f.uid?)?, u64::from(f.size?))))
            .filter(|(uid, _)| (first..=last).contains(&uid.get()))
            .collect();
        found.sort_by_key(|(uid, _)| *uid);
        found.truncate(limits::INGEST_BATCH_MAX_MESSAGES);
        Ok(found)
    }

    async fn fetch_now(&mut self, folder: MailFolder, after: Option<MailCursor>) -> Result<FetchBatch, SourceError> {
        let mut session = self.session().await?;
        let validity = self.select(&mut session, folder).await?;
        let mut batch = FetchBatch::new(validity);
        let first = match after {
            Some(cursor) if cursor.uid_validity == validity => cursor.last_uid.checked_add(1),
            _ => Some(1),
        };
        let Some(first) = first else { return Ok(batch) };
        let max = u64::try_from(limits::MAX_RAW_EMAIL_BYTES).unwrap_or(u64::MAX);
        for (uid, size) in Self::sizes(&mut session, first).await? {
            let item = if size > max {
                Fetched::TooLarge { uid, size }
            } else {
                session.get_mut().reset();
                let body = match session.uid_fetch(uid.get().to_string(), "BODY.PEEK[]").await {
                    Ok(stream) => bounded(stream.try_collect::<Vec<_>>()).await,
                    Err(e) => bounded(std::future::ready(Err(e))).await,
                };
                match body {
                    // Serveur qui ment : la garde a coupé, la connexion est jetée, le lot s'arrête là.
                    Err(_) if session.get_ref().tripped() => {
                        let _ = batch.push(Fetched::TooLarge { uid, size: max.saturating_add(1) });
                        return Ok(batch);
                    }
                    Err(e) => return Err(e),
                    Ok(fetches) => {
                        let raw = fetches.iter().find_map(|f| f.body()).ok_or(SourceError::Protocol)?;
                        Fetched::Message { uid, raw: raw.to_vec() }
                    }
                }
            };
            if batch.push(item).is_err() {
                break;
            }
        }
        self.session = Some(session);
        Ok(batch)
    }

    /// Recherche du `Message-ID` dans « Envoyés », en lecture seule (`EXAMINE`). L'identifiant est un `SentMessageId` :
    /// ni guillemet ni caractère de commande n'y entre. `HEADER` cherche une sous-chaîne, mais les chevrons bornent
    /// l'identifiant ; seul l'en-tête `Message-ID` compte (une citation dans `References` ne trouve rien).
    async fn has_message_id_now(&mut self, id: &SentMessageId) -> Result<bool, SourceError> {
        let folder = self.settings.sent_folder.clone().ok_or(SourceError::FolderMissing)?;
        let mut session = self.session().await?;
        session.get_mut().reset();
        bounded(session.examine(&folder)).await?;
        session.get_mut().reset();
        let found = bounded(session.uid_search(format!("HEADER Message-ID \"{}\"", id.as_str()))).await?;
        self.session = Some(session);
        Ok(!found.is_empty())
    }

    /// Rapprochement (P2-T10b) : `EXAMINE` (lecture seule), UID des emails arrivés depuis la veille du jour de `since`,
    /// puis la date d'arrivée (`INTERNALDATE`) et le seul en-tête `Message-ID` de ces UID-là, par paquets bornés (`BODY.PEEK` : rien n'est marqué lu). Au-delà
    /// de `RECONCILE_MAX_UIDS` : `TooMany`, sans rien lire de plus.
    async fn list_since_now(
        &mut self,
        folder: MailFolder,
        since: Timestamp,
    ) -> Result<domain::reconcile::Listing, SourceError> {
        let date = domain::reconcile::search_date(since).ok_or(SourceError::Protocol)?;
        let name = self.folder_name(folder)?.to_owned();
        let mut session = self.session().await?;
        session.get_mut().reset();
        let mailbox = bounded(session.examine(&name)).await?;
        let uid_validity = mailbox.uid_validity.and_then(UidValidity::new).ok_or(SourceError::Protocol)?;
        // Plus grand UID du dossier (UIDNEXT − 1) : rien pour un dossier vide ou un serveur muet.
        let last_uid = mailbox.uid_next.and_then(|next| next.checked_sub(1)).and_then(ImapUid::new);
        session.get_mut().reset();
        let mut uids: Vec<u32> = bounded(session.uid_search(format!("SINCE {date}"))).await?.into_iter().collect();
        if let Err(error) = domain::reconcile::check_listed(uids.len()) {
            self.session = Some(session);
            return Err(error);
        }
        uids.sort_unstable();
        let mut emails = Vec::new();
        for set in domain::reconcile::fetch_sets(&uids) {
            session.get_mut().reset();
            let fetches =
                bounded(session.uid_fetch(set, "(UID INTERNALDATE BODY.PEEK[HEADER.FIELDS (MESSAGE-ID)])")).await?;
            let fetches: Vec<_> = bounded(fetches.try_collect::<Vec<_>>()).await?;
            for fetch in &fetches {
                let Some(uid) = fetch.uid.filter(|uid| uids.binary_search(uid).is_ok()).and_then(ImapUid::new) else {
                    continue;
                };
                let arrived =
                    fetch.internal_date().and_then(|at| Timestamp::from_unix_micros(at.timestamp_micros()).ok());
                emails.push((uid, fetch.header().and_then(crate::parse::message_id_of_headers), arrived));
            }
        }
        self.session = Some(session);
        emails.sort_by_key(|(uid, _, _)| *uid);
        emails.dedup_by_key(|(uid, _, _)| *uid);
        Ok(domain::reconcile::Listing { uid_validity, last_uid, emails })
    }

    async fn mark_seen_now(
        &mut self,
        folder: MailFolder,
        validity: UidValidity,
        uid: ImapUid,
    ) -> Result<(), SourceError> {
        let mut session = self.session().await?;
        if self.select(&mut session, folder).await? != validity {
            self.session = Some(session);
            return Err(SourceError::UidValidityMismatch);
        }
        session.get_mut().reset();
        let updates = bounded(session.uid_store(uid.get().to_string(), "+FLAGS.SILENT (\\Seen)")).await?;
        bounded(updates.try_collect::<Vec<_>>()).await?;
        self.session = Some(session);
        Ok(())
    }

    /// IDLE sur le dossier jusqu'à du nouveau ou `IMAP_IDLE_TIMEOUT` (repli en scrutation).
    async fn wait_now(&mut self, folder: MailFolder) -> Result<(), SourceError> {
        let mut session = self.session().await?;
        self.select(&mut session, folder).await?;
        session.get_mut().reset();
        let mut idle = session.idle();
        bounded(idle.init()).await?;
        let (wait, _stop) = idle.wait_with_timeout(limits::IMAP_IDLE_TIMEOUT);
        bounded(wait).await?;
        self.session = Some(bounded(idle.done()).await?);
        Ok(())
    }
}

impl InboundMailSource for ImapIdleSource {
    fn fetch(
        &mut self,
        folder: MailFolder,
        after: Option<MailCursor>,
    ) -> impl Future<Output = Result<FetchBatch, SourceError>> + Send {
        self.fetch_now(folder, after)
    }
    fn mark_seen(
        &mut self,
        folder: MailFolder,
        uid_validity: UidValidity,
        uid: ImapUid,
    ) -> impl Future<Output = Result<(), SourceError>> + Send {
        self.mark_seen_now(folder, uid_validity, uid)
    }
    fn wait_for_new(&mut self, folder: MailFolder) -> impl Future<Output = Result<(), SourceError>> + Send {
        self.wait_now(folder)
    }
}

impl MailboxListing for ImapIdleSource {
    fn list_since(
        &mut self,
        folder: MailFolder,
        since: Timestamp,
    ) -> impl Future<Output = Result<domain::reconcile::Listing, SourceError>> + Send {
        self.list_since_now(folder, since)
    }
}

impl SentLookup for ImapIdleSource {
    fn has_message_id(&mut self, id: &SentMessageId) -> impl Future<Output = Result<bool, SourceError>> + Send {
        self.has_message_id_now(id)
    }
}
