//! P1-T1 : secret d'une boîte lu dans `$CREDENTIALS_DIRECTORY`, sans traversée, sans course et sans fuite.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use domain::limits;
use domain::mailbox::SecretName;
use mail::{SecretRef, SecretRefError};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Un dossier d'identifiants jetable, propre à chaque test.
fn credentials_dir(test: &str) -> Result<PathBuf, std::io::Error> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("secret-ref").join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Écrit le secret de boîte `mailbox-<name>` (valeur de faible entropie) avec les droits `mode`.
fn write(dir: &Path, name: &str, value: &[u8], mode: u32) -> TestResult {
    let path = dir.join(format!("mailbox-{name}"));
    fs::write(&path, value)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(mode))?;
    Ok(())
}

fn name(n: &str) -> Result<SecretName, Box<dyn std::error::Error>> {
    Ok(SecretName::parse(&format!("mailbox-{n}"))?)
}

/// Le nom complet, tel que les erreurs le citent.
fn full(n: &str) -> String {
    format!("mailbox-{n}")
}

#[test]
fn ac_p1_t1_secret_ref_reads_valid_secret() -> TestResult {
    let dir = credentials_dir("valid")?;
    // 0440 (staging, root:waqf-secrets) et 0400 (systemd) sont admis ; le retour à la ligne final est retiré.
    write(&dir, "imap", b"aaaa-bbbb\n", 0o440)?;
    write(&dir, "smtp", b"cccc", 0o400)?;
    assert_eq!(SecretRef::check(name("imap")?, &dir)?.read()?.expose(), b"aaaa-bbbb");
    assert_eq!(SecretRef::check(name("smtp")?, &dir)?.read()?.expose(), b"cccc");
    Ok(())
}

#[test]
fn ac_p1_t1_secret_ref_missing_or_symlink_rejected() -> TestResult {
    let dir = credentials_dir("missing")?;
    assert_eq!(SecretRef::check(name("absent")?, &dir).err(), Some(SecretRefError::Missing(full("absent"))));
    write(&dir, "target", b"aaaa", 0o400)?;
    symlink(dir.join("mailbox-target"), dir.join("mailbox-link"))?;
    assert_eq!(SecretRef::check(name("link")?, &dir).err(), Some(SecretRefError::NotRegular(full("link"))));
    fs::create_dir(dir.join("mailbox-folder"))?;
    assert_eq!(SecretRef::check(name("folder")?, &dir).err(), Some(SecretRefError::NotRegular(full("folder"))));
    Ok(())
}

/// Condition B de l'architecte : un secret accessible aux « autres » est refusé.
#[test]
fn ac_p1_t1_secret_ref_world_readable_rejected() -> TestResult {
    let dir = credentials_dir("world")?;
    for (file, mode) in [("r", 0o444), ("w", 0o602), ("x", 0o401)] {
        write(&dir, file, b"aaaa", mode)?;
        assert_eq!(SecretRef::check(name(file)?, &dir).err(), Some(SecretRefError::WorldAccessible(full(file))));
    }
    Ok(())
}

#[test]
fn ac_p1_t1_secret_ref_size_bounded() -> TestResult {
    let dir = credentials_dir("size")?;
    write(&dir, "empty", b"", 0o400)?;
    write(&dir, "blank", b" \n", 0o400)?;
    write(&dir, "big", &vec![b'a'; limits::SECRET_FILE_MAX_BYTES + 1], 0o400)?;
    write(&dir, "max", &vec![b'a'; limits::SECRET_FILE_MAX_BYTES], 0o400)?;
    for file in ["empty", "blank", "big"] {
        assert_eq!(SecretRef::check(name(file)?, &dir).err(), Some(SecretRefError::BadSize(full(file))));
    }
    assert_eq!(SecretRef::check(name("max")?, &dir)?.read()?.expose().len(), limits::SECRET_FILE_MAX_BYTES);
    Ok(())
}

/// Condition A de l'architecte : un fichier remplacé après le contrôle de démarrage est revérifié à la lecture ;
/// remplacé par un lien symbolique, il est refusé.
#[test]
fn ac_p1_t1_secret_ref_replaced_file_rechecked() -> TestResult {
    let dir = credentials_dir("replaced")?;
    write(&dir, "imap", b"aaaa", 0o400)?;
    write(&dir, "elsewhere", b"bbbb", 0o400)?;
    let secret = SecretRef::check(name("imap")?, &dir)?;
    fs::remove_file(dir.join("mailbox-imap"))?;
    symlink(dir.join("mailbox-elsewhere"), dir.join("mailbox-imap"))?;
    assert_eq!(secret.read().err(), Some(SecretRefError::NotRegular(full("imap"))));
    // Rotation normale (nouveau fichier ordinaire) : relu sans redémarrer.
    fs::remove_file(dir.join("mailbox-imap"))?;
    write(&dir, "imap", b"cccc", 0o400)?;
    assert_eq!(secret.read()?.expose(), b"cccc");
    Ok(())
}

/// Condition E de l'architecte : la valeur n'apparaît ni dans `Debug`, ni dans les erreurs.
#[test]
fn ac_p1_t1_secret_never_printed() -> TestResult {
    let dir = credentials_dir("printed")?;
    write(&dir, "imap", b"aaaa-bbbb", 0o400)?;
    write(&dir, "open", b"aaaa-bbbb", 0o444)?;
    let secret = SecretRef::check(name("imap")?, &dir)?;
    let shown = format!("{secret:?} {:?}", secret.read()?);
    let error = SecretRef::check(name("open")?, &dir).err().map(|e| format!("{e} {e:?}")).unwrap_or_default();
    assert!(!shown.contains("aaaa") && !error.contains("aaaa"), "{shown} / {error}");
    assert!(error.contains("open"));
    Ok(())
}

/// P2-T38c : le mot de passe posé par la commande du serveur, dans `mailboxes/`, passe avant celui monté seul ; mêmes contrôles.
#[test]
fn ac_p2_t38_password_set_on_the_server_wins() -> TestResult {
    let dir = credentials_dir("placed")?;
    write(&dir, "imap", b"ancien", 0o440)?;
    write(&dir, "seul", b"monte", 0o440)?;
    let placed = dir.join("mailboxes");
    fs::create_dir(&placed)?;
    let known = SecretRef::check(name("imap")?, &dir)?;
    assert_eq!(known.read()?.expose(), b"ancien");
    write(&placed, "imap", b"nouveau", 0o440)?;
    assert_eq!(known.read()?.expose(), b"nouveau", "boîte déjà relevée : prise à la connexion suivante");
    write(&placed, "ouvert", b"nouveau", 0o444)?;
    assert_eq!(SecretRef::check(name("imap")?, &dir)?.read()?.expose(), b"nouveau");
    assert_eq!(SecretRef::check(name("seul")?, &dir)?.read()?.expose(), b"monte");
    assert_eq!(SecretRef::check(name("ouvert")?, &dir).err(), Some(SecretRefError::WorldAccessible(full("ouvert"))));
    Ok(())
}
