//! Tâche `copie_complete` (P2-T13d, SPEC F-GDPR-3) : écrit la copie de toutes les données qu'un propriétaire a demandée, et fait
//! le ménage des copies (`store::full_copies::{review, clean}`) une fois par minute. La demande arrive par la mémoire, avec le droit de la
//! faire ; un arrêt du service l'interrompt, et elle est à refaire avec la clé d'accès.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use domain::ports::{BlobStore, Clock};
use domain::{Timestamp, limits};
use sqlx::PgPool;
use store::audit::AuditExportKey;
use store::full_copies::{self, CopyError, Failure, Order};
use store::full_export::{self, Exported, FullExportError, Guard, Journal};
use tokio::sync::Mutex;
use tokio::sync::mpsc::Receiver;

use crate::pass_log::{self, Task};
use crate::reception::Pause;
use crate::supervise::Exit;

/// Ce dont la tâche a besoin ; se copie à chaque relance.
#[derive(Clone)]
pub struct Copies<B> {
    pub pool: PgPool,
    /// Journal d'audit, au rôle `app_ro` : sans lui, la copie se fait sans journal et la page le dit.
    pub journal: Option<(PgPool, AuditExportKey)>,
    pub blobs: B,
    /// Le dossier des copies (`<blob_dir>/exports`).
    pub root: PathBuf,
    pub free: fn(&Path) -> std::io::Result<u64>,
    pub orders: Arc<Mutex<Receiver<Order>>>,
}

pub async fn run<B, C, P>(copies: Copies<B>, clock: &C, pause: &mut P) -> Exit
where
    B: BlobStore + Clone + Send + 'static,
    C: Clock,
    P: Pause,
{
    let queue = Arc::clone(&copies.orders);
    let mut orders = queue.lock().await;
    loop {
        let (timed, swept) = pass_log::watch(Task::FullExport, tidy(&copies, clock.now())).await;
        match swept {
            Ok(count) => timed.done(count),
            Err(error) => {
                tracing::warn!(%error, "ménage des copies complètes interrompu, nouvel essai");
                timed.failed(0);
            }
        }
        tokio::select! {
            order = orders.recv() => {
                let Some(order) = order else { return Exit::Stopped };
                write(&copies, order, clock, pause).await;
            }
            go = pause.pause(limits::FULL_EXPORT_SWEEP_INTERVAL) => if !go { return Exit::Stopped },
        }
    }
}

async fn tidy<B>(copies: &Copies<B>, now: Timestamp) -> Result<u64, CopyError> {
    // La page dit alors « interrompue », et la demande se refait avec la clé.
    full_copies::interrupt(&mut *copies.pool.acquire().await?, now).await?;
    sweep(copies, now).await
}

/// Ménage des copies, les suppressions sur un fil à part : elles peuvent durer.
async fn sweep<B>(copies: &Copies<B>, now: Timestamp) -> Result<u64, CopyError> {
    let kept = full_copies::review(&mut *copies.pool.acquire().await?, &copies.root, now).await?;
    let root = copies.root.clone();
    let swept = tokio::task::spawn_blocking(move || full_copies::clean(&root, kept.as_deref())).await;
    Ok(swept.map_err(std::io::Error::other)??)
}

/// Écrit une copie et note son issue. Une issue qui n'a pas pu s'écrire : la copie est dite interrompue à un ménage suivant.
async fn write<B, C, P>(copies: &Copies<B>, order: Order, clock: &C, pause: &mut P)
where
    B: BlobStore + Clone + Send + 'static,
    C: Clock,
    P: Pause,
{
    // La copie d'avant part d'abord : supprimée à l'instant, elle tient encore sa place et toutes les données. Si elle résiste,
    // la nouvelle ne se fait pas.
    if let Err(error) = sweep(copies, clock.now()).await {
        tracing::warn!(%error, "ménage avant une copie complète interrompu");
        return settle(copies, &order, Err(Failure::Storage), clock.now()).await;
    }
    let (stop, order, now) = (Arc::new(AtomicBool::new(false)), Arc::new(order), clock.now());
    let (mine, copy, asked) = (copies.clone(), Arc::clone(&order), Arc::clone(&stop));
    let handle = tokio::runtime::Handle::current();
    // Lectures et écritures de fichiers bloquent : sur un fil à part, pour ne gêner ni les pages ni les autres tâches.
    let mut work = tokio::task::spawn_blocking(move || handle.block_on(export(&mine, &copy, &asked, now)));
    let done = loop {
        tokio::select! {
            done = &mut work => break done,
            go = pause.pause(limits::FULL_EXPORT_SWEEP_INTERVAL) => if !go {
                stop.store(true, Ordering::Relaxed);
                break (&mut work).await;
            },
        }
    };
    let outcome = match &done {
        Ok(Ok(done)) => {
            tracing::info!(files = done.files, missing = done.missing, bytes = done.bytes, "copie complète prête");
            Ok(done)
        }
        Ok(Err(error)) => {
            tracing::error!(%error, "copie complète abandonnée");
            Err(Failure::of(error))
        }
        Err(_) => {
            tracing::error!("copie complète abandonnée (panique)");
            Err(Failure::Other)
        }
    };
    settle(copies, &order, outcome, clock.now()).await;
}

async fn settle<B>(copies: &Copies<B>, order: &Order, outcome: Result<&Exported, Failure>, now: Timestamp) {
    let settled = async { full_copies::settle(&mut *copies.pool.acquire().await?, order, outcome, now).await };
    if let Err(error) = settled.await {
        tracing::error!(%error, "issue d'une copie complète non notée");
    }
}

async fn export<B: BlobStore>(
    copies: &Copies<B>,
    order: &Order,
    stop: &AtomicBool,
    now: Timestamp,
) -> Result<Exported, FullExportError> {
    let mut conn = copies.pool.acquire().await?;
    let mut reader = match &copies.journal {
        Some((pool, key)) => Some((pool.acquire().await?, key)),
        None => None,
    };
    let journal = reader.as_mut().map(|(conn, key)| Journal { conn, key, part_bytes: limits::AUDIT_EXPORT_MAX_BYTES });
    let guard = Guard { stop, free: copies.free };
    let dir = order.dir(&copies.root);
    full_export::export(&mut conn, &copies.blobs, order.cap(), &dir, (journal, guard), now).await
}
