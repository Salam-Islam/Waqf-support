//! P1-T2 : stockage du brut des emails, adressé par son contenu (`FsBlobStore`, port `BlobStore`).

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use domain::limits;
use domain::ports::{BlobError, BlobStore, RawSha256};
use sha2::{Digest, Sha256};
use store::blobs::{BlobDirError, FsBlobStore};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Un dossier de blobs jetable, propre à chaque test, en 0700.
fn blob_dir(test: &str) -> Result<PathBuf, std::io::Error> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("blobs").join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    Ok(dir)
}

/// Chemin documenté dans OPERATIONS : `<blob_dir>/sha256/ab/cd/<64 hex>`.
fn path_of(dir: &Path, key: RawSha256) -> PathBuf {
    let hex = key.to_hex();
    dir.join("sha256").join(hex.get(0..2).unwrap_or_default()).join(hex.get(2..4).unwrap_or_default()).join(&hex)
}

fn mode(path: &Path) -> Result<u32, std::io::Error> {
    Ok(fs::symlink_metadata(path)?.permissions().mode() & 0o777)
}

#[test]
fn ac_p1_t2_blob_roundtrip_and_key_is_content() -> TestResult {
    let dir = blob_dir("roundtrip")?;
    let blobs = FsBlobStore::open(&dir)?;
    let raw = b"Subject: test\r\n\r\ncorps".to_vec();
    let key = blobs.put(&raw)?;
    let expected: [u8; 32] = Sha256::digest(&raw).into();
    assert_eq!(key, RawSha256::from_bytes(expected));
    assert_eq!(key.to_hex().len(), 64);
    assert_eq!(blobs.get(key)?, Some(raw.clone()));
    // Même contenu, même clé ; un contenu absent n'est pas une erreur.
    assert_eq!(blobs.put(&raw)?, key);
    assert_eq!(blobs.get(RawSha256::from_bytes([7; 32]))?, None);
    assert_eq!(blobs.put(b"")?, RawSha256::from_bytes(Sha256::digest(b"").into()));
    // Jamais plus que la limite.
    assert_eq!(blobs.put(&vec![b'a'; limits::MAX_RAW_EMAIL_BYTES + 1]), Err(BlobError::TooLarge));
    assert!(blobs.put(&vec![b'a'; limits::MAX_RAW_EMAIL_BYTES]).is_ok());
    Ok(())
}

#[test]
fn ac_p1_t2_blob_corruption_detected() -> TestResult {
    let dir = blob_dir("corruption")?;
    let blobs = FsBlobStore::open(&dir)?;
    let key = blobs.put(b"contenu d'origine")?;
    let path = path_of(&dir, key);
    let mut bytes = fs::read(&path)?;
    if let Some(first) = bytes.first_mut() {
        *first ^= 1;
    }
    fs::write(&path, &bytes)?;
    assert_eq!(blobs.get(key), Err(BlobError::Corrupted));
    // Réécrire le même contenu répare le blob.
    assert_eq!(blobs.put(b"contenu d'origine")?, key);
    assert_eq!(blobs.get(key)?, Some(b"contenu d'origine".to_vec()));
    // Un fichier plus gros que la limite n'est jamais chargé en entier.
    fs::write(&path, vec![0; limits::MAX_RAW_EMAIL_BYTES + 1])?;
    assert_eq!(blobs.get(key), Err(BlobError::Corrupted));
    Ok(())
}

/// Deux relèves écrivent le même email en même temps : une seule copie, intacte, et aucun fichier temporaire oublié.
#[test]
fn ac_p1_t2_blob_concurrent_put_same_content() -> TestResult {
    let dir = blob_dir("concurrent")?;
    let blobs = FsBlobStore::open(&dir)?;
    let raw = vec![b'z'; 256 * limits::KIB];
    let keys: Vec<Result<RawSha256, BlobError>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..8).map(|_| scope.spawn(|| blobs.put(&raw))).collect();
        handles.into_iter().map(|h| h.join().unwrap_or(Err(BlobError::Unavailable))).collect()
    });
    let key = blobs.put(&raw)?;
    assert!(keys.iter().all(|k| *k == Ok(key)), "{keys:?}");
    assert_eq!(blobs.get(key)?, Some(raw));
    let leaf = path_of(&dir, key);
    let siblings = fs::read_dir(leaf.parent().ok_or("pas de dossier parent")?)?.count();
    assert_eq!(siblings, 1);
    Ok(())
}

#[test]
fn ac_p1_t2_blob_permissions_private() -> TestResult {
    let dir = blob_dir("permissions")?;
    let blobs = FsBlobStore::open(&dir)?;
    let key = blobs.put(b"prive")?;
    let path = path_of(&dir, key);
    assert_eq!(mode(&path)?, 0o600);
    let mut parent = path.parent();
    while let Some(folder) = parent.filter(|p| *p != dir) {
        assert_eq!(mode(folder)?, 0o700, "{}", folder.display());
        parent = folder.parent();
    }
    Ok(())
}

/// Même règle que les secrets : un dossier de blobs ouvert aux « autres », un lien ou un fichier sont refusés.
#[test]
fn ac_p1_t2_blob_dir_world_accessible_refused() -> TestResult {
    let dir = blob_dir("world")?;
    for bits in [0o701, 0o702, 0o704, 0o755] {
        fs::set_permissions(&dir, fs::Permissions::from_mode(bits))?;
        assert_eq!(FsBlobStore::open(&dir).err(), Some(BlobDirError::WorldAccessible), "{bits:o}");
    }
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o750))?;
    assert!(FsBlobStore::open(&dir).is_ok());
    assert_eq!(FsBlobStore::open(&dir.join("absent")).err(), Some(BlobDirError::Missing));
    let link = dir.with_extension("link");
    let _ = fs::remove_file(&link);
    symlink(&dir, &link)?;
    assert_eq!(FsBlobStore::open(&link).err(), Some(BlobDirError::NotDirectory));
    fs::write(dir.join("file"), b"x")?;
    assert_eq!(FsBlobStore::open(&dir.join("file")).err(), Some(BlobDirError::NotDirectory));
    Ok(())
}

/// Audit du 22 déc. 2026 (06-B1) : une écriture coupée (panne, arrêt brutal) laisse une copie d'email que rien n'efface ;
/// `sweep` l'enlève passé `BLOB_TEMP_MAX_AGE`, sans toucher une écriture en cours ni un contenu rangé.
#[test]
fn ac_p1_t2_interrupted_writes_are_swept() -> TestResult {
    let dir = blob_dir("balayage")?;
    let blobs = FsBlobStore::open(&dir)?;
    let key = blobs.put(b"contenu")?;
    let stored = path_of(&dir, key);
    let folder = stored.parent().ok_or("dossier")?;
    let (old, recent) = (folder.join(".tmp-vieux"), folder.join(".tmp-recent"));
    let limit = std::time::SystemTime::now() - limits::BLOB_TEMP_MAX_AGE;
    for (path, at) in [
        (&old, limit - std::time::Duration::from_mins(1)),
        (&recent, limit + std::time::Duration::from_mins(1)),
        (&stored, limit - std::time::Duration::from_hours(1)),
    ] {
        fs::write(path, b"contenu")?;
        fs::File::options().write(true).open(path)?.set_modified(at)?;
    }
    assert_eq!(blobs.sweep()?, 1);
    assert!(!old.exists() && recent.exists() && stored.exists());
    assert_eq!(blobs.sweep()?, 0);
    Ok(())
}
