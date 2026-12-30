//! P0-T4 : seul le code d'authentification fabrique un `Principal` (sinon n'importe qui obtiendrait `CanReception`).
//! Barrière principale : `disallowed-methods` de `clippy.toml` (résout alias, `type` et références de fonction) ;
//! exceptions décidées une fois dans le `Cargo.toml` de `domain` et de `testkit`. La garde textuelle reste en filet
//! pour les fichiers de production de `domain`, couverts par l'exception.

use std::error::Error;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

type TestResult = Result<(), Box<dyn Error>>;

/// Fichiers hors `tests/` autorisés à créer un `Principal`. Tout ajout force une relecture explicite.
/// `testkit` fournit un agent aux tests des autres crates (P0-T5c) ; il n'est sûr que tant que `testkit` reste une
/// dépendance de test, ce que vérifie `ac_p0_t5c_testkit_only_dev_dependency`. La couche session (crate `authn`, P0-T8b)
/// est le seul code livré qui en crée.
const ALLOWED_PRODUCTION_FILES: [&str; 2] = ["crates/testkit/src/principal.rs", "crates/authn/src/lib.rs"];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Code de test, hors production : dossier `tests/` à la racine d'une crate (`crates/<x>/tests/`), tests internes et
/// preuves de `domain`. Un dossier `tests/` placé sous `src/` reste du code de production.
fn is_test_code(relative: &Path) -> bool {
    let mut parts = relative.iter();
    let crate_tests = parts.next() == Some(OsStr::new("crates"))
        && parts.next().is_some()
        && parts.next() == Some(OsStr::new("tests"));
    crate_tests
        || relative.ends_with("crates/domain/src/conversation_tests.rs")
        || relative.ends_with("crates/domain/src/proofs.rs")
}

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
fn ac_p0_t4_principal_built_only_by_authn() -> TestResult {
    let root = root();
    let mut files = Vec::new();
    rust_files(&root, &mut files)?;
    let needle = format!("{}::new", "Principal"); // construit ici pour que ce fichier ne se détecte pas lui-même
    let mut offenders = Vec::new();
    for file in &files {
        let relative = file.strip_prefix(&root)?;
        let allowed = ALLOWED_PRODUCTION_FILES.iter().any(|a| relative.ends_with(a));
        if !is_test_code(relative) && !allowed && fs::read_to_string(file)?.contains(&needle) {
            offenders.push(relative.display().to_string());
        }
    }
    assert!(offenders.is_empty(), "`Principal` créé hors de la couche d'authentification :\n{}", offenders.join("\n"));
    assert!(!is_test_code(Path::new("crates/web/src/tests/session.rs")), "`src/tests/` est de la production");
    Ok(())
}

/// P0-T8b : seules `domain`, `testkit` et `authn` lèvent `disallowed-methods` (exception déclarée dans leur
/// `Cargo.toml`). Un `clippy.toml` propre à une crate (`jobs`, P1-T5c ; `app`, pour `CanExportPerson`, P2-T8b3) remplace le fichier racine :
/// il doit garder `Principal::new` interdit.
#[test]
fn ac_p0_t8b_principal_only_from_authn() -> TestResult {
    let mut allowed = Vec::new();
    for entry in fs::read_dir(root().join("crates"))? {
        let dir = entry?.path();
        let manifest = dir.join("Cargo.toml");
        if manifest.is_file() && fs::read_to_string(&manifest)?.contains("disallowed_methods = \"allow\"") {
            allowed.push(dir.file_name().and_then(OsStr::to_str).unwrap_or("").to_owned());
        }
    }
    allowed.sort();
    assert_eq!(allowed, ["authn", "domain", "testkit"]);
    let mut configs = Vec::new();
    for entry in fs::read_dir(root().join("crates"))? {
        let config = entry?.path().join("clippy.toml");
        if config.is_file() {
            let text = fs::read_to_string(&config)?;
            assert!(text.contains("path = \"domain::authz::Principal::new\""), "{}", config.display());
            configs.push(config.parent().and_then(Path::file_name).and_then(OsStr::to_str).unwrap_or("").to_owned());
        }
    }
    configs.sort();
    assert_eq!(configs, ["app", "jobs"], "clippy.toml propres à une crate");
    Ok(())
}

