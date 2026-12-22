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

/// Marque d'un test annoncé pour un travail pas encore fait, juste après son nom : `ac_…` (à écrire).
const TO_WRITE: &str = " (à écrire)";

/// Noms de tests ou de preuves cités entre accents graves (`ac_…`, `prop_…`, `kani_…`), et s'ils portent la marque.
fn cited_tests(cell: &str) -> Vec<(&str, bool)> {
    let named = |s: &str| ["ac_", "prop_", "kani_"].iter().any(|p| s.starts_with(p));
    let chars = |s: &str| s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '*');
    let parts: Vec<&str> = cell.split('`').collect();
    let pairs = parts.iter().skip(1).step_by(2).zip(parts.iter().skip(2).step_by(2));
    pairs.filter(|(s, _)| named(s) && chars(s)).map(|(s, after)| (*s, after.starts_with(TO_WRITE))).collect()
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

/// Noms des tests et des preuves écrits dans le code : en Rust, les fonctions qui portent un attribut de test ou de
/// preuve ; pour le navigateur, les appels `test("…"`. Un nom dans un commentaire ne compte pas.
fn written_tests(code: &[(bool, String)]) -> BTreeSet<&str> {
    let mut names = BTreeSet::new();
    for (rust, text) in code {
        let mut is_test = false;
        for line in text.lines().map(str::trim_start) {
            if !rust {
                names.extend(line.strip_prefix("test(\"").and_then(|rest| rest.split_once('"')).map(|(name, _)| name));
            } else if line.starts_with("#[") {
                // Sans le crochet ouvrant : la CI compte les preuves en cherchant l'attribut complet dans tout `crates/`.
                is_test |= ["#[test]", "::test]", "::test(", "kani::proof"].iter().any(|mark| line.contains(mark));
            } else if !line.starts_with("//") {
                let function = line.strip_prefix("async ").unwrap_or(line).strip_prefix("fn ");
                names.extend(function.filter(|_| is_test).and_then(|rest| rest.split_once('(')).map(|(name, _)| name));
                is_test = false;
            }
        }
    }
    names
}

/// Le test cité existe, à ce nom exact ; `ac_…_*` désigne une famille d'au moins un test.
fn test_exists(name: &str, written: &BTreeSet<&str>) -> bool {
    name.strip_suffix('*').map_or_else(|| written.contains(name), |start| written.iter().any(|t| t.starts_with(start)))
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

/// Ce qui ne va pas dans les tests cités par une ligne de la matrice. Chaque test cité existe, que sa tâche soit finie
/// ou non ; seul un test marqué « (à écrire) » peut manquer, tant que sa tâche n'est pas finie.
fn test_problems(row: &[&str], status: &BTreeMap<String, char>, written: &BTreeSet<&str>) -> Vec<String> {
    let mut problems = Vec::new();
    let tasks = row.get(1).map(|c| task_ids(c)).unwrap_or_default();
    for (name, to_write) in row.get(2).map(|c| cited_tests(c)).unwrap_or_default() {
        let owners = tasks_for(name, &tasks);
        let done = owners.iter().all(|t| status.get(*t) == Some(&'x'));
        let problem = match (test_exists(name, written), to_write) {
            _ if owners.is_empty() => "son nom ne correspond à aucune tâche de sa ligne",
            (true, true) => "le test existe : retirer la marque « (à écrire) »",
            (false, true) if done => "tâche terminée mais test encore « à écrire »",
            (false, false) => "test introuvable dans le code (travail pas encore fait : marquer « (à écrire) »)",
            (true, false) | (false, true) => continue,
        };
        problems.push(format!("{name} : {problem}"));
    }
    problems
}

#[test]
fn ac_p0_t1_traceability_complete() -> TestResult {
    let (spec, plan, matrix) = (read("docs/SPEC.md")?, read("docs/PLAN.md")?, read("docs/TRACEABILITY.md")?);
    let (status, rows) = (plan_status(&plan), rows(&matrix));
    let mut code = Vec::new();
    sources(&root(), &mut code)?;
    let written = written_tests(&code);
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
        problems.extend(test_problems(row, &status, &written));
    }
    assert!(problems.is_empty(), "traçabilité incomplète :\n{}", problems.join("\n"));
    Ok(())
}

