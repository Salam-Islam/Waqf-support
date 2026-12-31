//! Job de réception (P1-T2, F-MAIL-IN-2) : relever un lot, borner chaque email, écrire le brut, inscrire le lot au
//! registre en **une** transaction, et seulement après son COMMIT poser `\Seen` sur les emails stockés. Une panne à
//! n'importe quelle étape fait relire le lot : l'idempotence (empreinte, UID) écarte les doublons. Les rejetés restent
//! non lus sur le serveur, pour qu'un humain les voie, sans réponse automatique (pas de rétrodiffusion).
//! La boucle est branchée dans `app` avec `ImapIdleSource` (P1-T1b).

use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use domain::ids::MailboxId;
use domain::limits;
use domain::mailbox::{Fetched, MailFolder, RejectReason, SourceError, check_raw_email};
use domain::ports::{BlobError, BlobStore, InboundMailSource, RawSha256};
use mail::SecretRef;
use sqlx::PgPool;
use store::inbound::{self, InboundError, Outcome, Recorded};
use store::mailboxes::{self, MailboxConfig, MailboxError};
use tokio::task::JoinSet;

use crate::supervise::Exit;

/// Échec d'une relève. Ne contient ni adresse ni contenu d'email.
#[derive(Debug, thiserror::Error)]
pub enum IngestError {
    #[error(transparent)]
    Source(#[from] SourceError),
    #[error(transparent)]
    Blob(#[from] BlobError),
    #[error(transparent)]
    Store(#[from] InboundError),
}

impl From<sqlx::Error> for IngestError {
    fn from(error: sqlx::Error) -> Self {
        Self::Store(InboundError::from(error))
    }
}

/// Nom rendu par la sonde interne `/tasksz` quand le dossier des indésirables d'une boîte est introuvable (EMAIL §2).
pub const JUNK_MISSING: &str = "indesirables_introuvables";

/// Les boîtes dont le dossier des indésirables manque, publiées par leur relève, en mémoire seulement.
#[derive(Debug, Default)]
pub struct Verdict(Mutex<Vec<MailboxId>>);

impl Verdict {
    pub fn set(&self, mailbox: MailboxId, missing: bool) {
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        known.retain(|other| *other != mailbox);
        known.extend(missing.then_some(mailbox));
    }

    /// Une relance relit les boîtes activées : celle qui ne l'est plus ne doit pas garder l'alerte levée.
    fn clear(&self) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }

    pub fn raised(&self) -> bool {
        !self.0.lock().unwrap_or_else(PoisonError::into_inner).is_empty()
    }
}

/// Bilan d'une relève : emails relevés, et lignes nouvelles au registre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub fetched: usize,
    pub recorded: u64,
}

/// Attente entre deux cycles. Production : sommeil interrompu par l'arrêt (P1-T1b) ; tests : pause simulée.
pub trait Pause {
    /// Attend `delay` ; `false` si l'arrêt est demandé.
    fn pause(&mut self, delay: Duration) -> impl Future<Output = bool> + Send;

    /// L'arrêt est-il demandé ? Lu entre deux éléments d'un lot : celui en cours finit, le suivant ne commence pas.
    fn stopping(&self) -> bool {
        false
    }
}

/// Écrit le brut hors de la boucle asynchrone (le stockage est bloquant).
async fn put<B: BlobStore + Clone + Send + 'static>(blobs: &B, raw: Vec<u8>) -> Result<RawSha256, BlobError> {
    let blobs = blobs.clone();
    tokio::task::spawn_blocking(move || blobs.put(&raw)).await.unwrap_or(Err(BlobError::Unavailable))
}

