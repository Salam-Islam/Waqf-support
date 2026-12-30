//! Avis de l'antivirus sur les pièces jointes reçues (P1-T7c2) : chaque fichier rangé est envoyé à `clamd` par un socket
//! Unix (`zINSTREAM`), et son avis est écrit une fois. Tout échoue fermé : `clamd` arrêté ou signatures périmées, les
//! fichiers restent en attente ; analyse sans avis, trois essais, puis `error`. Aucun ne se télécharge alors. Les journaux
//! ne citent ni nom de fichier ni contenu.

use std::io::{Read, Write};
use std::num::NonZeroUsize;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use domain::antivirus::{Verdict, outdated, signatures_date, verdict};
use domain::limits;
use domain::ports::{BlobError, BlobStore, Clock};
use domain::timestamp::Timestamp;
use store::antivirus::{note_attempt, set_verdict, unscanned};
use store::conversation::RepoError;

use crate::pass_log::{self, Task};
use crate::reception::Pause;
use crate::render::blocking;

#[derive(Debug, thiserror::Error)]
pub enum AntivirusError {
    #[error(transparent)]
    Blob(#[from] BlobError),
    #[error(transparent)]
    Store(#[from] RepoError),
    /// Aucun fichier n'est en cause.
    #[error("antivirus arrêté ou en cours de démarrage")]
    Down,
    #[error("signatures de l'antivirus absentes ou périmées : leur mise à jour est en panne")]
    Outdated,
    /// Le fichier en cours est peut-être en cause : son essai est compté.
    #[error("antivirus muet pendant une analyse")]
    Silent,
}

/// Temps qui reste avant `end` ; aucun : le service est muet.
fn left(end: Instant) -> Result<Duration, AntivirusError> {
    end.checked_duration_since(Instant::now()).filter(|left| !left.is_zero()).ok_or(AntivirusError::Silent)
}

/// Envoie `command` (et `content`, par morceaux), puis lit la réponse jusqu'à son octet nul. Le service lit des fichiers
/// hostiles : l'échange entier est borné en durée, la réponse en taille.
fn ask(socket: &Path, command: &[u8], content: Option<&[u8]>, deadline: Duration) -> Result<String, AntivirusError> {
    let end = Instant::now().checked_add(deadline).ok_or(AntivirusError::Silent)?;
    let mut stream = UnixStream::connect(socket).map_err(|_| AntivirusError::Down)?;
    // Un envoi coupé n'arrête pas la lecture : `clamd` répond pourquoi avant de fermer.
    let _ = send(&mut stream, command, content, end);
    let mut reply = Vec::new();
    let mut part = [0_u8; 512];
    loop {
        stream.set_read_timeout(Some(left(end)?)).map_err(|_| AntivirusError::Silent)?;
        let read = stream.read(&mut part).map_err(|_| AntivirusError::Silent)?;
        reply.extend_from_slice(part.get(..read).unwrap_or_default());
        if let Some(end) = reply.iter().position(|byte| *byte == 0) {
            reply.truncate(end);
            return String::from_utf8(reply).map_err(|_| AntivirusError::Silent);
        }
        if read == 0 || reply.len() > limits::ANTIVIRUS_REPLY_MAX_BYTES {
            return Err(AntivirusError::Silent);
        }
    }
}

fn send(stream: &mut UnixStream, command: &[u8], content: Option<&[u8]>, end: Instant) -> Result<(), AntivirusError> {
    push(stream, command, end)?;
    let Some(content) = content else { return Ok(()) };
    for chunk in content.chunks(limits::ANTIVIRUS_CHUNK_BYTES) {
        let size = u32::try_from(chunk.len()).map_err(|_| AntivirusError::Silent)?;
        push(stream, &size.to_be_bytes(), end)?;
        push(stream, chunk, end)?;
    }
    push(stream, &[0; 4], end)
}

/// `write_all` borné dans le temps : un service qui lit goutte à goutte ne retient pas la tâche au-delà de `end`.
fn push(stream: &mut UnixStream, mut bytes: &[u8], end: Instant) -> Result<(), AntivirusError> {
    while !bytes.is_empty() {
        stream.set_write_timeout(Some(left(end)?)).map_err(|_| AntivirusError::Silent)?;
        let written = NonZeroUsize::new(stream.write(bytes).unwrap_or(0)).ok_or(AntivirusError::Silent)?;
        bytes = bytes.get(written.get()..).unwrap_or_default();
    }
    Ok(())
}

async fn asked(
    socket: &Path,
    command: &'static [u8],
    content: Option<Vec<u8>>,
    deadline: Duration,
) -> Result<String, AntivirusError> {
    let socket: PathBuf = socket.to_path_buf();
    blocking(move || ask(&socket, command, content.as_deref(), deadline)).await.unwrap_or(Err(AntivirusError::Silent))
}

/// Demande l'avis d'au plus `ANTIVIRUS_BATCH_MAX` fichiers, un à la fois, et rend le nombre d'avis rangés. Une panne arrête le
/// passage. `stop`, lu avant chaque fichier : l'arrêt demandé laisse finir l'analyse en cours.
pub async fn scan_batch<B: BlobStore + Clone + Send + 'static>(
    pool: &sqlx::PgPool,
    blobs: &B,
    socket: &Path,
    now: Timestamp,
    deadline: Duration,
    stop: impl Fn() -> bool,
) -> Result<usize, AntivirusError> {
    let files = unscanned(pool, now, limits::ANTIVIRUS_BATCH_MAX).await?;
    if files.is_empty() {
        return Ok(0);
    }
    // Lue à chaque passage : une mise à jour en panne depuis des jours ne doit plus rien dire « sain ».
    let version = asked(socket, b"zVERSION\0", None, deadline).await?;
    let signatures = signatures_date(&version).ok_or(AntivirusError::Outdated)?;
    if outdated(signatures, now, limits::ANTIVIRUS_SIGNATURES_MAX_AGE) {
        return Err(AntivirusError::Outdated);
    }
    let mut handled = 0;
    for file in &files {
        if stop() {
            break;
        }
        let (store, sha) = (blobs.clone(), file.sha);
        let content = match blocking(move || store.get(sha)).await.unwrap_or(Err(BlobError::Unavailable)) {
            Ok(Some(content)) => content,
            Err(BlobError::Unavailable) => return Err(BlobError::Unavailable.into()),
            // Pas encore rangé (après le COMMIT du message) ou abîmé : compté, pour ne pas retenir la file.
            Ok(None) | Err(_) => {
                note_attempt(pool, &file.id).await?;
                continue;
            }
        };
        match asked(socket, b"zINSTREAM\0", Some(content), deadline).await {
            Ok(reply) => match verdict(&reply) {
                Some(verdict) => {
                    set_verdict(pool, &file.id, verdict).await?;
                    if verdict == Verdict::Infected {
                        tracing::warn!("pièce jointe refusée par l'antivirus");
                    }
                    handled += 1;
                }
                None => note_attempt(pool, &file.id).await?,
            },
            // Un seul fichier compté par passage : un antivirus qui redémarre sans fin ne condamne pas toute la file.
            Err(AntivirusError::Silent) => {
                note_attempt(pool, &file.id).await?;
                return Err(AntivirusError::Silent);
            }
            Err(error) => return Err(error),
        }
    }
    Ok(handled)
}

/// Un passage par `ANTIVIRUS_JOB_INTERVAL` (sans pause après un lot plein), jusqu'à l'arrêt.
pub async fn run<B, C, P>(pool: &sqlx::PgPool, blobs: &B, socket: &Path, clock: &C, pause: &mut P)
where
    B: BlobStore + Clone + Send + 'static,
    C: Clock,
    P: Pause,
{
    loop {
        let batch = scan_batch(pool, blobs, socket, clock.now(), limits::ANTIVIRUS_DEADLINE, || pause.stopping());
        let (timed, handled) = pass_log::watch(Task::Antivirus, batch).await;
        let full = match handled {
            Ok(count) => {
                timed.done(pass_log::count(count));
                count >= usize::from(limits::ANTIVIRUS_BATCH_MAX)
            }
            Err(error) => {
                tracing::warn!(%error, "contrôle antivirus des pièces jointes interrompu, nouvel essai");
                timed.failed(0);
                false
            }
        };
        let delay = if full { Duration::ZERO } else { limits::ANTIVIRUS_JOB_INTERVAL };
        if !pause.pause(delay).await {
            return;
        }
    }
}