/// `testkit` crée des `Principal` : il ne doit figurer que dans les `[dev-dependencies]`, jamais dans le code livré.
#[test]
fn ac_p0_t5c_testkit_only_dev_dependency() -> TestResult {
    let mut manifests = vec![root().join("Cargo.toml")];
    for entry in fs::read_dir(root().join("crates"))? {
        manifests.push(entry?.path().join("Cargo.toml"));
    }
    let mut offenders = Vec::new();
    for manifest in manifests.iter().filter(|m| m.is_file()) {
        let mut section = String::new();
        for line in fs::read_to_string(manifest)?.lines().map(str::trim) {
            if line.starts_with('[') {
                section = line.to_owned();
                if section.contains("testkit") && section != "[dev-dependencies.testkit]" {
                    offenders.push(format!("{} {section}", manifest.display()));
                }
            } else if line.starts_with("testkit") && section != "[dev-dependencies]" {
                offenders.push(format!("{} {section}", manifest.display()));
            }
        }
    }
    assert!(offenders.is_empty(), "`testkit` hors des dépendances de test :\n{}", offenders.join("\n"));
    Ok(())
}

/// Une crate hors de l'espace de travail, avec le `clippy.toml` du dépôt, qui appelle `Principal::new` par un alias
/// d'import, un alias de type et une référence de fonction : clippy doit refuser les trois appels.
const PROBE: &str = "use domain::authz::Principal as SessionUser;
use domain::authz::{AccountState, Denied};
use domain::{AgentId, Role};
type Alias = domain::authz::Principal;
pub fn by_import(a: AgentId) -> Result<SessionUser, Denied> { SessionUser::new(a, Role::Admin, (domain::rights::Extras::EMPTY, domain::role_rights::RoleRights::STARTING), AccountState::Active) }
pub fn by_type(a: AgentId) -> Result<Alias, Denied> { Alias::new(a, Role::Admin, (domain::rights::Extras::EMPTY, domain::role_rights::RoleRights::STARTING), AccountState::Active) }
pub fn by_reference(a: AgentId) -> Result<Alias, Denied> { let mk = Alias::new; mk(a, Role::Admin, (domain::rights::Extras::EMPTY, domain::role_rights::RoleRights::STARTING), AccountState::Active) }
";

/// Lance clippy, avec le `clippy.toml` du dépôt, sur une crate `source` hors de l'espace de travail ; rend sa sortie
/// d'erreur si clippy a échoué.
fn clippy_probe(name: &str, source: &str) -> Result<Option<String>, Box<dyn Error>> {
    let root = root().canonicalize()?;
    let probe = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    fs::create_dir_all(probe.join("src"))?;
    let domain = root.join("crates/domain");
    let manifest = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n\
         [workspace]\n\n[dependencies]\ndomain = {{ path = {:?} }}\n",
        domain.display().to_string()
    );
    fs::write(probe.join("Cargo.toml"), manifest)?;
    fs::write(probe.join("src/lib.rs"), source)?;
    fs::copy(root.join("clippy.toml"), probe.join("clippy.toml"))?;
    fs::copy(root.join("Cargo.lock"), probe.join("Cargo.lock"))?; // mêmes versions, sans réseau
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let output = Command::new(cargo)
        .args(["clippy", "--offline", "--quiet", "--target-dir"])
        .arg(probe.join("target"))
        .args(["--", "-D", "warnings"])
        .current_dir(&probe)
        .output()?;
    Ok((!output.status.success()).then(|| String::from_utf8_lossy(&output.stderr).into_owned()))
}

#[test]
fn ac_p0_t4_principal_new_refused_by_clippy() -> TestResult {
    let stderr = clippy_probe("principal-probe", PROBE)?.unwrap_or_default();
    let refused = stderr.matches("use of a disallowed method `domain::authz::Principal::new`").count();
    assert!(refused == 3, "clippy doit refuser les 3 appels, vu {refused} :\n{stderr}");
    Ok(())
}

/// P1-T1 : la capacité système de réception se crée seulement dans le job de réception (exception de crate relue
/// quand ce job arrivera, P1-T2). Même barrière que `Principal::new` : alias d'import, de type, référence de fonction.
const INGEST_PROBE: &str = "use domain::authz::CanIngest as Reception;
type Alias = domain::authz::CanIngest;
pub fn by_import() -> Reception { Reception::for_reception_job() }
pub fn by_type() -> Alias { Alias::for_reception_job() }
pub fn by_reference() -> Alias { let mk = Alias::for_reception_job; mk() }
";

#[test]
fn ac_p1_t1_ingest_capability_refused_by_clippy() -> TestResult {
    let stderr = clippy_probe("ingest-probe", INGEST_PROBE)?.unwrap_or_default();
    let refused = stderr.matches("use of a disallowed method `domain::authz::CanIngest::for_reception_job`").count();
    assert!(refused == 3, "clippy doit refuser les 3 appels, vu {refused} :\n{stderr}");
    Ok(())
}