/// Une relève d'un dossier, de son curseur jusqu'au COMMIT puis `\Seen`.
pub async fn ingest_once<S, B>(
    source: &mut S,
    blobs: &B,
    pool: &PgPool,
    mailbox: MailboxId,
    folder: MailFolder,
) -> Result<Progress, IngestError>
where
    S: InboundMailSource,
    B: BlobStore + Clone + Send + 'static,
{
    let cursor = inbound::cursor(pool, mailbox, folder).await?;
    let batch = source.fetch(folder, cursor).await?;
    let mut records = Vec::with_capacity(batch.items().len());
    for item in batch.items() {
        records.push(match item {
            Fetched::TooLarge { uid, size } => {
                Recorded { uid: *uid, size: *size, outcome: Outcome::Rejected(RejectReason::TooLarge) }
            }
            Fetched::Unreadable { uid } => {
                let uid_validity = batch.uid_validity().get();
                tracing::error!(%mailbox, ?folder, uid_validity, uid = uid.get(), "email présent dans la boîte mais jamais rendu par le serveur : dépassé, à lire dans la messagerie");
                Recorded { uid: *uid, size: 0, outcome: Outcome::Unreadable }
            }
            Fetched::Message { uid, raw } => {
                let outcome = match check_raw_email(raw) {
                    Err(reason) => Outcome::Rejected(reason),
                    Ok(()) => Outcome::Stored(put(blobs, raw.clone()).await?),
                };
                Recorded { uid: *uid, size: u64::try_from(raw.len()).unwrap_or(u64::MAX), outcome }
            }
        });
    }
    let mut tx = pool.begin().await?;
    let recorded = inbound::record_batch(&mut tx, mailbox, folder, batch.uid_validity(), &records).await?;
    tx.commit().await?;
    for record in records.iter().filter(|r| matches!(r.outcome, Outcome::Stored(_))) {
        if let Err(error) = source.mark_seen(folder, batch.uid_validity(), record.uid).await {
            // Sans gravité : l'email est inscrit ; relu plus tard, il sera écarté par l'idempotence.
            tracing::warn!(%error, %mailbox, "\\Seen non posé");
        }
    }
    Ok(Progress { fetched: records.len(), recorded })
}

/// Délai avant le cycle suivant : le minimum après un succès ; après un échec, il double, jusqu'au maximum.
#[derive(Debug)]
struct Backoff {
    next_failure: Duration,
}

impl Backoff {
    fn after(&mut self, ok: bool) -> Duration {
        if ok {
            self.next_failure = limits::INGEST_MIN_POLL_INTERVAL;
            return limits::INGEST_MIN_POLL_INTERVAL;
        }
        let delay = self.next_failure;
        self.next_failure = delay.saturating_mul(2).min(limits::INGEST_MAX_BACKOFF);
        delay
    }
}

/// Un dossier dont la relève est arrêtée, pourquoi, et quand le journal l'a dit.
type Stuck = (MailFolder, SourceError, Instant);

/// Ce que le journal doit dire de ce dossier : une cause nouvelle, ou dite il y a plus de `INGEST_STUCK_REMINDER`.
fn news(stuck: &mut Vec<Stuck>, folder: MailFolder, error: Option<SourceError>, now: Instant) -> Option<SourceError> {
    let recent = |at: Instant| now.duration_since(at) < limits::INGEST_STUCK_REMINDER;
    if stuck.iter().any(|(f, known, at)| *f == folder && Some(*known) == error && recent(*at)) {
        return None;
    }
    stuck.retain(|(other, ..)| *other != folder);
    stuck.extend(error.map(|error| (folder, error, now)));
    error
}

