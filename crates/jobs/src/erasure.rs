//! Tâche `effacement` (P2-T8b) : ce qui suit l'effacement d'un contact, hors de sa transaction.
//!
//! 1. **Liste hors base** : chaque contact effacé et chaque empreinte de brut effacé est ajouté, une ligne signée par
//!    entrée (aucune donnée personnelle ; signature HMAC par une sous-clé d'un secret de l'application), au fichier
//!    `<blob_dir>/erasures.list` (0600), synchronisé sur le disque avant d'être noté en base. Ce fichier n'est pas dans
//!    l'export de la base : une base restaurée d'avant l'effacement le retrouve. Une ligne mal signée est ignorée.
//! 2. **Rejeu** : tout identifiant de la liste dont le contact existe sans être effacé (base restaurée) est effacé de
//!    nouveau, avec la ligne d'audit `contact.erasure.replayed`, dans l'ordre de la liste. Un refus passager (réponse en
//!    file, email pas encore traité) est sauté et repris au passage suivant ; refusé `ERASURE_BUSY_ALERT_PASSES` passages
//!    de suite, il lève une alerte. Un échec durable sur un contact est sauté avec une alerte, sans arrêter le reste.
//! 3. **Stockage** : les contenus mis de côté par l'effacement (bruts purgés, pièces jointes et copies) sont supprimés
//!    s'ils ne servent plus à rien.
//!
//! Les journaux ne citent que des nombres, jamais un identifiant ni une empreinte.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use domain::Timestamp;
use domain::authz::CanErasePerson;
use domain::limits;
use domain::ports::{BlobError, BlobStore, Clock, RawSha256};
use store::conversation::RepoError;
use store::erasure::{self, ErasureError, ListEntry, ListKey};

use crate::pass_log;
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
    /// Pas de clé de signature (secret illisible) : la liste n'est ni écrite ni rejouée.
    #[error("liste des effacements sans clé")]
    NoKey,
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

impl From<std::io::Error> for ListError {
    fn from(_: std::io::Error) -> Self {
        Self::Io
    }
}

/// La liste des contacts et des bruts effacés, hors de la base ; chaque ligne est signée (`ListKey`).
#[derive(Debug, Clone)]
pub struct ErasureList {
    path: PathBuf,
    key: Option<ListKey>,
}

impl ErasureList {
    #[must_use]
    pub fn in_dir(dir: &Path, key: Option<ListKey>) -> Self {
        Self { path: dir.join(LIST_FILE), key }
    }

    fn key(&self) -> Result<&ListKey, ListError> {
        self.key.as_ref().ok_or(ListError::NoKey)
    }

    /// Ajoute ces entrées en fin de fichier (créé en 0600, dans le dossier des bruts déjà vérifié au démarrage :
    /// rien pour les « autres »), puis synchronise le fichier et son dossier (comme `FsBlobStore::delete`) : au
    /// retour, elles sont sur le disque, et le nom du fichier créé survit à une coupure. Une dernière ligne coupée
    /// (écriture interrompue) ne mange pas la première ajoutée : un saut de ligne la précède.
    pub fn append(&self, entries: &[ListEntry]) -> Result<(), ListError> {
        let key = self.key()?;
        let dir = self.path.parent().ok_or(ListError::Io)?;
        let mut text: String = entries.iter().map(|entry| format!("{}\n", key.seal(*entry))).collect();
        let mut file = OpenOptions::new().read(true).append(true).create(true).mode(0o600).open(&self.path)?;
        if file.metadata()?.len() > 0 {
            let mut last = [0_u8; 1];
            file.seek(SeekFrom::End(-1))?;
            file.read_exact(&mut last)?;
            if last != *b"\n" {
                text.insert(0, '\n');
            }
        }
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        File::open(dir)?.sync_all()?;
        Ok(())
    }