/// Seuls fichiers livrés qui peuvent créer `CanIngest` : sa définition, et le job de traitement (accord de Bello du
/// 4 déc. 2026, ce seul fichier : aucun autre fichier de `jobs`).
fn ingest_allowed(relative: &Path) -> bool {
    ["crates/domain/src/authz.rs", "crates/jobs/src/processing.rs", "crates/testkit/src/reception.rs"]
        .iter()
        .any(|allowed| relative == Path::new(allowed))
}

/// P1-T5c : l'exception de `jobs` ne vaut que pour `processing.rs`, pas pour le reste de la crate ni un fichier homonyme.
#[test]
fn ac_p1_t5_ingest_guard_refuses_other_jobs_files() {
    assert!(ingest_allowed(Path::new("crates/jobs/src/processing.rs")));
    for other in [
        "crates/jobs/src/lib.rs",
        "crates/jobs/src/reception.rs",
        "crates/jobs/src/processing/mod.rs",
        "crates/jobs/src/other/processing.rs",
        "crates/web/src/processing.rs",
        "crates/app/src/main.rs",
    ] {
        assert!(!ingest_allowed(Path::new(other)), "{other}");
    }
}

/// P1-T1 : garde textuelle, comme pour `Principal` : hors des tests, seuls `authz` et le job de traitement (P1-T5c, un
/// seul fichier) mentionnent le constructeur.
#[test]
fn ac_p1_t1_ingest_capability_only_in_authz() -> TestResult {
    let root = root();
    let mut files = Vec::new();
    rust_files(&root, &mut files)?;
    let needle = format!("{}_reception_job", "for"); // construit ici pour que ce fichier ne se détecte pas lui-même
    let mut offenders = Vec::new();
    for file in &files {
        let relative = file.strip_prefix(&root)?;
        let allowed = ingest_allowed(relative);
        if !is_test_code(relative) && !allowed && fs::read_to_string(file)?.contains(&needle) {
            offenders.push(relative.display().to_string());
        }
    }
    assert!(offenders.is_empty(), "`CanIngest` créée hors du job de réception :\n{}", offenders.join("\n"));
    Ok(())
}

/// P1-T9c : la capacité du travailleur d'envoi se crée seulement dans `jobs`, comme `CanIngest`. Même barrière clippy.
const SEND_PROBE: &str = "use domain::authz::CanRecordSend as Worker;
type Alias = domain::authz::CanRecordSend;
pub fn by_import() -> Worker { Worker::for_send_worker() }
pub fn by_type() -> Alias { Alias::for_send_worker() }
pub fn by_reference() -> Alias { let mk = Alias::for_send_worker; mk() }
";

#[test]
fn ac_p1_t9c_record_send_capability_refused_by_clippy() -> TestResult {
    let stderr = clippy_probe("record-send-probe", SEND_PROBE)?.unwrap_or_default();
    let refused = stderr.matches("use of a disallowed method `domain::authz::CanRecordSend::for_send_worker`").count();
    assert!(refused == 3, "clippy doit refuser les 3 appels, vu {refused} :\n{stderr}");
    Ok(())
}

/// Seuls fichiers livrés qui peuvent créer `CanRecordSend` : sa définition, le travailleur d'envoi (un seul fichier de
/// `jobs`) et l'aide de `testkit` (dépendance de test seulement, `ac_p0_t5c_testkit_only_dev_dependency`).
fn record_send_allowed(relative: &Path) -> bool {
    ["crates/domain/src/authz.rs", "crates/jobs/src/outbox.rs", "crates/testkit/src/send_worker.rs"]
        .iter()
        .any(|allowed| relative == Path::new(allowed))
}

#[test]
fn ac_p1_t9c_record_send_guard_refuses_other_files() {
    assert!(record_send_allowed(Path::new("crates/jobs/src/outbox.rs")));
    for other in [
        "crates/jobs/src/processing.rs",
        "crates/jobs/src/reception.rs",
        "crates/jobs/src/outbox/mod.rs",
        "crates/web/src/outbox.rs",
        "crates/store/src/send.rs",
        "crates/app/src/main.rs",
    ] {
        assert!(!record_send_allowed(Path::new(other)), "{other}");
    }
}

/// Garde textuelle : hors des tests, seuls `authz` et le travailleur d'envoi mentionnent le constructeur.
#[test]
fn ac_p1_t9c_record_send_capability_only_in_send_worker() -> TestResult {
    let root = root();
    let mut files = Vec::new();
    rust_files(&root, &mut files)?;
    let needle = format!("{}_send_worker", "for"); // construit ici pour que ce fichier ne se détecte pas lui-même
    let mut offenders = Vec::new();
    for file in &files {
        let relative = file.strip_prefix(&root)?;
        if !is_test_code(relative) && !record_send_allowed(relative) && fs::read_to_string(file)?.contains(&needle) {
            offenders.push(relative.display().to_string());
        }
    }
    assert!(offenders.is_empty(), "`CanRecordSend` créée hors du travailleur d'envoi :\n{}", offenders.join("\n"));
    Ok(())
}

