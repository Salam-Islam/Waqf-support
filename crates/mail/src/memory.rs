//! `MemorySource` : la source d'emails en mémoire (tests et simulation), qui suit le contrat d'`InboundMailSource`.
//! Ne jamais la construire dans `app` : la production relève une vraie boîte (`ImapIdleSource`, P1-T1b).

use std::future::{Future, ready};

use domain::limits;
use domain::mailbox::{FetchBatch, Fetched, ImapUid, MailCursor, MailFolder, SourceError, UidValidity};
use domain::ports::InboundMailSource;

#[derive(Debug)]
struct Stored {
    uid: ImapUid,
    raw: Vec<u8>,
    /// Taille annoncée par le « serveur » : peut mentir, pour tester la borne de la lecture réelle.
    announced: u64,
    seen: bool,
}

#[derive(Debug)]
struct Folder {
    uid_validity: UidValidity,
    next_uid: u32,
    messages: Vec<Stored>,
}

/// Refus d'un dépôt dans `MemorySource`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MemoryError {
    #[error("source en mémoire pleine")]
    Full,
}

#[derive(Debug)]
pub struct MemorySource {
    inbox: Folder,
    junk: Folder,
    unavailable: bool,
}

impl MemorySource {
    pub fn new(uid_validity: UidValidity) -> Self {
        let folder = || Folder { uid_validity, next_uid: 1, messages: Vec::new() };
        Self { inbox: folder(), junk: folder(), unavailable: false }
    }

    fn folder(&self, folder: MailFolder) -> &Folder {
        match folder {
            MailFolder::Inbox => &self.inbox,
            MailFolder::Junk => &self.junk,
        }
    }

    fn folder_mut(&mut self, folder: MailFolder) -> &mut Folder {
        match folder {
            MailFolder::Inbox => &mut self.inbox,
            MailFolder::Junk => &mut self.junk,
        }
    }

    /// Dépose un email, avec sa taille réelle annoncée.
    pub fn deliver(&mut self, folder: MailFolder, raw: Vec<u8>) -> Result<ImapUid, MemoryError> {
        let announced = u64::try_from(raw.len()).unwrap_or(u64::MAX);
        self.deliver_announcing(folder, raw, announced)
    }

    /// Dépose un email en annonçant une autre taille que la vraie (serveur menteur).
    pub fn deliver_announcing(
        &mut self,
        folder: MailFolder,
        raw: Vec<u8>,
        announced: u64,
    ) -> Result<ImapUid, MemoryError> {
        if self.inbox.messages.len() + self.junk.messages.len() >= limits::MEMORY_SOURCE_MAX_MESSAGES {
            return Err(MemoryError::Full);
        }
        let target = self.folder_mut(folder);
        let uid = ImapUid::new(target.next_uid).ok_or(MemoryError::Full)?;
        target.next_uid = target.next_uid.checked_add(1).ok_or(MemoryError::Full)?;
        target.messages.push(Stored { uid, raw, announced, seen: false });
        Ok(uid)
    }

    /// Le serveur change d'UIDVALIDITY et renumérote ses emails à partir de 1 (RFC 9051 §2.3.1.1).
    pub fn renumber(&mut self, folder: MailFolder, uid_validity: UidValidity) {
        let target = self.folder_mut(folder);
        target.uid_validity = uid_validity;
        target.next_uid = 1;
        for stored in &mut target.messages {
            if let Some(uid) = ImapUid::new(target.next_uid) {
                stored.uid = uid;
                target.next_uid = target.next_uid.saturating_add(1);
            }
        }
    }

    /// `\Seen` posé sur cet email ? `None` s'il n'existe pas.
    pub fn is_seen(&self, folder: MailFolder, uid: ImapUid) -> Option<bool> {
        self.folder(folder).messages.iter().find(|m| m.uid == uid).map(|m| m.seen)
    }

    /// Simule une panne du serveur.
    pub fn set_unavailable(&mut self, unavailable: bool) {
        self.unavailable = unavailable;
    }

    fn fetch_now(&self, folder: MailFolder, after: Option<MailCursor>) -> Result<FetchBatch, SourceError> {
        if self.unavailable {
            return Err(SourceError::Unavailable);
        }
        let source = self.folder(folder);
        let last_uid = match after {
            Some(cursor) if cursor.uid_validity == source.uid_validity => cursor.last_uid,
            _ => 0,
        };
        let mut batch = FetchBatch::new(source.uid_validity);
        for stored in source.messages.iter().filter(|m| m.uid.get() > last_uid) {
            let item = if usize::try_from(stored.announced).map_or(true, |n| n > limits::MAX_RAW_EMAIL_BYTES) {
                Fetched::TooLarge { uid: stored.uid, size: stored.announced }
            } else {
                // Lecture réelle bornée, comme `take(MAX + 1)` sur le flux IMAP : jamais plus que la limite + 1 octet.
                let read = stored.raw.get(..=limits::MAX_RAW_EMAIL_BYTES).unwrap_or(&stored.raw);
                Fetched::Message { uid: stored.uid, raw: read.to_vec() }
            };
            if batch.push(item).is_err() {
                break;
            }
        }
        Ok(batch)
    }
}

impl InboundMailSource for MemorySource {
    fn fetch(
        &mut self,
        folder: MailFolder,
        after: Option<MailCursor>,
    ) -> impl Future<Output = Result<FetchBatch, SourceError>> + Send {
        ready(self.fetch_now(folder, after))
    }

    fn mark_seen(
        &mut self,
        folder: MailFolder,
        uid_validity: UidValidity,
        uid: ImapUid,
    ) -> impl Future<Output = Result<(), SourceError>> + Send {
        if self.unavailable {
            return ready(Err(SourceError::Unavailable));
        }
        let target = self.folder_mut(folder);
        if target.uid_validity != uid_validity {
            return ready(Err(SourceError::UidValidityMismatch));
        }
        if let Some(stored) = target.messages.iter_mut().find(|m| m.uid == uid) {
            stored.seen = true;
        }
        ready(Ok(()))
    }

    fn wait_for_new(&mut self, _folder: MailFolder) -> impl Future<Output = Result<(), SourceError>> + Send {
        ready(if self.unavailable { Err(SourceError::Unavailable) } else { Ok(()) })
    }
}
