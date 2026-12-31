//! P2-T56b : une connexion à la base qui ne vient pas à temps se signale (`store::tally::note_error`) quel que soit le module
//! qui l'attendait ; sinon sa page redevient une erreur 500 vide.
use std::error::Error;
use std::fs;
use std::path::PathBuf;

#[test]
fn ac_p2_t56_every_database_error_is_noted() -> Result<(), Box<dyn Error>> {
    let mut folders = vec![PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")];
    let (mut seen, mut silent) = (0, Vec::new());
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder)? {
            let path = entry?.path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            let source = fs::read_to_string(&path)?;
            if source.contains("#[from] sqlx::Error") {
                silent.push(format!("{} : #[from]", path.display()));
            }
            for made in source.split("impl From<sqlx::Error> for ").skip(1) {
                seen += 1;
                // Elle se signale elle-même, ou passe par une autre erreur de `store` qui le fait.
                let body: String = made.lines().take(4).collect();
                if !["note_error(", "(error.into())", "::from(error)"].iter().any(|way| body.contains(way)) {
                    silent.push(format!("{} : {}", path.display(), made.lines().next().unwrap_or_default()));
                }
            }
        }
    }
    assert!(seen > 20, "le test ne lit plus les sources : {seen}");
    assert!(silent.is_empty(), "{silent:#?}");
    Ok(())
}