/// Un plan inventé : une tâche finie, une en cours, une à faire.
fn sample_status() -> BTreeMap<String, char> {
    plan_status("**[x] P1-T1 — Faite**\n**[~] P1-T2 — En cours**\n**[ ] P1-T3 — À faire**\n")
}

fn problems_of(task: &str, cell: &str, code: &[(bool, String)]) -> Vec<String> {
    test_problems(&["AC-X-1", task, cell], &sample_status(), &written_tests(code))
}

/// Audit du 22 déc. 2026 (T1) : un test absent se voit, que sa tâche soit finie, en cours ou à faire.
#[test]
fn ac_p0_t1_traceability_checks_open_tasks() {
    let code = [(true, "#[test]\nfn ac_p1_t2_present() {}\n".to_owned())];
    for task in ["P1-T1", "P1-T2", "P1-T3"] {
        let name = format!("`ac_{}_gone`", task.to_lowercase().replace('-', "_"));
        assert_eq!(problems_of(task, &name, &code).len(), 1, "{task}");
    }
    assert_eq!(problems_of("P1-T2", "`ac_p1_t2_present`", &code), Vec::<String>::new());
}

/// La marque « (à écrire) » annonce un test futur : refusée dès que le test existe ou que sa tâche est finie.
#[test]
fn ac_p0_t1_traceability_to_write_only_while_missing() {
    let code = [(true, "#[test]\nfn ac_p1_t2_present() {}\n".to_owned())];
    let cell = "`ac_p1_t2_later` (à écrire), `ac_p1_t2_present`";
    assert_eq!(problems_of("P1-T2", cell, &code), Vec::<String>::new());
    // La marque ne vaut que pour le nom qu'elle suit.
    assert_eq!(problems_of("P1-T2", "`ac_p1_t2_gone`, `ac_p1_t2_later` (à écrire)", &code).len(), 1);
    assert_eq!(problems_of("P1-T2", "`ac_p1_t2_present` (à écrire)", &code).len(), 1, "le test existe");
    assert_eq!(problems_of("P1-T1", "`ac_p1_t1_later` (à écrire)", &code).len(), 1, "tâche finie");
}

/// Audit du 22 déc. 2026 (T6) : ni un voisin au nom plus long, ni un commentaire, ni une fonction qui n'est pas un
/// test ne tiennent lieu du test cité.
#[test]
fn ac_p0_t1_traceability_needs_the_exact_test() {
    let missing = |rust: bool, text: &str| problems_of("P1-T1", "`ac_p1_t1_one`", &[(rust, text.to_owned())]).len();
    assert_eq!(missing(true, "#[test]\nfn ac_p1_t1_one_more() {}"), 1, "voisin plus long");
    assert_eq!(missing(true, "// fn ac_p1_t1_one() {}"), 1, "commentaire");
    assert_eq!(missing(true, "/// Doc.\nfn ac_p1_t1_one() {}"), 1, "pas un test");
    assert_eq!(missing(true, "#[test]\nfn other() {}\nfn ac_p1_t1_one() {}"), 1, "l'attribut d'un autre");
    assert_eq!(missing(false, "// test(\"ac_p1_t1_one\", ...)"), 1, "commentaire du navigateur");
    assert_eq!(missing(false, "test(\"ac_p1_t1_one_more\", async () => {"), 1, "voisin du navigateur");
    assert_eq!(missing(true, "#[tokio::test]\n// Pourquoi.\nasync fn ac_p1_t1_one() -> R<()> {"), 0);
    assert_eq!(missing(false, "  test(\"ac_p1_t1_one\", async () => {"), 0);
    assert_eq!(problems_of("P1-T1", "`ac_p1_t1_*`", &[(true, "#[test]\nfn ac_p1_t1_one() {}".into())]).len(), 0);
}
