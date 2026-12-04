//! P1-T1 : contrat d'`InboundMailSource` (`contract`), vérifié sur `MemorySource` ; les mêmes cas sont rejoués sur
//! `ImapIdleSource` et Dovecot (`imap_dovecot.rs`). Ici en plus : ce qu'un vrai serveur ne permet pas de provoquer
//! (renumérotation, taille mensongère, panne).

mod contract;

use domain::limits;
use domain::mailbox::{Fetched, ImapUid, MailCursor, MailFolder, SourceError, UidValidity};
use domain::ports::InboundMailSource;
use mail::MemorySource;

use contract::{TestResult, uids};

fn validity(n: u32) -> Result<UidValidity, &'static str> {
    UidValidity::new(n).ok_or("UIDVALIDITY nulle")
}

#[tokio::test]
async fn ac_p1_t1_fetch_never_marks_seen() -> TestResult {
    contract::fetch_never_marks_seen(&mut MemorySource::new(validity(7)?)).await
}

#[tokio::test]
async fn ac_p1_t1_resume_from_cursor() -> TestResult {
    contract::resume_from_cursor(&mut MemorySource::new(validity(7)?)).await
}

/// UIDVALIDITY changée : les anciens UID ne valent plus rien, la relève repart du début et `\Seen` est refusé.
#[tokio::test]
async fn ac_p1_t1_uid_validity_change_refetches_all() -> TestResult {
    let mut source = MemorySource::new(validity(7)?);
    for n in 0..3 {
        source.deliver(MailFolder::Inbox, vec![n])?;
    }
    source.renumber(MailFolder::Inbox, validity(8)?);
    let old = MailCursor { uid_validity: validity(7)?, last_uid: 3 };
    let batch = source.fetch(MailFolder::Inbox, Some(old)).await?;
    assert_eq!((batch.uid_validity(), uids(batch.items())), (validity(8)?, vec![1, 2, 3]));
    let first = ImapUid::new(1).ok_or("UID nul")?;
    assert_eq!(source.mark_seen(MailFolder::Inbox, validity(7)?, first).await, Err(SourceError::UidValidityMismatch));
    assert_eq!(source.is_seen(MailFolder::Inbox, first), Some(false));
    Ok(())
}

#[tokio::test]
async fn ac_p1_t1_junk_folder_fetched() -> TestResult {
    contract::junk_folder_fetched(&mut MemorySource::new(validity(7)?)).await
}

#[tokio::test]
async fn ac_p1_t1_fetch_batch_bounded_by_source() -> TestResult {
    contract::fetch_batch_bounded_by_source(&mut MemorySource::new(validity(7)?)).await
}

/// Condition D de l'architecte : trop gros annoncé, jamais chargé ; petit annoncé mais gros en vrai (serveur menteur),
/// lecture arrêtée à la limite + 1 octet et `TooLarge`.
#[tokio::test]
async fn ac_p1_t1_oversized_never_loaded() -> TestResult {
    let mut source = MemorySource::new(validity(7)?);
    let over = limits::MAX_RAW_EMAIL_BYTES + 1;
    let announced = source.deliver_announcing(MailFolder::Inbox, vec![], u64::try_from(over)?)?;
    let liar = source.deliver_announcing(MailFolder::Inbox, vec![0; over + 1000], 10)?;
    let batch = source.fetch(MailFolder::Inbox, None).await?;
    let too_large = u64::try_from(over)?;
    assert_eq!(
        batch.items(),
        [Fetched::TooLarge { uid: announced, size: too_large }, Fetched::TooLarge { uid: liar, size: too_large }]
    );
    Ok(())
}

#[tokio::test]
async fn ac_p1_t1_source_down_reports_unavailable() -> TestResult {
    let mut source = MemorySource::new(validity(7)?);
    let uid = source.deliver(MailFolder::Inbox, vec![1])?;
    source.set_unavailable(true);
    assert_eq!(source.fetch(MailFolder::Inbox, None).await, Err(SourceError::Unavailable));
    assert_eq!(source.mark_seen(MailFolder::Inbox, validity(7)?, uid).await, Err(SourceError::Unavailable));
    assert_eq!(source.wait_for_new(MailFolder::Inbox).await, Err(SourceError::Unavailable));
    Ok(())
}
