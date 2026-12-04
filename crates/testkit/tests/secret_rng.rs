//! P0-T2c : on ne peut pas, par erreur, tirer un secret d'un générateur déterministe.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

type TestResult = Result<(), Box<dyn Error>>;

#[test]
fn ac_p0_t2_seeded_rng_cannot_be_used_as_secret() {
    let cases = trybuild::TestCases::new();
    cases.compile_fail("tests/ui/seeded_rng_not_secret.rs");
}

/// Types autorisés à implémenter `SecretRng`. Tout ajout ici force une relecture explicite.
/// `OsSecretRng` (P0-T7c, premier usage : cookie CSRF) : `getrandom`, aléa du système d'exploitation.
const ALLOWED_SECRET_RNG_IMPLS: [&str; 1] = ["impl SecretRng for OsSecretRng"];

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) -> TestResult {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if path.is_dir() {
            if !["target", ".git", "node_modules"].contains(&name) {
                rust_files(&path, out)?;
            }
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
    Ok(())
}

#[test]
fn ac_p0_t2_secret_rng_has_no_unlisted_implementation() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let (mut files, mut found) = (Vec::new(), Vec::new());
    rust_files(&root, &mut files)?;
    let needle = format!("{} for", "SecretRng"); // construit ici pour que ce fichier ne se détecte pas lui-même
    for file in files {
        for line in
            fs::read_to_string(&file)?.lines().filter(|l| l.contains(&needle) && l.trim_start().starts_with("impl"))
        {
            found.push(format!("{} : {}", file.display(), line.trim()));
        }
    }
    let unlisted: Vec<&String> =
        found.iter().filter(|f| !ALLOWED_SECRET_RNG_IMPLS.iter().any(|a| f.contains(a))).collect();
    assert!(
        unlisted.is_empty(),
        "implémentation de SecretRng non autorisée :\n{}",
        unlisted.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("\n")
    );
    Ok(())
}