/// Un cycle : chaque dossier relevé jusqu'à un lot vide (au plus `INGEST_MAX_BATCHES_PER_CYCLE` lots), puis attente
/// du nouveau dans la réception. Un email que le serveur ne rend pas n'arrête que son dossier, un dossier
/// des indésirables introuvable aussi : l'autre est relevé, et ce dossier est réessayé au cycle suivant. `stuck` garde les dossiers arrêtés : une ligne au journal quand cela
/// change, puis une fois par jour, pas à chaque cycle.
async fn cycle<S, B>(
    source: &mut S,
    blobs: &B,
    pool: &PgPool,
    mailbox: &MailboxConfig,
    missing: &Verdict,
    stuck: &mut Vec<Stuck>,
) -> Result<(), IngestError>
where
    S: InboundMailSource,
    B: BlobStore + Clone + Send + 'static,
{
    let junk = mailbox.junk_folder.as_ref().map(|_| MailFolder::Junk);
    for folder in [Some(MailFolder::Inbox), junk].into_iter().flatten() {
        let mut now = None;
        for _ in 0..limits::INGEST_MAX_BATCHES_PER_CYCLE {
            match ingest_once(source, blobs, pool, mailbox.id, folder).await {
                Ok(progress) if progress.fetched == 0 => break,
                Ok(_) => {}
                Err(IngestError::Source(error @ (SourceError::Unreadable | SourceError::Blocked))) => {
                    now = Some(error);
                    break;
                }
                // Renommé, ou refusé un instant (tout refus du serveur a ce nom) : la réception garde son attente IDLE.
                Err(IngestError::Source(error @ SourceError::FolderMissing)) if folder == MailFolder::Junk => {
                    now = Some(error);
                    break;
                }
                Err(error) => return Err(error),
            }
        }
        if folder == MailFolder::Junk {
            missing.set(mailbox.id, now == Some(SourceError::FolderMissing));
        }
        match news(stuck, folder, now, Instant::now()) {
            Some(error @ SourceError::Blocked) => {
                tracing::error!(%error, mailbox = %mailbox.id, ?folder, "relève bloquée : à lire dans la messagerie, et prévenir l'hébergeur");
            }
            Some(error @ SourceError::FolderMissing) => {
                tracing::error!(%error, mailbox = %mailbox.id, ?folder, "dossier non relevé : vérifier son nom chez l'hébergeur");
            }
            Some(error) => tracing::warn!(%error, mailbox = %mailbox.id, ?folder, "relève en attente d'un email"),
            None => {}
        }
    }
    Ok(source.wait_for_new(MailFolder::Inbox).await?)
}

/// Relève une boîte jusqu'à l'arrêt, seulement en tenant son verrou de relève (une autre instance qui le tient relève
/// à sa place). Toujours au moins `INGEST_MIN_POLL_INTERVAL` entre deux cycles, même si la source rend la main tout de
/// suite ; en panne, attente croissante bornée. Les erreurs sont journalisées sans donnée. `missing` : le témoin du
/// dossier des indésirables, tenu tant que cette boîte est relevée d'ici.
pub async fn run<S, B, P>(
    source: &mut S,
    blobs: &B,
    pool: &PgPool,
    mailbox: &MailboxConfig,
    missing: &Verdict,
    pause: &mut P,
) where
    S: InboundMailSource,
    B: BlobStore + Clone + Send + 'static,
    P: Pause,
{
    let mut backoff = Backoff { next_failure: limits::INGEST_MIN_POLL_INTERVAL };
    let mut lock: Option<inbound::IngestLock> = None;
    let mut stuck = Vec::new();
    loop {
        // Verrou perdu sans qu'on le lâche (connexion coupée) : une autre instance a pu le prendre, on le redemande.
        if let Some(held) = lock.as_mut()
            && !held.held().await
        {
            tracing::warn!(mailbox = %mailbox.id, "verrou de relève perdu");
            lock = None;
        }
        if lock.is_none() {
            lock = inbound::try_lock_ingest(pool, mailbox.id).await.unwrap_or_else(|error| {
                tracing::warn!(%error, mailbox = %mailbox.id, "verrou de relève indisponible");
                None
            });
        }
        let result = match lock {
            Some(_) => cycle(source, blobs, pool, mailbox, missing, &mut stuck).await,
            None => {
                missing.set(mailbox.id, false);
                Ok(())
            }
        };
        if let Err(error) = &result {
            tracing::warn!(%error, mailbox = %mailbox.id, "relève en échec");
        }
        if !pause.pause(backoff.after(result.is_ok())).await {
            if let Some(held) = lock
                && let Err(error) = held.release().await
            {
                tracing::warn!(%error, "verrou de relève lâché à la fermeture de la connexion");
            }
            return;
        }
    }
}

