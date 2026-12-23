//! P2-T3 : rejoue à chaque PR, en Rust stable, le corpus du fuzzing sur les propriétés que vérifient les cibles
//! (`fuzz/src/lib.rs`). Une entrée qui a fait échouer une cible, ajoutée à `fuzz/corpus/<cible>/`, devient ainsi un
//! test de non-régression.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

#[path = "../../../fuzz/src/lib.rs"]
mod properties;

type R = Result<(), Box<dyn Error>>;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Fichiers de `dir`, sous-dossiers compris, comme libFuzzer les lit.
fn files(dir: &Path, out: &mut Vec<PathBuf>) -> R {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() { files(&path, out)? } else { out.push(path) }
    }
    Ok(())
}

/// Rejoue tous les fichiers de ces dossiers ; `least` : nombre de fichiers au moins, pour qu'un dossier vidé se voie.
fn replay(property: fn(&[u8]), dirs: &[&str], least: usize) -> R {
    let mut all = Vec::new();
    for dir in dirs {
        files(&root().join(dir), &mut all)?;
    }
    assert!(all.len() >= least, "{} fichiers seulement dans {dirs:?}", all.len());
    for path in all {
        // Montré seulement si le test échoue : dit quel fichier est en cause.
        println!("{}", path.display());
        property(&fs::read(&path)?);
    }
    Ok(())
}

#[test]
fn ac_p2_t3_email_corpus_replayed() -> R {
    replay(properties::email, &["fuzz/corpus/email", "fixtures/mail"], 60)
}

#[test]
fn ac_p2_t3_html_corpus_replayed() -> R {
    replay(properties::html, &["fuzz/corpus/html", "fixtures/mail/html"], 35)
}

#[test]
fn ac_p2_t3_search_corpus_replayed() -> R {
    replay(properties::search, &["fuzz/corpus/search"], 6)
}

#[test]
fn ac_p2_t3_reply_token_corpus_replayed() -> R {
    replay(properties::reply_token, &["fuzz/corpus/reply_token"], 6)
}
