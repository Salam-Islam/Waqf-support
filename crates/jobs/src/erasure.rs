//! Tâche `effacement` (P2-T8b) : ce qui suit l'effacement d'un contact, hors de sa transaction.
//!
//! 1. **Liste hors base** : chaque contact effacé est ajouté, une ligne par identifiant (aucune donnée personnelle),
//!    au fichier `<blob_dir>/erasures.list` (0600), synchronisé sur le disque avant d'être noté en base. Ce fichier
//!    n'est pas dans l'export de la base : une base restaurée d'avant l'effacement le retrouve.
//! 2. **Rejeu** : tout identifiant de la liste dont le contact existe sans être effacé (base restaurée) est effacé de
//!    nouveau, avec la ligne d'audit `contact.erasure.replayed`, dans l'ordre de la liste. Un refus passager (réponse en
//!    file, email pas encore traité) est sauté et repris au passage suivant ; refusé `ERASURE_BUSY_ALERT_PASSES` passages
//!    de suite, il lève une alerte. Un échec durable sur un contact est sauté avec une alerte, sans arrêter le reste.
//! 3. **Suite d'un effacement** : les contacts sans adresse qu'il a notés (`erasure::followups`) sont effacés un à un, au
//!    plus `ERASURE_FOLLOWUPS_MAX` par passage, avec la ligne d'audit `contact.erasure.followup`, même si la liste est illisible.
//! 4. **Stockage** : les contenus mis de côté par l'effacement (bruts purgés, pièces jointes et copies) sont supprimés
//!    s'ils ne servent plus à rien.
//!
//! Les journaux ne citent que des nombres, jamais un identifiant ni une empreinte.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use domain::authz::CanErasePerson;
use domain::limits;
use domain::ports::{BlobError, BlobStore, Clock, RawSha256};
use domain::{ContactId, Timestamp};
use store::conversation::RepoError;
use store::erasure::{self, Erased, ErasureError};

use crate::pass_log::{self, Task};
use crate::reception::Pause;

/// Nom du fichier de la liste, dans le dossier des bruts.
pub const LIST_FILE: &str = "erasures.list";

#[derive(Debug, thiserror::Error)]
pub enum ListError {
    #[error("liste des effacements illisible ou non écrite")]
    Io,
    /// Plus grande que `ERASURE_LIST_MAX_BYTES` : rien n'est rejoué (alerte), jamais une liste tronquée.
    #[error("liste des effacements trop grande")]
    TooLarge,
}

#[derive(Debug, thiserror::Error)]
pub enum PassError {
    #[error(transparent)]
    List(#[from] ListError),
    #[error(transparent)]
    Store(#[from] RepoError),
    #[error(transparent)]
    Blob(#[from] BlobError),
}

/// La liste des contacts effacés, hors de la base.
#[derive(Debug, Clone)]
pub struct ErasureList {
    path: PathBuf,
}

impl ErasureList {
    #[must_use]
    pub fn in_dir(dir: &Path) -> Self {
        Self { path: dir.join(LIST_FILE) }
    }

    /// Ajoute ces identifiants en fin de fichier (créé en 0600, dans le dossier des bruts déjà vérifié au démarrage :
    /// rien pour les « autres »), puis synchronise le fichier et son dossier (comme `FsBlobStore::delete`) : au retour,
    /// ils sont sur le disque, et le nom du fichier créé survit à une coupure. Rare (un effacement), donc toujours fait.
    pub fn append(&self, ids: &[ContactId]) -> Result<(), ListError> {
        let text: String = ids.iter().map(|id| format!("{id}\n")).collect();
        let dir = self.path.parent().ok_or(ListError::Io)?;
        OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(&self.path)
            .and_then(|mut file| file.write_all(text.as_bytes()).and_then(|()| file.sync_all()))
            .and_then(|()| File::open(dir).and_then(|dir| dir.sync_all()))
            .map_err(|_| ListError::Io)
    }

    /// Les identifiants de la liste (vide si elle n'existe pas encore) et le nombre de lignes illisibles, ignorées.
    pub fn read(&self) -> Result<(Vec<ContactId>, usize), ListError> {
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok((Vec::new(), 0)),
            Err(_) => return Err(ListError::Io),
        };
        let max = u64::try_from(limits::ERASURE_LIST_MAX_BYTES).unwrap_or(u64::MAX);
        let mut text = String::new();
        file.take(max.saturating_add(1)).read_to_string(&mut text).map_err(|_| ListError::Io)?;
        if text.len() > limits::ERASURE_LIST_MAX_BYTES {
            return Err(ListError::TooLarge);
        }
        let mut ids = Vec::new();
        let mut unreadable = 0;
        for line in text.lines().filter(|line| !line.is_empty()) {
            match ContactId::parse(line) {
                Ok(id) => ids.push(id),
                Err(_) => unreadable += 1,
            }
        }
        Ok((ids, unreadable))
    }
}

/// Ce qu'un passage a fait : identifiants copiés dans la liste, contacts effacés de nouveau ou à la suite d'un autre, refusés
/// pour l'instant (réponse en file, email en cours), contenus vérifiés.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pass {
    pub listed: usize,
    pub replayed: usize,
    pub busy: usize,
    pub cleaned: usize,
}

/// Un passage : liste et rejeu, suite des effacements, puis stockage. Un échec de la liste (illisible, trop grande, base)
/// n'arrête ni la suite ni la suppression des fichiers : il est rendu à la fin (passage en échec, refait au suivant). Un contact retardé (réponse
/// en file) ou en échec durable, ou un fichier qui résiste, est journalisé et les suivants sont traités.
pub async fn pass<B: BlobStore + Clone + Send + 'static>(
    pool: &sqlx::PgPool,
    blobs: &B,
    list: &ErasureList,
    now: Timestamp,
) -> Result<Pass, PassError> {
    let mut done = Pass::default();
    let listing = replay(pool, list, now, &mut done).await;
    let followed = follow_up(pool, now, &mut done).await;
    for sha in erasure::due_blobs(pool).await? {
        match erasure::clean_blob(pool, sha, async |sha| remove(blobs, sha).await.map_err(PassError::from)).await {
            Ok(()) => done.cleaned += 1,
            // Un fichier qui résiste n'arrête pas les autres ; la base, si.
            Err(PassError::Blob(error)) => {
                tracing::warn!(%error, "contenu effacé non supprimé, nouvel essai au prochain passage")
            }
            Err(error) => return Err(error),
        }
    }
    listing.and(followed).map(|()| done)
}

