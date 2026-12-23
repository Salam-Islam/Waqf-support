//! P2-T3 : rejoue à chaque PR, en Rust stable, le corpus du fuzzing sur les propriétés que vérifient les cibles
//! (`fuzz/src/lib.rs`). Une entrée qui a fait échouer une cible, ajoutée à `fuzz/corpus/<cible>/`, devient ainsi un
//! test de non-régression.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use mail::html::{Sanitized, sanitize};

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
    let dirs = ["fuzz/corpus/html", "fixtures/mail/html"];
    replay(properties::html, &dirs, 38)?;
    // Une entrée refusée (`TooLarge`) ne vérifie rien : presque toutes doivent donner un HTML nettoyé, avec des balises.
    let mut all = Vec::new();
    for dir in dirs {
        files(&root().join(dir), &mut all)?;
    }
    let mut checked = 0;
    for path in &all {
        let html = String::from_utf8_lossy(&fs::read(path)?).into_owned();
        checked += usize::from(matches!(sanitize(&html), Sanitized::Clean { html, .. } if html.as_str().contains('<')));
    }
    assert!(checked * 10 >= all.len() * 9, "{checked} entrées vraiment vérifiées sur {}", all.len());
    Ok(())
}

/// Le contrôle lui-même refuse ce qu'un navigateur appliquerait : il ne doit pas se laisser tromper par l'écriture.
#[test]
fn ac_p2_t3_html_check_reads_css_like_a_browser() {
    let refused = |out: &str| std::panic::catch_unwind(|| properties::inert(out)).is_err();
    for out in [
        "<p style=\"font-family:'a\n;position:fixed\">x</p>",
        "<p style=\"font-family:&quot;a\r\n;position:fixed\">x</p>",
        "<p style=\"color:red/*'*/;position:fixed\">x</p>",
        "<p style=\"posi\\74 ion:fixed\">x</p>",
        "<p style=\"background-color:u\\72l(x)\">x</p>",
        "<p style=\"background-color:\\000075\\r\\6c(x)\">x</p>",
        "<p style=\"color:exp\\72 ession(x)\">x</p>",
        "<table bgcolor=\"#12\"></table>",
        "<table bgcolor=\"url(x)\"></table>",
        "<p bgcolor=\"red\">x</p>",
    ] {
        assert!(refused(out), "accepté à tort : {out}");
    }
    for out in [
        "<p style=\"font-family:'a;position:fixed'\">x</p>",
        "<p style=\"font-family:&quot;a\\a ;position:fixed&quot;;color:red\">x</p>",
        "<tr bgcolor=\"#003366\"><td bgcolor=\"White\"></td></tr>",
    ] {
        assert!(!refused(out), "refusé à tort : {out}");
    }
}

/// Le vrai nettoyeur, sur les mêmes ruses : aucune déclaration cachée ne ressort.
#[test]
fn ac_p2_t3_css_tricks_never_leave_the_cleaner() {
    for style in [
        "font-family:'a\n;position:fixed",
        "font-family:'a\r\n;position:fixed;color:red",
        "font-family:&quot;a\u{C};position:fixed;'",
        "font-family:'a\\\n;position:fixed",
        "color:red/*'*/;position:fixed",
        "posi\\74 ion:fixed;color:red",
        "background-color:u\\72l(https://t.example/p)",
        "background-color:u\\72l('https://t.example/p')",
        "border:\\75 rl(&quot;https://t.example/p&quot;)",
    ] {
        let received = format!("<p style=\"{style}\">x</p>");
        let Sanitized::Clean { html, .. } = sanitize(&received) else { panic!("refusé : {received:?}") };
        println!("{style:?} -> {}", html.as_str());
        properties::inert(html.as_str());
        assert!(!html.as_str().contains("t.example"), "{}", html.as_str());
    }
}

#[test]
fn ac_p2_t3_search_corpus_replayed() -> R {
    replay(properties::search, &["fuzz/corpus/search"], 6)
}

#[test]
fn ac_p2_t3_reply_token_corpus_replayed() -> R {
    replay(properties::reply_token, &["fuzz/corpus/reply_token"], 6)
}
