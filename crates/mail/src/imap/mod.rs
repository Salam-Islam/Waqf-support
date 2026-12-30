//! `ImapIdleSource` (P1-T1b, ADR 0015) : la source d'emails réelle, sur IMAP en TLS implicite (port 993). Jamais d'IMAP
//! en clair, jamais de certificat non vérifié : la configuration TLS est donnée par l'appelant (autorités du système en
//! production, autorité de test dans les tests). Les réponses du serveur ne sortent jamais d'ici : seule une
//! `SourceError` est rendue. Une connexion en erreur est jetée, puis rouverte à l'appel suivant.

mod guard;

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::io::ErrorKind;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_imap::error::Error as ImapError;
use async_imap::imap_proto::{MailboxDatum, Response, Status};
use async_imap::types::{Name, NameAttribute};
use async_imap::{Client, Session};
use domain::limits;
use domain::mailbox::{FetchBatch, Fetched, ImapUid, MailCursor, MailFolder, SentMessageId, SourceError, UidValidity};
use domain::ports::{Deposited, InboundMailSource, MailboxArchive, MailboxListing, SentDeposit, SentLookup};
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
    /// Dossier « Envoyés » ; `None` : le contrôle du résultat inconnu est impossible, et la copie d'une réponse va dans le
    /// dossier que le serveur annonce `\Sent` (EMAIL §4.4).
    pub sent_folder: Option<String>,
}

pub struct ImapIdleSource {
    settings: ImapSettings,
    secret: SecretRef,
    tls: Arc<ClientConfig>,
    session: Option<ImapSession>,
    /// Emails présents que le serveur n'a pas rendus, au plus une fenêtre d'UID par dossier. En mémoire seulement : un
    /// redémarrage recommence l'attente.
    waiting: Vec<Waiting>,
    patience: Duration,
    idle_wait: Duration,
    /// Le serveur sait-il attendre (`IDLE`) ? `None` : pas encore demandé.
    idle: Option<bool>,
    /// Dossier d'archives, trouvé ou créé au premier rangement.
    archive: Option<String>,
}

/// Un dossier que le serveur liste, et ce qu'il en dit (SPECIAL-USE, RFC 6154).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    /// Son nom exact, celui des réglages de la boîte.
    pub name: String,
    pub role: Option<FolderRole>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderRole {
    Junk,
    Sent,
}

/// Le nom d'un dossier tel que son propriétaire le lit : IMAP écrit les accents et l'arabe en UTF-7 modifié (RFC 3501 §5.1.3),
/// `Envoy&AOk-s` pour « Envoyés ». Un passage mal formé reste tel quel.
#[must_use]
pub fn readable(name: &str) -> String {
    let mut out = String::new();
    let mut rest = name;
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        let Some((coded, next)) = after.split_once('-') else {
            out.push('&');
            rest = after;
            continue;
        };
        match (coded, utf7(coded)) {
            ("", _) => out.push('&'),
            (_, Some(text)) => out.push_str(&text),
            (_, None) => out.extend(["&", coded, "-"]),
        }
        rest = next;
    }
    out.push_str(rest);
    out
}

/// UTF-16 en base64, où `,` remplace `/`, sans remplissage.
fn utf7(coded: &str) -> Option<String> {
    let mut units = Vec::new();
    let (mut bits, mut held) = (0_u32, 0_u32);
    for byte in coded.bytes() {
        let six = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b',' => 63,
            _ => return None,
        };
        (bits, held) = ((bits << 6) + u32::from(six), held + 6);
        if held >= 16 {
            held -= 16;
            units.push(u16::try_from(bits >> held).ok()?);
            bits &= (1 << held) - 1;
        }
    }
    String::from_utf16(&units).ok()
}