/// Copie dans la liste les effacés qui n'y sont pas, puis la rejoue, dans l'ordre de la liste.
async fn replay(pool: &sqlx::PgPool, list: &ErasureList, now: Timestamp, done: &mut Pass) -> Result<(), PassError> {
    let unlisted = erasure::unlisted(pool).await?;
    if !unlisted.is_empty() {
        list.append(&unlisted)?;
        erasure::mark_listed(pool, &unlisted, now).await?;
        done.listed = unlisted.len();
    }
    let (ids, unreadable) = list.read()?;
    if unreadable > 0 {
        tracing::error!(unreadable, "liste des effacements : lignes illisibles ignorées");
    }
    for contact in erasure::not_erased(pool, &ids).await? {
        let mut conn = pool.acquire().await.map_err(RepoError::from)?;
        let cap = CanErasePerson::for_erasure_replay();
        match erasure::erase(&mut conn, &cap, None, contact, now).await {
            Ok(_) => {
                // Déjà dans la liste : ne pas l'y recopier.
                erasure::mark_listed(pool, &[contact], now).await?;
                done.replayed += 1;
            }
            // Sauté : les suivants passent (pas de famine), repris au passage suivant.
            Err(ErasureError::Busy) => done.busy += 1,
            // Échec durable (base, audit) : ce contact est sauté avec une alerte, les suivants et le nettoyage passent.
            Err(error) => {
                tracing::error!(%error, "effacement à rejouer en échec : contact sauté, nouvel essai au prochain passage")
            }
        }
    }
    Ok(())
}

/// Efface les contacts sans adresse qu'un effacement a notés, un par transaction, que la liste hors base soit lisible ou non.
/// Refusé ou en échec, l'un d'eux passe derrière les autres ; les échecs durables font une seule alerte, avec leur nombre et
/// la dernière cause. Chaque effacé rejoint la liste au passage suivant.
async fn follow_up(pool: &sqlx::PgPool, now: Timestamp, done: &mut Pass) -> Result<(), PassError> {
    let cap = CanErasePerson::for_erasure_replay();
    let mut failed = (0_usize, None);
    for contact in erasure::followups(pool).await? {
        let mut conn = pool.acquire().await.map_err(RepoError::from)?;
        match erasure::erase_followup(&mut conn, &cap, contact, now).await {
            Ok(Erased::Now) => done.replayed += 1,
            Ok(Erased::Already) => {}
            Err(error) => {
                match error {
                    ErasureError::Busy => done.busy += 1,
                    error => failed = (failed.0 + 1, Some(error)),
                }
                erasure::postpone(pool, contact, now).await?;
            }
        }
    }
    if let (contacts, Some(error)) = failed {
        tracing::error!(contacts, %error, "effacements à la suite en échec, nouvel essai au prochain passage");
    }
    Ok(())
}

async fn remove<B: BlobStore + Clone + Send + 'static>(blobs: &B, sha: RawSha256) -> Result<(), BlobError> {
    let blobs = blobs.clone();
    tokio::task::spawn_blocking(move || blobs.delete(sha)).await.unwrap_or(Err(BlobError::Unavailable))
}

/// Un passage toutes les `ERASURE_POLL_INTERVAL`, jusqu'à l'arrêt.
pub async fn run<B, C, P>(pool: &sqlx::PgPool, blobs: &B, list: &ErasureList, clock: &C, pause: &mut P)
where
    B: BlobStore + Clone + Send + 'static,
    C: Clock,
    P: Pause,
{
    let mut busy_passes: u32 = 0;
    loop {
        let (timed, done) = pass_log::watch(Task::Erasure, pass(pool, blobs, list, clock.now())).await;
        match done {
            Ok(done) => {
                busy_passes = if done.busy > 0 { busy_passes.saturating_add(1) } else { 0 };
                if busy_passes > 0 && busy_passes.is_multiple_of(limits::ERASURE_BUSY_ALERT_PASSES) {
                    tracing::error!(
                        passes = busy_passes,
                        contacts = done.busy,
                        "effacement à rejouer bloqué : réponse en file ou email en cours"
                    );
                }
                timed.done(pass_log::count(done.listed.saturating_add(done.replayed).saturating_add(done.cleaned)))
            }
            Err(error) => {
                tracing::error!(%error, "effacement : passage interrompu, nouvel essai");
                timed.failed(0);
            }
        }
        if !pause.pause(limits::ERASURE_POLL_INTERVAL).await {
            return;
        }
    }
}
