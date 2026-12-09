//! P2-T2a : docs/TESTING.md dit ce qui tourne vraiment. Un outil marqué `en place` est lancé quelque part ; une couche
//! `prévu (Px-Ty)` renvoie à une tâche encore ouverte du PLAN.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

type TestResult = Result<(), Box<dyn Error>>;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Textes où un outil en place doit apparaître : CI, recettes, outils épinglés, dépendances Rust et npm.
fn where_tools_run() -> Result<String, Box<dyn Error>> {
    let mut paths = vec![root().join("justfile"), root().join("tools.toml"), root().join("e2e/package.json")];
    for dir in [root().join(".github/workflows"), root().join("crates")] {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "yml") {
                paths.push(path);
            } else if path.join("Cargo.toml").is_file() {
                paths.push(path.join("Cargo.toml"));
            }
        }
    }
    let mut all = String::new();
    for path in paths {
        all.push_str(&fs::read_to_string(&path)?);
    }
    Ok(all)
}

/// Lignes du tableau de la §1 : (colonne Outil, colonne État).
fn layers(testing: &str) -> Vec<(String, String)> {
    let section = testing.split("## 1.").nth(1).and_then(|s| s.split("## 2.").next()).unwrap_or_default();
    section
        .lines()
        .filter(|l| l.starts_with("| ") && !l.starts_with("| Couche"))
        .filter_map(|l| {
            let cells: Vec<&str> = l.trim_matches('|').split(" | ").map(str::trim).collect();
            Some((cells.get(1)?.to_string(), cells.get(4)?.to_string()))
        })
        .collect()
}

/// Mots entre accents graves.
fn quoted(cell: &str) -> Vec<String> {
    cell.split('`').skip(1).step_by(2).map(str::to_owned).collect()
}

#[test]
fn ac_p2_t2a_testing_doc_matches_reality() -> TestResult {
    let testing = fs::read_to_string(root().join("docs/TESTING.md"))?;
    let plan = fs::read_to_string(root().join("docs/PLAN.md"))?;
    let config = where_tools_run()?;
    let rows = layers(&testing);
    assert!(rows.len() >= 10, "tableau de la §1 introuvable ou tronqué");
    for (tool, state) in &rows {
        if state.starts_with("en place") {
            let named: Vec<String> =
                quoted(tool).into_iter().filter(|t| !t.contains('/') && !t.contains('*')).collect();
            for name in named {
                let bare = name.split([' ', ':', '(']).next().unwrap_or_default();
                assert!(config.contains(bare), "TESTING §1 : `{bare}` est marqué en place mais n'est lancé nulle part");
            }
        } else if let Some(task) = state.strip_prefix("prévu (").and_then(|s| s.split(')').next()) {
            let open = format!("**[ ] {task}");
            assert!(
                plan.contains(&open),
                "TESTING §1 : « prévu ({task}) » mais {task} n'est pas une tâche ouverte du PLAN"
            );
        } else {
            assert_eq!(state, "non planifié", "TESTING §1 : état inconnu pour {tool}");
        }
    }
    Ok(())
}
