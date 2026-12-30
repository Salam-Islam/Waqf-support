//! Tâche `archivage` (P2-T16, EMAIL §4.8) : range dans le dossier d'archives de la boîte les emails de la réception plus
//! vieux que la durée réglée (`mailbox_archive_months`, relue à chaque passage). Rien n'est supprimé, et un email que
//! l'application n'a pas fini de traiter ne bouge pas. Les journaux ne citent que l'identifiant de la boîte et des nombres.

use std::time::Duration;

use domain::ids::MailboxId;
use domain::limits::{MAILBOX_ARCHIVE_BATCH, MAILBOX_ARCHIVE_BUDGET, MAILBOX_ARCHIVE_PASS_MAX, MAILBOX_ARCHIVE_PERIOD};
use domain::mailbox::SourceError;
use domain::ports::{Clock, MailboxArchive};
use domain::timestamp::Timestamp;
use sqlx::PgPool;
use store::conversation::RepoError;
use store::mail_archive;
use store::mailboxes::MailboxConfig;
use store::service_settings::Live;

use crate::pass_log::{self, Task};
use crate::reception::Pause;

#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
    #[error(transparent)]
    Store(#[from] RepoError),
    #[error(transparent)]
    Mailboxes(#[from] store::mailboxes::MailboxError),
}

/// Bilan d'un passage : emails rangés, et boîtes où c'était impossible.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pass {
    pub moved: u64,
    pub failed: Vec<(MailboxId, SourceError)>,
}

/// Le budget d'un passage est-il dépassé ?
fn spent(clock: &impl Clock, start: Timestamp) -> bool {
    clock.now().duration_since(start).is_some_and(|spent| spent > MAILBOX_ARCHIVE_BUDGET)
}

/// Un passage sur chaque boîte en service. `keep` : l'âge à partir duquel un email est rangé. La panne d'une boîte
/// n'arrête pas les autres.
pub async fn pass<A, F, C>(pool: &PgPool, connect: F, keep: Duration, clock: &C) -> Result<Pass, ArchiveError>
where
    A: MailboxArchive + Send,
    F: Fn(&MailboxConfig) -> Result<A, SourceError>,
    C: Clock,
{
    let (start, mut done) = (clock.now(), Pass::default());
    // Avant 1970 : aucun email n'est si vieux.
    let Ok(before) = start.checked_sub(keep) else { return Ok(done) };
    let ids = mail_archive::mailboxes(pool).await?;
    let enabled = store::mailboxes::enabled(pool).await?;
    for mailbox in ids.iter().filter_map(|id| enabled.iter().find(|mailbox| mailbox.id == *id)) {
        if spent(clock, start) {
            break;
        }
        let tidied = match connect(mailbox) {
            Ok(mut source) => tidy(pool, &mut source, mailbox.id, before, (clock, start), &mut done.moved).await?,
            Err(error) => Err(error),
        };
        if let Err(error) = tidied {
            done.failed.push((mailbox.id, error));
        }
    }
    Ok(done)
}

/// Une boîte, lot par lot. Un lot refusé reste dans la réception et n'arrête pas les suivants ; au second refus, la boîte
/// attend le passage suivant. Erreur de la boîte : rendue à l'intérieur ; erreur de la base : le passage s'arrête.
async fn tidy<A: MailboxArchive>(
    pool: &PgPool,
    source: &mut A,
    mailbox: MailboxId,
    before: Timestamp,
    (clock, start): (&impl Clock, Timestamp),
    moved: &mut u64,
) -> Result<Result<(), SourceError>, RepoError> {
    let (validity, old) = match source.arrived_before(before).await {
        Ok(found) => found,
        Err(error) => return Ok(Err(error)),
    };
    let (mut left, mut outcome) = (MAILBOX_ARCHIVE_PASS_MAX, Ok(()));
    // Les emails non traités restent dans la réception et reviennent à chaque passage : ils ne comptent pas dans `left`.
    for listed in old.chunks(MAILBOX_ARCHIVE_BATCH) {
        if left == 0 || spent(clock, start) {
            break;
        }
        let mut ready = mail_archive::settled(pool, mailbox, validity, listed).await?;
        ready.truncate(left);
        if ready.is_empty() {
            continue;
        }
        match source.archive(validity, &ready).await {
            Ok(()) => {}
            Err(SourceError::MoveRefused) if outcome.is_ok() => {
                outcome = Err(SourceError::MoveRefused);
                continue;
            }
            Err(error) => return Ok(Err(error)),
        }
        left = left.saturating_sub(ready.len());
        *moved = moved.saturating_add(pass_log::count(ready.len()));
    }
    Ok(outcome)
}

/// La tâche : un passage par `MAILBOX_ARCHIVE_PERIOD`, jusqu'à l'arrêt. Réglage à « jamais » : la boîte n'est pas ouverte.
/// Une panne qui dure ne s'écrit qu'une fois, jusqu'à ce que la boîte réussisse ou change de panne.
pub async fn run<A, F, C, P>(pool: &PgPool, live: &Live, connect: F, clock: &C, pause: &mut P)
where
    A: MailboxArchive + Send,
    F: Fn(&MailboxConfig) -> Result<A, SourceError>,
    C: Clock,
    P: Pause,
{
    let mut known = Vec::new();
    loop {
        let work = async {
            match live.reload(pool).await?.settings.kept.mailbox_archive() {
                Some(keep) => pass(pool, &connect, keep, clock).await,
                None => Ok(Pass::default()),
            }
        };
        let (timed, done) = pass_log::watch(Task::MailArchive, work).await;
        match done {
            Ok(done) => {
                for (mailbox, error) in done.failed.iter().filter(|failed| !known.contains(*failed)) {
                    let code = error.code();
                    tracing::warn!(%mailbox, code, "archivage impossible pour une boîte : ses vieux emails restent dans la réception");
                }
                known = done.failed;
                timed.done(done.moved);
            }
            Err(error) => {
                tracing::warn!(%error, "archivage de la boîte interrompu, nouvel essai");
                timed.failed(0);
            }
        }
        if !pause.pause(MAILBOX_ARCHIVE_PERIOD).await {
            return;
        }
    }
}