/// Relève toutes les boîtes activées jusqu'à l'arrêt (P1-T1d), une tâche par boîte. Leurs réglages sont relus toutes les
/// `MAILBOX_RELOAD_INTERVAL` (P2-T38c) : ajoutée, changée ou arrêtée à l'écran, une boîte est prise en compte sans redémarrer. Base injoignable : nouvel essai
/// après une attente bornée. Chaque secret est revérifié juste avant le lancement : un secret refusé est journalisé par
/// son seul nom et sa boîte est réessayée toutes les `INGEST_MAX_BACKOFF`, sans gêner les autres (si aucune boîte n'a pu
/// être relevée : `Exit::Failed`, la surveillance relance tout). Boîtes incohérentes, trop nombreuses ou
/// en XOAUTH2, ou dossier des blobs absent : aucune relève, une erreur au journal, et `Exit::Failed` (la surveillance
/// réessaiera). Aucune boîte activée : on attend la première.
pub async fn ingest_all<S, B, P>(
    pool: &PgPool,
    blobs: Option<B>,
    credentials: Option<&Path>,
    connect: impl Fn(&MailboxConfig, SecretRef) -> Result<S, SourceError>,
    missing: &Arc<Verdict>,
    pause: P,
) -> Exit
where
    S: InboundMailSource + Send + 'static,
    B: BlobStore + Clone + Send + Sync + 'static,
    P: Pause + Clone + Send + 'static,
{
    ingest_reloading(pool, blobs, credentials, connect, missing, pause, limits::MAILBOX_RELOAD_INTERVAL).await
}

/// [`ingest_all`], avec un autre délai de relecture des réglages (tests).
pub async fn ingest_reloading<S, B, P>(
    pool: &PgPool,
    blobs: Option<B>,
    credentials: Option<&Path>,
    connect: impl Fn(&MailboxConfig, SecretRef) -> Result<S, SourceError>,
    missing: &Arc<Verdict>,
    mut pause: P,
    reload: Duration,
) -> Exit
where
    S: InboundMailSource + Send + 'static,
    B: BlobStore + Clone + Send + Sync + 'static,
    P: Pause + Clone + Send + 'static,
{
    loop {
        if let Some(exit) = ingest_unchanged(pool, &blobs, credentials, &connect, missing, &mut pause, reload).await {
            return exit;
        }
        tracing::info!("réglages des boîtes mail changés : relève reprise avec les nouveaux");
        // Reprises espacées comme deux relèves : des réglages qui changent sans arrêt ne font pas tourner la reprise à vide.
        if !pause.pause(limits::INGEST_MIN_POLL_INTERVAL).await {
            return Exit::Stopped;
        }
    }
}

/// Rend la main quand les boîtes en service, ou leurs réglages, ne sont plus `list`. Attend sans battre : une relève muette
/// reste vue. Une base muette ou des boîtes illisibles ne changent rien à la relève en cours.
async fn changed(pool: &PgPool, list: &[MailboxConfig], reload: Duration) {
    loop {
        tokio::time::sleep(reload).await;
        if mailboxes::enabled(pool).await.is_ok_and(|now| now != list) {
            return;
        }
    }
}

