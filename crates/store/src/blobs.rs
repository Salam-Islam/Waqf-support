//! Brut des emails sur le disque local (P1-T2), derrière le port `BlobStore`. Rangement par empreinte :
//! `<blob_dir>/sha256/ab/cd/<64 hex>`. L'empreinte est le seul nom, donc aucune traversée de chemin possible.
//! Dossiers en 0700, fichiers en 0600 ; écriture dans un fichier temporaire du même dossier, `sync`, `rename`, puis
//! `sync` du dossier : un email inscrit au registre (après le COMMIT) est toujours entier sur le disque.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use domain::limits;
use domain::ports::{BlobError, BlobStore, RawSha256};
use sha2::{Digest, Sha256};

/// Refus du dossier de blobs au démarrage. Ne cite pas le chemin (il vient de la configuration, journalisée à part).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BlobDirError {
    #[error("dossier des emails introuvable")]
    Missing,
    #[error("le dossier des emails n'est pas un dossier (lien symbolique ou fichier)")]
    NotDirectory,
    /// Même règle que les secrets : rien pour les « autres ».
    #[error("dossier des emails accessible à tous")]
    WorldAccessible,
    #[error("dossier des emails illisible")]
    Unavailable,
}

#[derive(Debug, Clone)]
pub struct FsBlobStore {
    root: PathBuf,
}

/// Distingue les fichiers temporaires de deux écritures simultanées du même processus.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn unavailable(_: std::io::Error) -> BlobError {
    BlobError::Unavailable
}

/// Empreinte d'un contenu, celle sous laquelle `put` le range.
pub fn sha256(raw: &[u8]) -> RawSha256 {
    RawSha256::from_bytes(Sha256::digest(raw).into())
}

impl FsBlobStore {
    /// Vérifie le dossier (ni lien, ni fichier, droits « autres » nuls) et crée `sha256/` en 0700.
    pub fn open(dir: &Path) -> Result<Self, BlobDirError> {
        let meta = fs::symlink_metadata(dir).map_err(|e| match e.kind() {
            ErrorKind::NotFound => BlobDirError::Missing,
            _ => BlobDirError::Unavailable,
        })?;
        if !meta.is_dir() {
            return Err(BlobDirError::NotDirectory);
        }
        if meta.permissions().mode() & 0o007 != 0 {
            return Err(BlobDirError::WorldAccessible);
        }
        let root = dir.join("sha256");
        DirBuilder::new().recursive(true).mode(0o700).create(&root).map_err(|_| BlobDirError::Unavailable)?;
        Ok(Self { root })
    }

    /// Efface les fichiers temporaires qu'une écriture coupée a laissés (plus vieux que `BLOB_TEMP_MAX_AGE`) et en rend
    /// le nombre : une copie d'email que ni la purge ni l'effacement d'une personne ne verraient. Un fichier ou un
    /// sous-dossier illisible est passé.
    pub fn sweep(&self) -> Result<usize, BlobError> {
        let inside = |dir: &Path| fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path());
        let mut swept = 0;
        for first in fs::read_dir(&self.root).map_err(unavailable)?.flatten() {
            for file in inside(&first.path()).flat_map(|second| inside(&second).collect::<Vec<_>>()) {
                let temp = file.file_name().is_some_and(|name| name.as_encoded_bytes().starts_with(b".tmp-"));
                // `None` tant que l'âge n'atteint pas la borne, ou s'il est illisible.
                let expired = || {
                    let age = fs::symlink_metadata(&file).ok()?.modified().ok()?.elapsed().ok()?;
                    age.checked_sub(limits::BLOB_TEMP_MAX_AGE)
                };
                if temp && expired().is_some() && fs::remove_file(&file).is_ok() {
                    swept += 1;
                }
            }
        }
        Ok(swept)
    }

    /// Dossier et chemin d'un contenu.
    fn locate(&self, key: RawSha256) -> (PathBuf, PathBuf) {
        let hex = key.to_hex();
        let folder = self.root.join(hex.get(0..2).unwrap_or_default()).join(hex.get(2..4).unwrap_or_default());
        let path = folder.join(&hex);
        (folder, path)
    }
}

impl BlobStore for FsBlobStore {
    fn put(&self, raw: &[u8]) -> Result<RawSha256, BlobError> {
        if raw.len() > limits::MAX_RAW_EMAIL_BYTES {
            return Err(BlobError::TooLarge);
        }
        let key = sha256(raw);
        let (folder, path) = self.locate(key);
        DirBuilder::new().recursive(true).mode(0o700).create(&folder).map_err(unavailable)?;
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp = folder.join(format!(".tmp-{}-{}-{n}", key.to_hex(), std::process::id()));
        let written = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
            .and_then(|mut file| file.write_all(raw).and_then(|()| file.sync_all()))
            .and_then(|()| fs::rename(&temp, &path))
            .and_then(|()| File::open(&folder)?.sync_all());
        if written.is_err() {
            let _ = fs::remove_file(&temp);
        }
        written.map_err(unavailable)?;
        Ok(key)
    }

    fn get(&self, key: RawSha256) -> Result<Option<Vec<u8>>, BlobError> {
        let (_, path) = self.locate(key);
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(unavailable(e)),
        };
        let mut raw = Vec::new();
        let max = u64::try_from(limits::MAX_RAW_EMAIL_BYTES).unwrap_or(u64::MAX);
        file.take(max.saturating_add(1)).read_to_end(&mut raw).map_err(unavailable)?;
        if raw.len() > limits::MAX_RAW_EMAIL_BYTES || sha256(&raw) != key {
            return Err(BlobError::Corrupted);
        }
        Ok(Some(raw))
    }

    fn delete(&self, key: RawSha256) -> Result<(), BlobError> {
        let (folder, path) = self.locate(key);
        match fs::remove_file(&path) {
            Ok(()) => File::open(&folder).and_then(|dir| dir.sync_all()).map_err(unavailable),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(unavailable(e)),
        }
    }
}