fn erasure_replay_allowed(relative: &Path) -> bool {
    ["crates/domain/src/authz.rs", "crates/jobs/src/erasure.rs", "crates/testkit/src/erasure.rs"]
        .iter()
        .any(|allowed| relative == Path::new(allowed))
}

/// P2-T8b : la capacité de rejeu de la liste des effacements n'est créée que par la tâche `effacement` (et par `testkit`,
/// dépendance de test seulement, pour les tests de `store`).
#[test]
fn ac_p2_t8b_replay_capability_only_in_erasure_job() -> TestResult {
    let root = root();
    let mut files = Vec::new();
    rust_files(&root, &mut files)?;
    let needle = format!("{}_erasure_replay", "for"); // construit ici pour que ce fichier ne se détecte pas lui-même
    let mut offenders = Vec::new();
    for file in &files {
        let relative = file.strip_prefix(&root)?;
        if !is_test_code(relative) && !erasure_replay_allowed(relative) && fs::read_to_string(file)?.contains(&needle) {
            offenders.push(relative.display().to_string());
        }
    }
    assert!(offenders.is_empty(), "`CanErasePerson` de rejeu créée hors de la tâche :\n{}", offenders.join("\n"));
    assert!(!erasure_replay_allowed(Path::new("crates/jobs/src/outbox.rs")));
    Ok(())
}

/// P2-T8b5 : la capacité de rendre anonymes les vieilles demandes n'est créée que par la tâche `anonymisation`.
#[test]
fn ac_p2_t8b_age_capability_only_in_its_job() -> TestResult {
    let root = root();
    let mut files = Vec::new();
    rust_files(&root, &mut files)?;
    let needle = format!("{}_aged_requests", "for"); // construit ici pour que ce fichier ne se détecte pas lui-même
    let allowed = ["crates/domain/src/authz.rs", "crates/jobs/src/anonymise.rs", "crates/testkit/src/erasure.rs"];
    let mut found = Vec::new();
    for file in &files {
        let relative = file.strip_prefix(&root)?;
        if !is_test_code(relative) && fs::read_to_string(file)?.contains(&needle) {
            found.push(relative.display().to_string());
        }
    }
    found.sort();
    assert_eq!(found, allowed);
    Ok(())
}

/// Une interdiction du `clippy.toml` racine manque dans celui d'`app` : seulement celles des commandes d'export d'un
/// contact (P2-T8b3) et d'import complet (P2-T13c).
#[test]
fn ac_p2_t8b_export_app_keeps_other_clippy_bans() -> TestResult {
    let bans = |path: &str| -> Result<Vec<String>, Box<dyn Error>> {
        let text = fs::read_to_string(root().join(path))?;
        Ok(text.lines().filter(|line| line.contains("path = \"domain::authz::")).map(str::to_owned).collect())
    };
    let kept = bans("crates/app/clippy.toml")?;
    let lifted: Vec<String> = bans("clippy.toml")?.into_iter().filter(|ban| !kept.contains(ban)).collect();
    let [export, import, content] = lifted.as_slice() else {
        return Err(format!("trois levées attendues : {lifted:?}").into());
    };
    assert!(export.contains("CanExportPerson::for_server_command"), "{export}");
    assert!(import.contains("CanImportEverything::for_server_command"), "{import}");
    assert!(content.contains("CanImportContent::for_server_command"), "{content}");
    Ok(())
}

/// P2-T8b3 : la capacité d'exporter les données d'un contact, et celle d'importer un export complet (P2-T13c), ne sont créées que
/// par une commande du serveur.
#[test]
fn ac_p2_t8b_export_capability_only_in_server_command() -> TestResult {
    let root = root();
    let mut files = Vec::new();
    rust_files(&root, &mut files)?;
    let needle = format!("{}_server_command", "for"); // construit ici pour que ce fichier ne se détecte pas lui-même
    let mut users = Vec::new();
    for file in &files {
        let relative = file.strip_prefix(&root)?;
        if !is_test_code(relative) && fs::read_to_string(file)?.contains(&needle) {
            users.push(relative.display().to_string());
        }
    }
    users.sort();
    assert_eq!(users, ["crates/app/src/main.rs", "crates/domain/src/authz.rs", "crates/testkit/src/erasure.rs"]);
    Ok(())
}
