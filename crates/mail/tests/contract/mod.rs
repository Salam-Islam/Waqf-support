//! Contrat d'`InboundMailSource`, commun à toutes les sources : `MemorySource` (`memory_source.rs`) et `ImapIdleSource`
//! sur un vrai serveur IMAP (`imap_dovecot.rs`). Chaque cas ne connaît que le port et une boîte de test.

use std::future::{Future, ready};

use domain::limits;
use domain::mailbox::{Fetched, ImapUid, MailCursor, MailFolder};
use domain::ports::InboundMailSource;
use mail::MemorySource;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;
pub type Error = Box<dyn std::error::Error>;

/// Une source dont le test peut remplir la boîte et lire les drapeaux, comme le ferait un humain dans son webmail.
pub trait TestMailbox {
    type Source: InboundMailSource;
    fn source(&mut self) -> &mut Self::Source;
    fn deposit(&mut self, folder: MailFolder, raw: Vec<u8>) -> impl Future<Output = Result<ImapUid, Error>>;
    fn seen(&mut self, folder: MailFolder, uid: ImapUid) -> impl Future<Output = Result<Option<bool>, Error>>;
}

impl TestMailbox for MemorySource {
    type Source = Self;
    fn source(&mut self) -> &mut Self {
        self
    }
    fn deposit(&mut self, folder: MailFolder, raw: Vec<u8>) -> impl Future<Output = Result<ImapUid, Error>> {
        ready(self.deliver(folder, raw).map_err(Error::from))
    }
    fn seen(&mut self, folder: MailFolder, uid: ImapUid) -> impl Future<Output = Result<Option<bool>, Error>> {
        ready(Ok(self.is_seen(folder, uid)))
    }
}

pub fn uids(items: &[Fetched]) -> Vec<u32> {
    items.iter().map(|item| item.uid().get()).collect()
}

/// Relever ne marque rien : seul `mark_seen`, appelé après le COMMIT, pose `\Seen`.
pub async fn fetch_never_marks_seen(mailbox: &mut impl TestMailbox) -> TestResult {
    let uid = mailbox.deposit(MailFolder::Inbox, b"Subject: a\r\n\r\nx".to_vec()).await?;
    let batch = mailbox.source().fetch(MailFolder::Inbox, None).await?;
    assert_eq!(batch.items(), [Fetched::Message { uid, raw: b"Subject: a\r\n\r\nx".to_vec() }]);
    assert_eq!(mailbox.seen(MailFolder::Inbox, uid).await?, Some(false));
    // Panne avant le COMMIT : l'email est relu au redémarrage.
    assert_eq!(uids(mailbox.source().fetch(MailFolder::Inbox, None).await?.items()), [uid.get()]);
    mailbox.source().mark_seen(MailFolder::Inbox, batch.uid_validity(), uid).await?;
    assert_eq!(mailbox.seen(MailFolder::Inbox, uid).await?, Some(true));
    Ok(())
}

pub async fn resume_from_cursor(mailbox: &mut impl TestMailbox) -> TestResult {
    let mut deposited = Vec::new();
    for n in 0..3 {
        deposited.push(mailbox.deposit(MailFolder::Inbox, format!("Subject: {n}\r\n\r\nx").into_bytes()).await?.get());
    }
    let uid_validity = mailbox.source().fetch(MailFolder::Inbox, None).await?.uid_validity();
    let (second, third) = (deposited.get(1).copied().ok_or("UID")?, deposited.get(2).copied().ok_or("UID")?);
    let cursor = MailCursor { uid_validity, last_uid: second };
    assert_eq!(uids(mailbox.source().fetch(MailFolder::Inbox, Some(cursor)).await?.items()), [third]);
    let done = MailCursor { uid_validity, last_uid: third };
    assert!(mailbox.source().fetch(MailFolder::Inbox, Some(done)).await?.items().is_empty());
    Ok(())
}

/// Le dossier des indésirables se relève à part, avec son propre curseur (F-MAIL-IN-1).
pub async fn junk_folder_fetched(mailbox: &mut impl TestMailbox) -> TestResult {
    let inbox = mailbox.deposit(MailFolder::Inbox, b"Subject: inbox\r\n\r\nx".to_vec()).await?;
    let junk = mailbox.deposit(MailFolder::Junk, b"Subject: junk\r\n\r\nx".to_vec()).await?;
    let batch = mailbox.source().fetch(MailFolder::Junk, None).await?;
    assert_eq!(batch.items(), [Fetched::Message { uid: junk, raw: b"Subject: junk\r\n\r\nx".to_vec() }]);
    mailbox.source().mark_seen(MailFolder::Junk, batch.uid_validity(), junk).await?;
    assert_eq!(mailbox.seen(MailFolder::Junk, junk).await?, Some(true));
    assert_eq!(mailbox.seen(MailFolder::Inbox, inbox).await?, Some(false));
    Ok(())
}

pub async fn fetch_batch_bounded_by_source(mailbox: &mut impl TestMailbox) -> TestResult {
    let mut last = 0;
    for n in 0..=limits::INGEST_BATCH_MAX_MESSAGES {
        last = mailbox.deposit(MailFolder::Inbox, format!("Subject: {n}\r\n\r\nx").into_bytes()).await?.get();
    }
    let first = mailbox.source().fetch(MailFolder::Inbox, None).await?;
    assert_eq!(first.items().len(), limits::INGEST_BATCH_MAX_MESSAGES);
    let end = first.items().last().map(|item| item.uid().get()).ok_or("lot vide")?;
    let cursor = MailCursor { uid_validity: first.uid_validity(), last_uid: end };
    assert_eq!(uids(mailbox.source().fetch(MailFolder::Inbox, Some(cursor)).await?.items()), [last]);
    Ok(())
}