    /// Les entrées de la liste (vide si elle n'existe pas encore) et le nombre de lignes ignorées : illisibles ou
    /// mal signées.
    pub fn read(&self) -> Result<(Vec<ListEntry>, usize), ListError> {
        let key = self.key()?;
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok((Vec::new(), 0)),
            Err(_) => return Err(ListError::Io),
        };
        let max = u64::try_from(limits::ERASURE_LIST_MAX_BYTES).unwrap_or(u64::MAX);
        let mut text = String::new();
        file.take(max.saturating_add(1)).read_to_string(&mut text)?;
        if text.len() > limits::ERASURE_LIST_MAX_BYTES {
            return Err(ListError::TooLarge);
        }
        let mut entries = Vec::new();
        let mut unreadable = 0;
        for line in text.lines().filter(|line| !line.is_empty()) {
            match key.open(line) {
                Some(entry) => entries.push(entry),
                None => unreadable += 1,
            }
        }
        Ok((entries, unreadable))
    }
}

/// Ce qu'un passage a fait : lignes copiées dans la liste, contacts effacés de nouveau et empreintes remises en base,
/// contacts à rejouer refusés pour l'instant (réponse en file, email en cours, autre fiche liée, conflit de verrou) ou
/// en échec durable, contenus vérifiés.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pass {
    pub listed: usize,
    pub replayed: usize,
    pub busy: usize,
    pub failed: usize,
    pub cleaned: usize,
}

/// Un passage : liste et rejeu, puis stockage. Un échec de la liste (illisible, trop grande, sans clé, base) n'arrête
/// pas la suppression des fichiers : il est rendu à la fin (passage en échec, refait au suivant). Un contact retardé ou
/// en échec durable, ou un fichier qui résiste, est journalisé et les suivants sont traités.
pub async fn pass<B: BlobStore + Clone + Send + 'static>(
    pool: &sqlx::PgPool,
    blobs: &B,
    list: &ErasureList,
    now: Timestamp,
) -> Result<Pass, PassError> {
    let mut done = Pass::default();
    let listing = replay(pool, list, now, &mut done).await;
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
    listing.map(|()| done)
}

/// Copie dans la liste ce qui n'y est pas, puis la rejoue : empreintes d'abord (leurs bruts purgés même si le contact
/// attend), puis contacts, dans l'ordre de la liste.
async fn replay(pool: &sqlx::PgPool, list: &ErasureList, now: Timestamp, done: &mut Pass) -> Result<(), PassError> {
    let contacts = erasure::unlisted(pool).await?;
    let raws = erasure::unlisted_raws(pool).await?;
    let entries: Vec<ListEntry> =
        contacts.iter().map(|id| ListEntry::Contact(*id)).chain(raws.iter().map(|sha| ListEntry::Raw(*sha))).collect();
    if !entries.is_empty() {
        list.append(&entries)?;
        erasure::mark_listed(pool, &contacts, now).await?;
        erasure::mark_raws_listed(pool, &raws, now).await?;
        done.listed = entries.len();
    }
    let (entries, unreadable) = list.read()?;
    if unreadable > 0 {
        tracing::error!(unreadable, "liste des effacements : lignes illisibles ignorées");
    }
    let mut ids = Vec::new();
    let mut shas = Vec::new();
    for entry in entries {
        match entry {
            ListEntry::Contact(id) => ids.push(id),
            ListEntry::Raw(sha) => shas.push(sha),
        }
    }
    done.replayed += erasure::restore_raws(pool, &shas, now).await?;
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
            Err(ErasureError::Busy | ErasureError::Linked(_)) => done.busy += 1,
            // Échec durable (base, audit) : ce contact est sauté avec une alerte, les suivants et le nettoyage passent.
            Err(error) => {
                done.failed += 1;
                tracing::error!(%error, "effacement à rejouer en échec : contact sauté, nouvel essai au prochain passage")
            }
        }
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
        let timed = pass_log::start("effacement");
        match pass(pool, blobs, list, clock.now()).await {
            Ok(done) => {
                busy_passes = if done.busy > 0 { busy_passes.saturating_add(1) } else { 0 };
                if busy_passes > 0 && busy_passes.is_multiple_of(limits::ERASURE_BUSY_ALERT_PASSES) {
                    tracing::error!(
                        passes = busy_passes,
                        contacts = done.busy,
                        "effacement à rejouer bloqué : réponse en file, email en cours, autre fiche liée ou conflit de verrou"
                    );
                }
                let items = pass_log::count(done.listed.saturating_add(done.replayed).saturating_add(done.cleaned));
                // Un contact en échec durable se voit aussi sur la ligne « passage ».
                if done.failed > 0 { timed.failed(items) } else { timed.done(items) }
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
