//! Règles de structure du dépôt, vérifiées par `cargo metadata`.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::process::Command;

use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;

/// Crates d'entrée/sortie qui ne doivent jamais apparaître sous `domain`.
const IO_CRATES: [&str; 4] = ["tokio", "sqlx", "reqwest", "axum"];

const ADR_0012: &str = include_str!("../../../docs/adr/0012-dependances-p0.md");
const ADR_0015: &str = include_str!("../../../docs/adr/0015-dependances-p1.md");

fn metadata() -> Result<Value, Box<dyn Error>> {
    let out = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--locked"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()?;
    if !out.status.success() {
        return Err(format!("cargo metadata a échoué : {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(serde_json::from_slice(&out.stdout)?)
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a Vec<Value>, Box<dyn Error>> {
    value.get(key).and_then(Value::as_array).ok_or_else(|| format!("clé « {key} » absente").into())
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    value.get(key).and_then(Value::as_str).ok_or_else(|| format!("clé « {key} » absente").into())
}

struct Pkg {
    name: String,
    version: String,
    is_member: bool,
}

/// Identifiant du paquet → description.
fn packages(meta: &Value) -> Result<BTreeMap<String, Pkg>, Box<dyn Error>> {
    let members: BTreeSet<&str> = array(meta, "workspace_members")?.iter().filter_map(Value::as_str).collect();
    let mut map = BTreeMap::new();
    for pkg in array(meta, "packages")? {
        let id = text(pkg, "id")?;
        map.insert(
            id.to_string(),
            Pkg {
                name: text(pkg, "name")?.to_string(),
                version: text(pkg, "version")?.to_string(),
                is_member: members.contains(id),
            },
        );
    }
    Ok(map)
}

/// Noms de toutes les crates atteignables depuis la crate `root` (tous types de dépendances).
fn closure(meta: &Value, root: &str) -> Result<BTreeSet<String>, Box<dyn Error>> {
    let pkgs = packages(meta)?;
    let nodes = meta.get("resolve").map(|r| array(r, "nodes")).ok_or("resolve absent")??;
    let deps_of: BTreeMap<&str, Vec<&str>> = nodes
        .iter()
        .map(|n| {
            let id = text(n, "id")?;
            let deps = array(n, "dependencies")?.iter().filter_map(Value::as_str).collect();
            Ok((id, deps))
        })
        .collect::<Result<_, Box<dyn Error>>>()?;
    let start = pkgs
        .iter()
        .find(|(_, p)| p.is_member && p.name == root)
        .map(|(id, _)| id.as_str())
        .ok_or_else(|| format!("la crate « {root} » n'est pas dans le workspace"))?;
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut todo = vec![start];
    while let Some(id) = todo.pop() {
        if seen.insert(id) {
            todo.extend(deps_of.get(id).into_iter().flatten().copied());
        }
    }
    Ok(seen.iter().filter_map(|id| pkgs.get(*id)).map(|p| p.name.clone()).collect())
}

#[test]
fn ac_p0_t1_domain_has_no_io_deps() -> TestResult {
    let reached = closure(&metadata()?, "domain")?;
    let forbidden: Vec<&str> = IO_CRATES.into_iter().filter(|c| reached.contains(*c)).collect();
    assert!(forbidden.is_empty(), "domain dépend de crates d'I/O : {forbidden:?}");
    Ok(())
}

/// Une ligne des ADR 0012 (P0) et 0015 (P1) : (version de référence, crate de test uniquement ?).
fn adr_allowlist() -> BTreeMap<String, ((u64, u64, u64), bool)> {
    let mut list = BTreeMap::new();
    let mut test_only = false;
    for line in ADR_0012.lines().chain(ADR_0015.lines()) {
        if line.starts_with("## ") {
            test_only = line.contains("test");
        }
        let mut cells = line.split('|').map(str::trim).skip(1);
        let (Some(name), Some(version)) = (cells.next(), cells.next()) else { continue };
        let (Some(name), Some(version)) = (name.strip_prefix('`'), parse_version(version)) else { continue };
        list.insert(name.trim_end_matches('`').to_string(), (version, test_only));
    }
    list
}

/// Les métadonnées de build (`1.2.3+spec-1.1.0`) sont ignorées, comme le veut SemVer.
fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let core = text.split_once('+').map_or(text, |(core, _)| core);
    let mut parts = core.split('.').map(|p| p.parse::<u64>());
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(Ok(a)), Some(Ok(b)), Some(Ok(c)), None) => Some((a, b, c)),
        _ => None,
    }
}

/// Version du `Cargo.lock` acceptable : même série de compatibilité que l'ADR, jamais plus ancienne.
/// Les mises à jour mineures passent par Renovate ; un changement de série exige un accord explicite.
fn lock_version_ok(adr: (u64, u64, u64), lock: (u64, u64, u64)) -> bool {
    let same_series = if adr.0 > 0 { lock.0 == adr.0 } else { lock.0 == 0 && lock.1 == adr.1 };
    same_series && lock >= adr
}

#[test]
fn ac_p0_t1_direct_deps_in_adr_0012() -> TestResult {
    let meta = metadata()?;
    let allowed = adr_allowlist();
    assert!(allowed.len() > 25, "liste de l'ADR 0012 illisible ({} crates)", allowed.len());
    let pkgs = packages(&meta)?;
    let nodes = meta.get("resolve").map(|r| array(r, "nodes")).ok_or("resolve absent")??;
    let mut problems = Vec::new();
    for node in nodes {
        let Some(member) = pkgs.get(text(node, "id")?).filter(|p| p.is_member) else { continue };
        let member_name = &member.name;
        for dep in array(node, "deps")? {
            let Some(Pkg { name, version, is_member: false }) = pkgs.get(text(dep, "pkg")?) else { continue };
            let dev_only =
                array(dep, "dep_kinds")?.iter().all(|k| k.get("kind").and_then(Value::as_str) == Some("dev"));
            let Some((adr_version, test_only)) = allowed.get(name) else {
                problems.push(format!("{member_name} → {name} {version} : absente des ADR 0012 et 0015"));
                continue;
            };
            if *test_only && !dev_only {
                problems.push(format!("{member_name} → {name} : crate de test utilisée hors [dev-dependencies]"));
            }
            match parse_version(version) {
                Some(v) if lock_version_ok(*adr_version, v) => {}
                _ => problems.push(format!("{member_name} → {name} {version} : version hors de la série de l'ADR")),
            }
        }
    }
    assert!(problems.is_empty(), "dépendances directes non conformes :\n{}", problems.join("\n"));
    Ok(())
}

/// Code de production de chaque crate : tous les fichiers `.rs` sous `crates/*/src`.
fn production_sources() -> Result<Vec<(std::path::PathBuf, String)>, Box<dyn Error>> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut pending: Vec<std::path::PathBuf> = Vec::new();
    for krate in std::fs::read_dir(&root)? {
        pending.push(krate?.path().join("src"));
    }
    let mut found = Vec::new();
    while let Some(dir) = pending.pop() {
        if !dir.is_dir() {
            continue;
        }
        for entry in std::fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path)?;
                found.push((path, text));
            }
        }
    }
    Ok(found)
}

