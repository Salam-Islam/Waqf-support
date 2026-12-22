//! Rapprochement permanent (P2-T10b, EMAIL §4.7) : une fois par jour et par boîte activée, la tâche liste la boîte IMAP
//! (réception, et indésirables quand le dossier est réglé) sur la période et la compare au registre des emails reçus.
//! Un email de la boîte que la relève a dépassé sans l'inscrire, un email stocké resté sans issue, un email rejeté ou
//! refusé sont des écarts ; un rapport impossible aussi est une alerte. En service en marche parallèle comme après la
//! bascule. Les journaux ne citent que l'identifiant de la boîte et des nombres.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use domain::limits::{RECONCILE_PERIOD, RECONCILE_POLL_INTERVAL};
use domain::mailbox::{MailFolder, SourceError};
use domain::ports::{Clock, MailboxListing};
use domain::timestamp::Timestamp;
use sqlx::PgPool;
use store::conversation::RepoError;
use store::mailboxes::MailboxConfig;
use store::reconcile::{self, Found};

use crate::pass_log;
use crate::reception::Pause;

#[derive(Debug, thiserror::Error)]
pub enum ReconcileError {
    #[error(transparent)]
    Store(#[from] RepoError),
    #[error(transparent)]
    Mailboxes(#[from] store::mailboxes::MailboxError),
}

/// Nom rendu par la sonde interne `/tasksz` quand le dernier rapport d'une boîte porte des écarts.
pub const GAP: &str = "rapprochement_ecart";
/// Nom rendu quand le dernier rapport d'une boîte est impossible, ou que la tâche n'a pas pu faire son passage.
pub const BROKEN: &str = "rapprochement_en_panne";

/// Bilan d'un passage.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pass {
    /// Rapports écrits à ce passage.
    pub reports: u32,
    /// Verdict des derniers rapports de chaque boîte activée.
    pub latest: reconcile::Latest,
    /// Rapports de plus de `RECONCILE_KEEP` supprimés à ce passage (leurs écarts avec eux).
    pub purged: u64,
}

/// Un passage : purge des vieux rapports, rapport de chaque boîte dont c'est l'heure, puis verdict. `connect` ouvre la
/// source IMAP d'une boîte (secret relu à chaque rapport). La panne d'une boîte n'empêche pas le rapport des autres.
pub async fn pass<L, F, C>(pool: &PgPool, connect: F, clock: &C) -> Result<Pass, ReconcileError>
where
    L: MailboxListing + Send,
    F: Fn(&MailboxConfig) -> Result<L, SourceError>,
    C: Clock,
{
    let start = clock.now();
    let mut done = Pass { purged: reconcile::purge(pool, start).await?, ..Pass::default() };
    let due = reconcile::due(pool, start).await?;
    if !due.is_empty() {
        // Borné : `enabled` et `due` rendent au plus `MAX_MAILBOXES` boîtes.
        for mailbox in store::mailboxes::enabled(pool).await? {
            if !due.contains(&mailbox.id) {
                continue;
            }
            let now = clock.now();
            let found = report(pool, &connect, &mailbox, now).await?;
            match &found {
                Ok(found) if found.gaps() > 0 => tracing::error!(
                    mailbox = %mailbox.id,
                    missing = found.missing.len(),
                    unprocessed = found.registry.unprocessed.0,
                    refused = found.registry.refused.0,
                    "rapprochement : écart entre la boîte et le registre des emails reçus"
                ),
                Ok(_) => {}
                Err(code) => tracing::error!(mailbox = %mailbox.id, code, "rapprochement impossible pour une boîte"),
            }
            reconcile::record(pool, mailbox.id, now, &found).await?;
            done.reports += 1;
        }
    }
    done.latest = reconcile::latest(pool, clock.now()).await?;
    Ok(done)
}

/// Le rapport d'une boîte : chaque dossier listé puis comparé, puis les écarts du registre. Erreur de la boîte : le code
/// court du rapport impossible. Erreur de la base : rendue telle quelle (le passage s'arrête).
async fn report<L, F>(
    pool: &PgPool,
    connect: &F,
    mailbox: &MailboxConfig,
    now: Timestamp,
) -> Result<Result<Found, &'static str>, RepoError>
where
    L: MailboxListing + Send,
    F: Fn(&MailboxConfig) -> Result<L, SourceError>,
{
    let since = now.checked_sub(RECONCILE_PERIOD).map_err(|_| RepoError::Corrupt)?;
    let mut source = match connect(mailbox) {
        Ok(source) => source,
        Err(error) => return Ok(Err(error.code())),
    };
    let mut folders = vec![MailFolder::Inbox];
    if mailbox.junk_folder.is_some() {
        folders.push(MailFolder::Junk);
    }
    let mut found = Found::default();
    for folder in folders {
        let listing = match source.list_since(folder, since).await {
            Ok(listing) => listing,
            Err(error) => return Ok(Err(error.code())),
        };
        let compared = reconcile::compare_folder(pool, mailbox.id, folder, &listing).await?;
        let listed = u32::try_from(listing.emails.len()).map_err(|_| RepoError::Corrupt)?;
        found.listed = found.listed.saturating_add(listed);
        found.pending = found.pending.saturating_add(compared.pending);
        found.missing.extend(compared.missing.into_iter().map(|uid| (folder, listing.uid_validity, uid)));
    }
    found.registry = reconcile::registry_gaps(pool, mailbox.id, now).await?;
    Ok(Ok(found))
}

/// Dernier verdict publié par la tâche : boîtes avec écarts, et panne (rapport impossible, ou passage impossible). En
/// mémoire seulement ; il est relu en base à chaque passage, donc juste après un redémarrage.
#[derive(Debug, Default)]
pub struct Verdict {
    gaps: AtomicU32,
    broken: AtomicBool,
}

impl Verdict {
    pub fn set(&self, latest: reconcile::Latest) {
        self.gaps.store(latest.with_gaps, Ordering::Relaxed);
        self.broken.store(latest.failed > 0, Ordering::Relaxed);
    }

    /// Passage impossible : le nombre de boîtes avec écarts reste le dernier connu.
    pub fn set_broken(&self) {
        self.broken.store(true, Ordering::Relaxed);
    }

    pub fn gaps(&self) -> u32 {
        self.gaps.load(Ordering::Relaxed)
    }

    pub fn broken(&self) -> bool {
        self.broken.load(Ordering::Relaxed)
    }
}

/// La tâche : un passage, le verdict publié, une pause de `RECONCILE_POLL_INTERVAL`, jusqu'à l'arrêt.
pub async fn run<L, F, C, P>(pool: &PgPool, connect: F, clock: &C, verdict: &Verdict, pause: &mut P)
where
    L: MailboxListing + Send,
    F: Fn(&MailboxConfig) -> Result<L, SourceError>,
    C: Clock,
    P: Pause,
{
    loop {
        let timed = pass_log::start("rapprochement");
        match pass(pool, &connect, clock).await {
            Ok(done) => {
                verdict.set(done.latest);
                timed.done(u64::from(done.reports));
            }
            Err(error) => {
                tracing::error!(%error, "rapprochement en panne : passage impossible, nouvel essai");
                verdict.set_broken();
                timed.failed(0);
            }
        }
        if !pause.pause(RECONCILE_POLL_INTERVAL).await {
            return;
        }
    }
}