/// La relève des boîtes d'aujourd'hui ; `None` : leurs réglages ont changé, tout est à reprendre.
async fn ingest_unchanged<S, B, P>(
    pool: &PgPool,
    blobs: &Option<B>,
    credentials: Option<&Path>,
    connect: &impl Fn(&MailboxConfig, SecretRef) -> Result<S, SourceError>,
    missing: &Arc<Verdict>,
    pause: &mut P,
    reload: Duration,
) -> Option<Exit>
where
    S: InboundMailSource + Send + 'static,
    B: BlobStore + Clone + Send + Sync + 'static,
    P: Pause + Clone + Send + 'static,
{
    missing.clear();
    let mut backoff = Backoff { next_failure: limits::INGEST_MIN_POLL_INTERVAL };
    let list = loop {
        match mailboxes::enabled(pool).await {
            Ok(list) if !list.is_empty() => break list,
            Ok(_) => {
                if !pause.pause(reload).await {
                    return Some(Exit::Stopped);
                }
            }
            Err(error @ MailboxError::Database { .. }) => {
                tracing::warn!(%error, "boîtes mail illisibles, nouvel essai");
                if !pause.pause(backoff.after(false)).await {
                    return Some(Exit::Stopped);
                }
            }
            Err(error) => {
                tracing::error!(%error, "boîtes mail refusées : aucune relève");
                return Some(Exit::Failed);
            }
        }
    };
    let Some(blobs) = blobs else {
        tracing::error!("blob_dir absent ou refusé : aucune relève");
        return Some(Exit::Failed);
    };
    let open = |mailbox: &MailboxConfig| {
        let dir = credentials.ok_or(SourceError::SecretUnavailable)?;
        let secret = SecretRef::check(mailbox.secret_ref.clone(), dir).map_err(|_| SourceError::SecretUnavailable)?;
        connect(mailbox, secret)
    };
    let mut tasks = JoinSet::new();
    // Boîtes pas encore relevées : toutes, puis celles au secret refusé, réessayées à intervalle fixe.
    let (mut waiting, mut retrying) = (list.clone(), false);
    let mut changed = std::pin::pin!(changed(pool, &list, reload));
    loop {
        let mut refused = Vec::new();
        for mailbox in waiting {
            let Ok(mut source) = open(&mailbox) else {
                if !retrying {
                    let name = mailbox.secret_ref.as_str();
                    tracing::error!(mailbox = %mailbox.id, secret = name, "secret ou source refusés : boîte non relevée, réessayée");
                }
                refused.push(mailbox);
                continue;
            };
            if retrying {
                tracing::info!(mailbox = %mailbox.id, "secret corrigé : boîte relevée");
            }
            if mailbox.authserv_id.is_none() {
                tracing::warn!(mailbox = %mailbox.id, "authserv_id absent : authentification des emails inconnue");
            }
            let (blobs, pool, missing, mut pause) = (blobs.clone(), pool.clone(), Arc::clone(missing), pause.clone());
            tasks.spawn(async move { run(&mut source, &blobs, &pool, &mailbox, &missing, &mut pause).await });
        }
        if tasks.is_empty() {
            // Toutes les boîtes ont été refusées (déjà journalisé) : ce n'est pas un arrêt, la surveillance réessaiera.
            return Some(Exit::Failed);
        }
        (waiting, retrying) = (refused, true);
        // Une relève ne rend la main qu'à l'arrêt : les autres finissent alors leur cycle. Si l'une meurt (panique), on rend
        // `Failed` : en quittant, le `JoinSet` interrompt les autres, et la surveillance relance la relève de toutes les boîtes.
        loop {
            tokio::select! {
                ended = tasks.join_next() => match ended {
                    Some(Ok(())) => waiting.clear(),
                    Some(Err(_)) => {
                        tracing::error!("relève d'une boîte interrompue (panique)");
                        return Some(Exit::Failed);
                    }
                    None => return Some(Exit::Stopped),
                },
                () = &mut changed => {
                    // Un email à moitié relevé n'est pas inscrit : la reprise le relit depuis son curseur.
                    tasks.shutdown().await;
                    return None;
                }
                again = pause.pause(limits::INGEST_MAX_BACKOFF), if !waiting.is_empty() => {
                    if again {
                        break;
                    }
                    waiting.clear();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un dossier arrêté se dit une fois, puis une fois par jour, et de nouveau si la cause change.
    #[test]
    fn ac_p1_t2_stuck_folder_repeated_once_a_day() {
        let (start, mut stuck) = (Instant::now(), Vec::new());
        let mut said =
            |folder, error, hours| news(&mut stuck, folder, Some(error), start + Duration::from_hours(hours)).is_some();
        assert!(said(MailFolder::Inbox, SourceError::Unreadable, 0));
        assert!(!said(MailFolder::Inbox, SourceError::Unreadable, 1));
        assert!(said(MailFolder::Inbox, SourceError::Blocked, 1));
        assert!(said(MailFolder::Junk, SourceError::Blocked, 2));
        assert!(!said(MailFolder::Inbox, SourceError::Blocked, 24));
        assert!(said(MailFolder::Inbox, SourceError::Blocked, 25));
        assert!(!said(MailFolder::Inbox, SourceError::Blocked, 26));
        // Réparé puis arrêté de nouveau : c'est nouveau.
        assert_eq!(news(&mut stuck, MailFolder::Inbox, None, start), None);
        assert!(news(&mut stuck, MailFolder::Inbox, Some(SourceError::Blocked), start).is_some());
    }
}