/// Règle « jamais de SQL interpolé » (CLAUDE.md) : depuis sqlx 0.9, une requête qui n'est pas une chaîne constante ne compile
/// qu'enveloppée dans `AssertSqlSafe`. Le code de production n'en a jamais besoin ; seuls les tests peuvent l'employer.
/// Une exception nommée : `testkit/src/db.rs` (base de test modèle, P2-T2c). Code de test, jamais dans le binaire
/// (`testkit` n'est qu'une dépendance de test : `ac_p0_t5c_testkit_only_dev_dependency`), qui doit écrire des noms de
/// base que `CREATE DATABASE` ne prend pas en paramètre (noms vérifiés par `DbName`).
#[test]
fn ac_p0_t5c_sql_never_built_at_runtime() -> TestResult {
    let sources = production_sources()?;
    assert!(sources.len() > 50, "sources de production introuvables ({} fichiers)", sources.len());
    let test_db = std::path::Path::new("testkit").join("src").join("db.rs");
    for (path, text) in sources.iter().filter(|(path, _)| !path.ends_with(&test_db)) {
        assert!(!text.contains("AssertSqlSafe"), "requête SQL construite à l'exécution : {}", path.display());
    }
    Ok(())
}

/// P2-T2c : `sqlx::migrate!` embarque les migrations à la compilation sans suivre leur dossier. Toute crate qui l'appelle
/// a un `build.rs` qui demande de recompiler quand ce dossier change ; sinon une migration ajoutée laisserait les tests
/// (base modèle de `testkit`) ou le binaire (`store`) sur l'ancienne liste.
#[test]
fn ac_p2_t2c_migrate_macro_rebuilds_on_new_migration() -> TestResult {
    let mut checked = 0;
    for (path, text) in &production_sources()? {
        let mut rest = text.as_str();
        while let Some(start) = rest.find("sqlx::migrate!(\"") {
            let after = &rest[start + "sqlx::migrate!(\"".len()..];
            let Some(end) = after.find('"') else { return Err(format!("appel illisible : {}", path.display()).into()) };
            let dir = after[..end].trim_start_matches("./");
            let krate = path.ancestors().find(|p| p.join("Cargo.toml").is_file()).ok_or("crate introuvable")?;
            let build = std::fs::read_to_string(krate.join("build.rs")).unwrap_or_default();
            assert!(
                build.contains(&format!("cargo:rerun-if-changed={dir}\"")),
                "{} : `sqlx::migrate!(\"{dir}\")` sans `cargo:rerun-if-changed={dir}` dans build.rs",
                path.display()
            );
            checked += 1;
            rest = &after[end..];
        }
    }
    assert!(checked >= 2, "appels à sqlx::migrate! introuvables ({checked})");
    Ok(())
}

