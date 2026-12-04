//! Matrice de traçabilité (docs/TRACEABILITY.md) : exigence → tâche → test.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

type TestResult = Result<(), Box<dyn Error>>;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(rel: &str) -> Result<String, Box<dyn Error>> {
    Ok(fs::read_to_string(root().join(rel))?)
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

/// Occurrences de `prefix` qui ne suivent pas une lettre ou un chiffre, avec le texte qui suit.
fn tokens<'a>(text: &'a str, prefix: &str) -> Vec<&'a str> {
    let starts = text.match_indices(prefix).map(|(i, _)| i);
    starts
        .filter(|i| !text.get(..*i).and_then(|t| t.chars().last()).is_some_and(is_word))
        .filter_map(|i| text.get(i..))
        .collect()
}

/// Critères `AC-…` : majuscules et tirets, mot puis nombre final (exclut `AC-1` et `AC-XXX-n`).
fn ac_ids(text: &str) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for rest in tokens(text, "AC-") {
        let token: String =
            rest.chars().take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == '-').collect();
        let parts: Vec<&str> = token.trim_end_matches('-').split('-').collect();
        let numeric = |p: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit());
        let word = |p: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_uppercase());
        if parts.last().is_some_and(|p| numeric(p)) && parts.iter().skip(1).any(|p| word(p)) {
            ids.insert(parts.join("-"));
        }
    }
    ids
}

/// Sépare les chiffres de tête du reste.
fn split_digits(s: &str) -> (&str, &str) {
    s.split_at_checked(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len())).unwrap_or((s, ""))
}

/// Identifiants de tâche du PLAN (`P0-T1`, `P0-T5c`) trouvés dans un texte.
fn task_ids(text: &str) -> Vec<String> {
    let parse = |rest: &str| -> Option<String> {
        let (phase, rest) = split_digits(rest.strip_prefix('P')?);
        let (number, rest) = split_digits(rest.strip_prefix("-T")?);
        let mut after = rest.chars();
        let letter = after.next().filter(char::is_ascii_lowercase).filter(|_| !after.next().is_some_and(is_word));
        (!phase.is_empty() && !number.is_empty())
            .then(|| format!("P{phase}-T{number}{}", letter.map(String::from).unwrap_or_default()))
    };
    tokens(text, "P").into_iter().filter_map(parse).collect()
}

/// Statut de chaque tâche du PLAN : `x` fait, `~` en cours, espace à faire.
fn plan_status(plan: &str) -> BTreeMap<String, char> {
    let mut map = BTreeMap::new();
    for line in plan.lines() {
        for (i, _) in line.match_indices('[') {
            let mark = line.get(i + 1..i + 2).and_then(|m| m.chars().next());
            let rest = line.get(i + 2..).and_then(|r| r.strip_prefix("] ")).filter(|r| r.starts_with('P'));
            if let (Some(mark @ ('x' | '~' | ' ')), Some(rest)) = (mark, rest)
                && let Some(id) = task_ids(rest).into_iter().next()
            {
                map.insert(id, mark);
            }
        }
    }
    map
}

/// Lignes de tableau Markdown, découpées en cellules.
fn rows(text: &str) -> Vec<Vec<&str>> {
    let table = text.lines().filter(|l| l.starts_with('|'));
    table.map(|l| l.trim_matches('|').split('|').map(str::trim).collect()).collect()
}

/// Noms de tests ou de preuves cités entre accents graves (`ac_…`, `prop_…`, `kani_…`).
fn cited_tests(cell: &str) -> Vec<&str> {
    let named = |s: &&str| ["ac_", "prop_", "kani_"].iter().any(|p| s.starts_with(p));
    let chars = |s: &&str| s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '*');
    cell.split('`').skip(1).step_by(2).filter(named).filter(chars).collect()
}

/// Source du dépôt hors documentation : (fichier Rust ?, contenu).
fn sources(dir: &Path, out: &mut Vec<(bool, String)>) -> TestResult {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if path.is_dir() {
            if !["target", ".git", ".claude", "docs", "node_modules"].contains(&name) {
                sources(&path, out)?;
            }
        } else if let Some(ext @ ("rs" | "ts" | "js")) = path.extension().and_then(|e| e.to_str()) {
            out.push((ext == "rs", fs::read_to_string(&path)?));
        }
    }
    Ok(())
}

fn test_exists(name: &str, code: &[(bool, String)]) -> bool {
    let prefix = name.trim_end_matches('*');
    code.iter().any(|(rust, text)| if *rust { text.contains(&format!("fn {prefix}")) } else { text.contains(prefix) })
}

/// Tâches de `row_tasks` compatibles avec un nom `ac_p1_t8_…` (`P1-T8` couvre `P1-T8b`, pas `P1-T10`).
fn tasks_for<'a>(name: &str, row_tasks: &'a [String]) -> Vec<&'a String> {
    let mut parts = name.split('_');
    if parts.next() != Some("ac") {
        return row_tasks.iter().collect();
    }
    let (phase, task) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let token = format!("{}-{}", phase.to_uppercase(), task.replacen('t', "T", 1));
    let rest_ok = |t: &String| {
        t.strip_prefix(&token)
            .is_some_and(|r| r.is_empty() || (r.len() == 1 && r.chars().all(|c| c.is_ascii_lowercase())))
    };
    row_tasks.iter().filter(|t| rest_ok(t)).collect()
}

#[test]
fn ac_p0_t1_traceability_complete() -> TestResult {
    let (spec, plan, matrix) = (read("docs/SPEC.md")?, read("docs/PLAN.md")?, read("docs/TRACEABILITY.md")?);
    let (status, rows) = (plan_status(&plan), rows(&matrix));
    let mut code = Vec::new();
    sources(&root(), &mut code)?;
    let mut problems = Vec::new();

    assert!(status.len() > 30 && ac_ids(&spec).len() > 30, "PLAN ou SPEC illisibles");
    for ac in ac_ids(&spec) {
        let row = rows.iter().find(|r| r.first().is_some_and(|c| ac_ids(c).contains(&ac)));
        let has_task = row.is_some_and(|r| r.get(1).is_some_and(|c| !task_ids(c).is_empty()));
        let has_proof = row.is_some_and(|r| r.get(2).is_some_and(|c| !c.is_empty()));
        if !(has_task && has_proof) {
            problems.push(format!("{ac} : absent de TRACEABILITY.md, ou sans tâche, ou sans test"));
        }
    }
    for row in &rows {
        let tasks = row.get(1).map(|c| task_ids(c)).unwrap_or_default();
        for task in tasks.iter().filter(|t| !status.contains_key(*t)) {
            problems.push(format!("{task} : tâche citée mais absente de PLAN.md"));
        }
        for name in row.get(2).map(|c| cited_tests(c)).unwrap_or_default() {
            let owners = tasks_for(name, &tasks);
            if owners.is_empty() {
                problems.push(format!("{name} : son nom ne correspond à aucune tâche de sa ligne"));
            } else if owners.iter().all(|t| status.get(*t) == Some(&'x')) && !test_exists(name, &code) {
                problems.push(format!("{name} : tâche terminée mais test introuvable dans le code"));
            }
        }
    }
    assert!(problems.is_empty(), "traçabilité incomplète :\n{}", problems.join("\n"));
    Ok(())
}