struct Waiting {
    folder: MailFolder,
    validity: UidValidity,
    uid: ImapUid,
    since: Instant,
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

/// Fenêtre d'UID d'une commande de relève : `first` et le dernier UID demandé, au plus `IMAP_UID_WINDOW` numéros.
pub fn uid_window(first: u32) -> (u32, u32) {
    (first, first.saturating_add(limits::IMAP_UID_WINDOW - 1))
}

/// Toute commande a un délai : un serveur muet ne bloque jamais la relève.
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
        Self {
            settings,
            secret,
            tls,
            session: None,
            waiting: Vec::new(),
            patience: limits::IMAP_UNREADABLE_PATIENCE,
            idle_wait: limits::IMAP_IDLE_TIMEOUT,
            idle: None,
            archive: None,
        }
    }

    /// Autre attente que `IMAP_UNREADABLE_PATIENCE` avant de dépasser un email que le serveur ne rend pas (tests).
    #[must_use]
    pub fn with_patience(self, patience: Duration) -> Self {
        Self { patience, ..self }
    }

    /// Autre attente du nouveau que `IMAP_IDLE_TIMEOUT` (tests).
    #[must_use]
    pub fn with_idle_wait(self, idle_wait: Duration) -> Self {
        Self { idle_wait, ..self }
    }

    /// Essai de la boîte (P2-T38b) : connexion, mot de passe, `INBOX` en lecture seule, puis ses dossiers. Rien n'est lu ni
    /// marqué. Un dossier qui ne s'ouvre pas (simple nœud) n'y est pas.
    pub async fn try_out(&mut self) -> Result<Vec<Folder>, SourceError> {
        let mut session = self.session().await?;
        session.get_mut().reset();
        bounded(session.examine("INBOX")).await?;
        let names = Self::folders(&mut session).await?;
        let role = |name: &Name| {
            name.attributes().iter().find_map(|attribute| match attribute {
                NameAttribute::Junk => Some(FolderRole::Junk),
                NameAttribute::Sent => Some(FolderRole::Sent),
                _ => None,
            })
        };
        let opens = |name: &&Name| !name.attributes().contains(&NameAttribute::NoSelect);
        let folders = names.iter().filter(opens).map(|name| Folder { name: name.name().to_owned(), role: role(name) });
        let folders = folders.collect();
        self.session = Some(session);
        Ok(folders)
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

    /// UID et taille annoncée des emails à partir de `first`, par UID croissant, dans une fenêtre d'UID, puis, si elle
    /// est vide (rien de neuf, ou un trou laissé par des suppressions), dans celle du prochain email. La recherche de
    /// ce dernier ne rend que des numéros (environ 8 octets par email restant après le trou) ; comme toute commande, sa
    /// réponse est coupée par la garde de taille : au-delà, la relève échoue sans rien perdre.
    async fn listed(session: &mut ImapSession, first: u32) -> Result<Vec<(ImapUid, Option<u64>)>, SourceError> {
        let found = Self::window(session, first).await?;
        if !found.is_empty() {
            return Ok(found);
        }
        let later = Self::search(session, &format!("UID {first}:*")).await?;
        // `n:*` désigne toujours le dernier email, même d'UID inférieur à n.
        match later.into_iter().filter(|uid| *uid >= first).min() {
            Some(next) => Self::window(session, next).await,
            None => Ok(Vec::new()),
        }
    }

    /// Une fenêtre d'UID. async-imap lit le `NO` final d'un `FETCH` comme un succès : un email que le serveur n'arrive
    /// pas à décrire manque dans la réponse, sans erreur. La recherche, qui ne lit que l'index, dit lesquels existent ;
    /// ceux-là sortent sans taille. Faite après le `FETCH`, elle en rend au moins autant, sauf suppression entre les deux
    /// (rare : un second essai suffit) ; sinon la réponse est fausse.
    async fn window(session: &mut ImapSession, first: u32) -> Result<Vec<(ImapUid, Option<u64>)>, SourceError> {
        let (first, last) = uid_window(first);
        for _ in 0..2 {
            session.get_mut().reset();
            let fetches = bounded(session.uid_fetch(format!("{first}:{last}"), "(UID RFC822.SIZE)")).await?;
            let fetches: Vec<_> = bounded(fetches.try_collect::<Vec<_>>()).await?;
            let sizes: BTreeMap<u32, u64> = fetches
                .iter()
                .filter_map(|f| Some((f.uid?, u64::from(f.size?))))
                .filter(|(uid, _)| (first..=last).contains(uid))
                .collect();
            let present = Self::search(session, &format!("UID {first}:{last}")).await?;
            if sizes.keys().all(|uid| present.contains(uid)) {
                let present: BTreeSet<u32> = present.into_iter().filter(|uid| (first..=last).contains(uid)).collect();
                let sized = present.into_iter().filter_map(|uid| Some((ImapUid::new(uid)?, sizes.get(&uid).copied())));
                return Ok(sized.collect());
            }
        }
        Err(SourceError::Protocol)
    }

    /// Le contenu d'un email, sans le marquer lu ; `None` si le serveur ne le rend pas.
    async fn body(session: &mut ImapSession, uid: ImapUid) -> Result<Option<Vec<u8>>, SourceError> {
        session.get_mut().reset();
        let stream = bounded(session.uid_fetch(uid.get().to_string(), "BODY.PEEK[]")).await?;
        let fetches = bounded(stream.try_collect::<Vec<_>>()).await?;
        Ok(fetches.iter().find_map(|f| f.body()).map(<[u8]>::to_vec))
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
        let listed = Self::listed(&mut session, first).await?;
        self.waiting
            .retain(|w| w.folder != folder || (w.validity == validity && listed.iter().any(|(uid, _)| *uid == w.uid)));
        // L'attente de tous les emails sans taille court dès maintenant : dix emails illisibles n'attendent pas dix fois.
        for (uid, _) in listed.iter().filter(|(_, size)| size.is_none()) {
            self.waited(folder, validity, *uid);
        }
        let max = u64::try_from(limits::MAX_RAW_EMAIL_BYTES).unwrap_or(u64::MAX);
        // Emails non rendus depuis trop longtemps, et ce qui les suit : dépassés seulement si un email plus récent, lui,
        // est rendu. Sinon c'est le serveur entier qui est en panne, et rien n'est dépassé.
        let mut held = Vec::new();
        // Faux après un email qui doit encore attendre : ce qui suit n'entre pas dans le lot, mais peut servir de preuve.
        let mut passing = true;
        for (uid, size) in listed.iter().copied() {
            if batch.items().len() >= limits::INGEST_BATCH_MAX_MESSAGES {
                break;
            }
            let item = match size.filter(|size| *size > max) {
                Some(size) => Fetched::TooLarge { uid, size },
                None => match Self::body(&mut session, uid).await {
                    Ok(Some(raw)) => Fetched::Message { uid, raw },
                    Ok(None) => {
                        passing &= self.waited(folder, validity, uid);
                        Fetched::Unreadable { uid }
                    }
                    // Serveur qui ment : la garde a coupé, la connexion est jetée, le lot s'arrête là.
                    Err(_) if session.get_ref().tripped() => Fetched::TooLarge { uid, size: max.saturating_add(1) },
                    Err(e) => return Err(e),
                },
            };
            let dropped = session.get_ref().tripped();
            let rendered = dropped || matches!(item, Fetched::Message { .. });
            let unsure = !held.is_empty() || matches!(item, Fetched::Unreadable { .. });
            if passing {
                held.push(item);
            } else if held.is_empty() {
                break;
            }
            let full = (rendered || !unsure) && held.drain(..).any(|item| batch.push(item).is_err());
            if full || dropped || (rendered && !passing) {
                break;
            }
        }
        if !session.get_ref().tripped() {
            self.session = Some(session);
        }
        // Des emails existent et aucun ne sort : une erreur, jamais « rien de neuf ».
        match (batch.items().is_empty() && !listed.is_empty(), held.is_empty()) {
            (false, _) => Ok(batch),
            (true, true) => Err(SourceError::Unreadable),
            (true, false) => Err(SourceError::Blocked),
        }
    }

    /// Cet email n'est pas rendu : l'est-il depuis au moins `patience` ? Le premier constat est noté.
    fn waited(&mut self, folder: MailFolder, validity: UidValidity, uid: ImapUid) -> bool {
        let known = self.waiting.iter().find(|w| w.folder == folder && w.uid == uid).map(|w| w.since);
        let since = known.unwrap_or_else(|| {
            let since = Instant::now();
            self.waiting.push(Waiting { folder, validity, uid, since });
            since
        });
        since.elapsed() >= self.patience
    }

    /// Recherche du `Message-ID` dans « Envoyés », en lecture seule (`EXAMINE`). L'identifiant est un `SentMessageId` :
    /// ni guillemet ni caractère de commande n'y entre. `HEADER` cherche une sous-chaîne, mais les chevrons bornent
    /// l'identifiant ; seul l'en-tête `Message-ID` compte (une citation dans `References` ne trouve rien).
    async fn has_message_id_now(&mut self, id: &SentMessageId) -> Result<bool, SourceError> {
        let folder = self.settings.sent_folder.clone().ok_or(SourceError::FolderMissing)?;
        let mut session = self.session().await?;
        session.get_mut().reset();
        bounded(session.examine(&folder)).await?;
        let found = !Self::search(&mut session, &format!("HEADER Message-ID \"{}\"", id.as_str())).await?.is_empty();
        self.session = Some(session);
        Ok(found)
    }

    /// Dépôt dans « Envoyés », seulement si le `Message-ID` n'y est pas. Les drapeaux sont `\Seen` seul. Un refus du dépôt
    /// lui-même (boîte pleine, email trop gros pour ce serveur) est `Protocol` : le dossier, lui, vient de s'ouvrir.
    async fn deposit_sent_now(&mut self, id: &SentMessageId, raw: &[u8]) -> Result<Deposited, SourceError> {
        if raw.len() > limits::MAX_RAW_EMAIL_BYTES {
            return Err(SourceError::TooLarge);
        }
        let mut session = self.session().await?;
        let folder = match &self.settings.sent_folder {
            Some(folder) => folder.clone(),
            None => Self::special_sent(&mut session).await?,
        };
        session.get_mut().reset();
        match bounded(session.examine(&folder)).await {
            // Un `NO` peut être passager : le dossier n'est introuvable que si le serveur ne le liste pas.
            Err(SourceError::FolderMissing) => {
                let known = Self::folders(&mut session).await?;
                let listed = known.iter().any(|name| {
                    name.name() == folder && !name.attributes().iter().any(|a| matches!(a, NameAttribute::NoSelect))
                });
                return Err(if listed { SourceError::Protocol } else { SourceError::FolderMissing });
            }
            other => other?,
        };
        let query = format!("HEADER Message-ID \"{}\"", id.as_str());
        if !Self::search(&mut session, &query).await?.is_empty() {
            self.session = Some(session);
            return Ok(Deposited::AlreadyThere);
        }
        session.get_mut().reset();
        let limit = Duration::from_secs(limits::smtp_session_secs(raw.len()));
        match timeout(limit, session.append(&folder, Some("(\\Seen)"), None, raw)).await {
            Ok(Ok(())) => {}
            Ok(Err(ImapError::Io(_) | ImapError::ConnectionLost)) | Err(_) => return Err(SourceError::Unavailable),
            Ok(Err(_)) => return Err(SourceError::Protocol),
        }
        self.session = Some(session);
        Ok(Deposited::Added)
    }

    /// Le dossier que le serveur annonce `\Sent` (SPECIAL-USE, RFC 6154), quel que soit son nom ou sa langue.
    async fn special_sent(session: &mut ImapSession) -> Result<String, SourceError> {
        let names = Self::folders(session).await?;
        let sent = names.iter().find(|name| name.attributes().contains(&NameAttribute::Sent));
        sent.map(|name| name.name().to_owned()).ok_or(SourceError::FolderMissing)
    }

    /// Tous les dossiers que le serveur liste.
    async fn folders(session: &mut ImapSession) -> Result<Vec<Name>, SourceError> {
        session.get_mut().reset();
        let names = bounded(session.list(Some(""), Some("*"))).await?;
        let names = bounded(names.try_collect::<Vec<_>>()).await?;
        // async-imap rend une liste vide quand la connexion est coupée ou la commande refusée ; une boîte a au moins `INBOX`.
        if names.is_empty() { Err(SourceError::Unavailable) } else { Ok(names) }
    }

    /// Les UID que trouve cette recherche. `uid_search` d'async-imap lit un `NO` ou un `BAD` final comme une liste vide
    /// (audit du 22 déc. 2026, E8) : la réponse finale est donc lue ici, et seul un `OK` permet de dire « rien ».
    async fn search(session: &mut ImapSession, query: &str) -> Result<BTreeSet<u32>, SourceError> {
        session.get_mut().reset();
        let search = async {
            let sent = session.run_command(format!("UID SEARCH {query}")).await?;
            let mut found = BTreeSet::new();
            while let Some(response) = session.read_response().await? {
                match response.parsed() {
                    Response::MailboxData(MailboxDatum::Search(uids)) => found.extend(uids),
                    Response::Done { tag, status, .. } if *tag == sent => {
                        return Ok((*status == Status::Ok).then_some(found));
                    }
                    _ => {}
                }
            }
            Err(ImapError::ConnectionLost)
        };
        bounded(search).await?.ok_or(SourceError::Protocol)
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
        let mut uids: Vec<u32> = Self::search(&mut session, &format!("SINCE {date}")).await?.into_iter().collect();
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
            // Un email trouvé mais non rendu (`NO` final avalé, voir `window`) reste dans la liste, sans identifiant :
            // si la relève l'a dépassé, c'est un écart.
            let rendered: BTreeSet<u32> = emails.iter().map(|(uid, _, _)| uid.get()).collect();
            let hidden = uids.iter().filter(|uid| !rendered.contains(uid)).copied();
            emails.extend(hidden.filter_map(ImapUid::new).map(|uid| (uid, None, None)));
        }
        self.session = Some(session);
        emails.sort_by_key(|(uid, _, _)| *uid);
        emails.dedup_by_key(|(uid, _, _)| *uid);
        Ok(domain::reconcile::Listing { uid_validity, last_uid, emails })
    }

    /// Emails de la réception arrivés avant le jour de `before`, un jour de marge en plus (`search_date` : le serveur compte
    /// les jours dans son propre fuseau). `EXAMINE` : lecture seule.
    async fn arrived_before_now(&mut self, before: Timestamp) -> Result<(UidValidity, Vec<ImapUid>), SourceError> {
        let date = domain::reconcile::search_date(before).ok_or(SourceError::Protocol)?;
        let mut session = self.session().await?;
        session.get_mut().reset();
        let mailbox = bounded(session.examine("INBOX")).await?;
        let validity = mailbox.uid_validity.and_then(UidValidity::new).ok_or(SourceError::Protocol)?;
        let found = Self::search(&mut session, &format!("BEFORE {date}")).await?;
        self.session = Some(session);
        Ok((validity, found.into_iter().filter_map(ImapUid::new).collect()))
    }

    /// Une seule commande, `UID MOVE` : l'email est dans l'un ou l'autre dossier, jamais dans aucun (RFC 6851). Un serveur
    /// qui ne l'annonce pas garde sa réception telle quelle.
    async fn archive_now(&mut self, validity: UidValidity, uids: &[ImapUid]) -> Result<(), SourceError> {
        let mut session = self.session().await?;
        let folder = match &self.archive {
            Some(folder) => folder.clone(),
            None => {
                session.get_mut().reset();
                let known = bounded(session.capabilities()).await?;
                // async-imap rend une liste vide quand la connexion est coupée.
                if known.is_empty() {
                    return Err(SourceError::Unavailable);
                }
                if !known.has_str("MOVE") {
                    return Err(SourceError::MoveUnsupported);
                }
                self.archive.insert(Self::archive_folder(&mut session).await?).clone()
            }
        };
        if self.select(&mut session, MailFolder::Inbox).await? != validity {
            return Err(SourceError::UidValidityMismatch);
        }
        let uids: Vec<u32> = uids.iter().map(|uid| uid.get()).collect();
        for set in domain::reconcile::fetch_sets(&uids) {
            session.get_mut().reset();
            match bounded(session.uid_mv(set, &folder)).await {
                // Un refus ne coupe pas la connexion : le lot suivant peut passer.
                Err(SourceError::FolderMissing) => {
                    self.session = Some(session);
                    return Err(SourceError::MoveRefused);
                }
                other => other?,
            }
        }
        self.session = Some(session);
        Ok(())
    }

    /// À la racine ou juste sous `INBOX` seulement (ailleurs, il peut être partagé avec d'autres comptes) : le dossier que le
    /// serveur annonce `\Archive` (RFC 6154), sinon `Archive` ou `Archives`, sinon `Archive`, créé là où le serveur l'accepte.
    async fn archive_folder(session: &mut ImapSession) -> Result<String, SourceError> {
        let names = Self::folders(session).await?;
        let usable = |name: &&Name| !name.attributes().iter().any(|a| matches!(a, NameAttribute::NoSelect));
        // Nom sans `INBOX` devant ; rien pour un dossier rangé plus bas.
        let own = |name: &Name| {
            let Some(mark) = name.delimiter() else { return Some(name.name().to_owned()) };
            let last = match name.name().split_once(mark) {
                Some((head, rest)) if head.eq_ignore_ascii_case("INBOX") => rest,
                _ => name.name(),
            };
            (!last.contains(mark)).then(|| last.to_owned())
        };
        let plain = |name: &&Name| {
            own(name).is_some_and(|last| last.eq_ignore_ascii_case("Archive") || last.eq_ignore_ascii_case("Archives"))
        };
        let announced = |name: &&Name| name.attributes().contains(&NameAttribute::Archive) && own(name).is_some();
        let mut candidates = names.iter().filter(usable);
        if let Some(found) = candidates.clone().find(announced).or_else(|| candidates.find(plain)) {
            return Ok(found.name().to_owned());
        }
        session.get_mut().reset();
        let mut folder = "Archive".to_owned();
        match bounded(session.create(&folder)).await {
            // Certains serveurs n'acceptent un dossier que sous `INBOX`.
            Err(SourceError::FolderMissing) => {
                folder = format!("INBOX{}Archive", names.iter().find_map(Name::delimiter).unwrap_or("."));
                bounded(session.create(&folder)).await?;
            }
            other => other?,
        }
        // Sans abonnement, certaines messageries cachent le dossier. Un refus n'empêche pas d'y ranger.
        let _ = bounded(session.subscribe(&folder)).await;
        Ok(folder)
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

    /// IDLE sur le dossier jusqu'à du nouveau ou `idle_wait`. Serveur sans IDLE : la même attente sans
    /// lui (repli en scrutation). Toute autre erreur est une panne : l'appelant espace ses essais.
    async fn wait_now(&mut self, folder: MailFolder) -> Result<(), SourceError> {
        let mut session = self.session().await?;
        self.select(&mut session, folder).await?;
        session.get_mut().reset();
        if self.idle.is_none() {
            let known = bounded(session.capabilities()).await?;
            // async-imap rend une liste vide quand la connexion est coupée : une panne, pas un serveur sans `IDLE`.
            if known.is_empty() {
                return Err(SourceError::Unavailable);
            }
            self.idle = Some(known.has_str("IDLE"));
        }
        if self.idle == Some(false) {
            // La session reste ouverte : une relève périodique, sans nouvelle identification à chaque tour.
            self.session = Some(session);
            tokio::time::sleep(self.idle_wait).await;
            return Ok(());
        }
        let mut idle = session.idle();
        match timeout(limits::IMAP_COMMAND_TIMEOUT, idle.init()).await {
            Ok(Ok(())) => {}
            // Annoncé puis refusé (`BAD`) : async-imap en fait un `ConnectionRefused` portant le texte du serveur ; sans
            // texte, c'est une coupure. Cette connexion est perdue, les suivantes ne demanderont plus.
            Ok(Err(ImapError::Io(e))) if e.kind() == ErrorKind::ConnectionRefused && !e.to_string().is_empty() => {
                self.idle = Some(false);
                drop(idle);
                tokio::time::sleep(self.idle_wait).await;
                return Ok(());
            }
            other => bounded(std::future::ready(other.unwrap_or(Err(ImapError::ConnectionLost)))).await?,
        }
        let (wait, _stop) = idle.wait_with_timeout(self.idle_wait);
        // async-imap repart de zéro à chaque « je suis là » du serveur : une seconde borne, pour de bon. Rien de neuf alors.
        if let Ok(waited) = timeout(self.idle_wait + self.idle_wait / 2, wait).await {
            bounded(std::future::ready(waited)).await?;
        }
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

impl MailboxArchive for ImapIdleSource {
    fn arrived_before(
        &mut self,
        before: Timestamp,
    ) -> impl Future<Output = Result<(UidValidity, Vec<ImapUid>), SourceError>> + Send {
        self.arrived_before_now(before)
    }
    fn archive(
        &mut self,
        uid_validity: UidValidity,
        uids: &[ImapUid],
    ) -> impl Future<Output = Result<(), SourceError>> + Send {
        self.archive_now(uid_validity, uids)
    }
}

impl SentLookup for ImapIdleSource {
    fn has_message_id(&mut self, id: &SentMessageId) -> impl Future<Output = Result<bool, SourceError>> + Send {
        self.has_message_id_now(id)
    }
}

impl SentDeposit for ImapIdleSource {
    fn deposit_sent(
        &mut self,
        id: &SentMessageId,
        raw: &[u8],
    ) -> impl Future<Output = Result<Deposited, SourceError>> + Send {
        self.deposit_sent_now(id, raw)
    }
}