/// ADR 0017 : `ring` a quitté le projet (aucun échange de clés post-quantique) ; un retour, même indirect, se voit ici.
/// On lit l'arbre compilé (`cargo tree`, fonctionnalités comprises) : `Cargo.lock` et `cargo metadata` gardent `ring`, dépendance
/// optionnelle de rustls-webpki, qui n'est jamais compilée.
#[test]
fn ac_p1_t1b_no_ring_in_binary() -> TestResult {
    let out = Command::new(env!("CARGO"))
        .args([
            "tree",
            "--locked",
            "-p",
            "app",
            "-e",
            "normal,build",
            "--target",
            "all",
            "--prefix",
            "none",
            "--format",
            "{p}",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()?;
    if !out.status.success() {
        return Err(format!("cargo tree a échoué : {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    let tree = String::from_utf8(out.stdout)?;
    let names: BTreeSet<&str> = tree.lines().filter_map(|l| l.split(' ').next()).collect();
    assert!(names.contains("aws-lc-rs") && names.contains("rustls"), "arbre du binaire incomplet");
    assert!(!names.contains("ring"), "ring est revenu dans le binaire");
    Ok(())
}

/// Réglages de lint d'un `Cargo.toml`, `outil/règle` → valeur : les tables `[<table>.rust]` et `[<table>.clippy]`.
fn lints(toml: &str, table: &str) -> BTreeMap<String, String> {
    let mut tool = None;
    let mut found = BTreeMap::new();
    for line in toml.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        if let Some(header) = line.strip_prefix('[') {
            tool = header.trim_end_matches(']').strip_prefix(table).and_then(|rest| rest.strip_prefix('.'));
        } else if let (Some(tool), Some((rule, level))) = (tool, line.split_once('=')) {
            found.insert(format!("{tool}/{}", rule.trim()), level.trim().to_owned());
        }
    }
    found
}

/// Ce que chaque crate ajoute aux règles du workspace, décidé une fois ici (les raisons sont dans son `Cargo.toml`).
const LINT_EXCEPTIONS: [(&str, &[(&str, &str)]); 3] = [
    ("authn", &[("clippy/disallowed_methods", "\"allow\"")]),
    (
        "domain",
        &[
            ("clippy/disallowed_methods", "\"allow\""),
            ("clippy/missing_errors_doc", "\"allow\""),
            ("clippy/module_name_repetitions", "\"allow\""),
            ("clippy/must_use_candidate", "\"allow\""),
            ("clippy/pedantic", "{ level = \"deny\", priority = -1 }"),
            ("rust/unexpected_cfgs", "{ level = \"warn\", check-cfg = [\"cfg(kani)\"] }"),
        ],
    ),
    ("testkit", &[("clippy/disallowed_methods", "\"allow\"")]),
];

/// Écarts entre les règles de lint d'une crate et celles du workspace, exceptions ci-dessus comprises.
fn lint_problem(name: &str, manifest: &str, workspace: &BTreeMap<String, String>) -> Option<String> {
    let exceptions = LINT_EXCEPTIONS.iter().find(|(n, _)| *n == name).map(|(_, rules)| *rules);
    let inherits =
        manifest.lines().any(|l| l.trim() == "[lints]") && manifest.lines().any(|l| l.trim() == "workspace = true");
    let Some(exceptions) = exceptions else {
        return (!inherits).then(|| format!("{name} : `[lints] workspace = true` absent"));
    };
    let mut expected = workspace.clone();
    expected.extend(exceptions.iter().map(|(rule, level)| ((*rule).to_owned(), (*level).to_owned())));
    let actual = lints(manifest, "lints");
    (actual != expected).then(|| format!("{name} : règles {actual:?}, attendues {expected:?}"))
}

/// Audit du 22 déc. 2026 (A1) : `domain`, `authn` et `testkit` recopient les règles du workspace (Cargo ne sait pas les
/// étendre). Une règle ajoutée au workspace doit l'être dans ces copies, et toute autre crate en hérite.
#[test]
fn ac_p0_t1_lints_same_in_every_crate() -> TestResult {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let workspace = lints(&std::fs::read_to_string(root.join("Cargo.toml"))?, "workspace.lints");
    assert!(workspace.len() >= 5, "règles du workspace illisibles : {workspace:?}");
    let mut problems = Vec::new();
    let meta = metadata()?;
    let members = packages(&meta)?.into_iter().filter(|(_, p)| p.is_member).map(|(id, p)| (id, p.name));
    let members: BTreeMap<String, String> = members.collect();
    assert!(members.len() > 10, "crates illisibles");
    for pkg in array(&meta, "packages")? {
        let Some(name) = members.get(text(pkg, "id")?) else { continue };
        problems.extend(lint_problem(name, &std::fs::read_to_string(text(pkg, "manifest_path")?)?, &workspace));
    }
    assert!(problems.is_empty(), "règles de lint différentes du workspace :\n{}", problems.join("\n"));

    // La comparaison voit une règle oubliée, affaiblie ou levée en plus, et une crate sans règles.
    let mut stricter = workspace.clone();
    stricter.insert("clippy/todo".into(), "\"deny\"".into());
    let authn = std::fs::read_to_string(root.join("crates/authn/Cargo.toml"))?;
    assert!(lint_problem("authn", &authn, &stricter).is_some(), "règle nouvelle du workspace oubliée");
    let weaker = authn.replace("panic = \"deny\"", "panic = \"warn\"");
    assert!(lint_problem("authn", &weaker, &workspace).is_some(), "règle affaiblie");
    let extra = authn.replace("panic = \"deny\"", "panic = \"deny\"\ntodo = \"allow\"");
    assert!(lint_problem("authn", &extra, &workspace).is_some(), "exception de plus");
    assert!(lint_problem("store", "[package]\nname = \"store\"\n", &workspace).is_some(), "aucune règle");
    Ok(())
}
