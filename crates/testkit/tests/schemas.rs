//! Schémas d'architecture (docs/SCHEMAS.md) : les schémas marqués `<!-- schema: … -->` doivent dire la même chose
//! que le dépôt. Crates : arêtes = dépendances internes des `Cargo.toml`. Services : ceux de la pile de staging.
//! Tâches : celles que lance `crates/app/src/main.rs`. Tables : celles que créent les migrations. Un écart, dans un
//! sens ou dans l'autre, fait échouer le test. Les planches (`docs/schemas/*.svg`) portent les noms des services, de
//! leurs réseaux et des tâches de la CI en attributs `data-…`, comparés de même
//! et relus dans le texte affiché.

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

/// Lignes de tous les blocs Mermaid qui suivent le marqueur `<!-- schema: <name> -->` jusqu'au titre `## ` suivant.
fn diagram(name: &str) -> Result<Vec<String>, Box<dyn Error>> {
    let doc = read("docs/SCHEMAS.md")?;
    let marker = format!("<!-- schema: {name} -->");
    let (_, after) = doc.split_once(&marker).ok_or(format!("marqueur absent : {marker}"))?;
    let section = after.split("\n## ").next().unwrap_or_default();
    let mut lines = Vec::new();
    let mut inside = false;
    for line in section.lines() {
        match line.trim() {
            "```mermaid" => inside = true,
            "```" => inside = false,
            text if inside => lines.push(text.to_owned()),
            _ => {}
        }
    }
    if lines.is_empty() {
        return Err(format!("aucun bloc Mermaid après {marker}").into());
    }
    Ok(lines)
}

/// Nœuds du sous-graphe `name` : ses lignes jusqu'au `end` qui le ferme. Les sous-groupes qu'il contient sont
/// traversés : leurs nœuds sont gardés, pas leurs titres ni leurs réglages.
fn subgraph(lines: &[String], name: &str) -> Result<Vec<String>, Box<dyn Error>> {
    let opening = format!("subgraph {name}");
    let start = lines.iter().position(|l| l.starts_with(&opening)).ok_or(format!("sous-graphe `{name}` absent"))?;
    let (mut nodes, mut depth) = (Vec::new(), 1_u32);
    for line in lines.iter().skip(start + 1) {
        if line.starts_with("subgraph ") {
            depth += 1;
        } else if line == "end" {
            depth -= 1;
        } else if !line.starts_with("direction ") {
            nodes.push(line.clone());
        }
        if depth == 0 {
            break;
        }
    }
    Ok(nodes)
}

fn is_name(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Nom d'un service ou d'une tâche de CI : le tiret y est admis.
fn is_key(text: &str) -> bool {
    !text.is_empty() && text.split('-').all(is_name)
}

fn crate_names() -> Result<BTreeSet<String>, Box<dyn Error>> {
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(root().join("crates"))? {
        let entry = entry?;
        if entry.path().join("Cargo.toml").is_file() {
            names.insert(entry.file_name().to_string_lossy().into_owned());
        }
    }
    Ok(names)
}

/// Dépendances internes d'une crate : clés de sa section `[dependencies]` qui nomment une crate du dépôt.
fn internal_dependencies(name: &str, all: &BTreeSet<String>) -> Result<BTreeSet<String>, Box<dyn Error>> {
    let manifest = read(&format!("crates/{name}/Cargo.toml"))?;
    let mut found = BTreeSet::new();
    let mut inside = false;
    for line in manifest.lines() {
        if line.starts_with('[') {
            inside = line.trim() == "[dependencies]";
            continue;
        }
        let key: String = line.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect();
        if inside && all.contains(&key) {
            found.insert(key);
        }
    }
    Ok(found)
}

#[test]
fn ac_docs_schemas_crates_match_cargo() -> TestResult {
    let all = crate_names()?;
    let mut real = BTreeSet::new();
    for name in &all {
        for dependency in internal_dependencies(name, &all)? {
            real.insert((name.clone(), dependency));
        }
    }
    let (mut drawn, mut nodes) = (BTreeSet::new(), BTreeSet::new());
    for line in diagram("crates")? {
        if let Some((from, to)) = line.split_once(" --> ") {
            nodes.extend([from.to_owned(), to.to_owned()]);
            drawn.insert((from.to_owned(), to.to_owned()));
        } else if is_name(&line) {
            nodes.insert(line);
        }
    }
    assert_eq!(
        drawn, real,
        "docs/SCHEMAS.md §3 : arêtes dessinées (à gauche) et dépendances des Cargo.toml (à droite)"
    );
    assert_eq!(nodes, all, "docs/SCHEMAS.md §3 : crates dessinées (à gauche) et dossiers de crates/ (à droite)");
    Ok(())
}

/// Valeurs de l'attribut `name` dans une planche SVG, dans l'ordre du fichier.
fn attributes(svg: &str, name: &str) -> Vec<String> {
    let opening = format!("{name}=\"");
    svg.split(&opening).skip(1).map(|part| part.split('"').next().unwrap_or_default().to_owned()).collect()
}

/// Textes affichés dans la case qui porte `attribute` : ceux qui la suivent, jusqu'à la forme suivante.
fn box_texts(svg: &str, attribute: &str) -> Vec<String> {
    let Some((_, after)) = svg.split_once(attribute) else { return Vec::new() };
    after
        .lines()
        .skip(1)
        .map_while(|line| line.trim().strip_prefix("<text "))
        .filter_map(|line| line.split_once('>').and_then(|(_, text)| text.strip_suffix("</text>")))
        .map(str::to_owned)
        .collect()
}

/// Services de `compose.yaml` et leurs réseaux (aucun pour `network_mode: none`). Une liste de réseaux écrite autrement
/// que `[a, b]` est refusée : elle serait lue comme vide.
fn compose_services(compose: &str) -> Result<BTreeMap<String, BTreeSet<String>>, Box<dyn Error>> {
    let mut services: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let (mut inside, mut current) = (false, String::new());
    for line in compose.lines() {
        if !line.starts_with(' ') && !line.starts_with('#') && !line.is_empty() {
            inside = line == "services:";
        }
        if !inside {
            continue;
        }
        if let Some(name) = line.strip_prefix("  ").and_then(|l| l.strip_suffix(':'))
            && is_key(name)
        {
            name.clone_into(&mut current);
            services.insert(current.clone(), BTreeSet::new());
        } else if let Some(value) = line.strip_prefix("    networks:") {
            let list = value.strip_prefix(" [").and_then(|l| l.strip_suffix(']'));
            let list = list.ok_or(format!("compose.yaml : réseaux de `{current}` illisibles pour ce test"))?;
            services.entry(current.clone()).or_default().extend(list.split(", ").map(str::to_owned));
        }
    }
    Ok(services)
}

#[test]
fn ac_docs_schemas_services_match_staging_compose() -> TestResult {
    let real = compose_services(&read("deploy/staging/compose.yaml")?)?;
    assert!(real.values().any(|networks| !networks.is_empty()), "aucun réseau lu dans deploy/staging/compose.yaml");
    let svg = read("docs/schemas/deploiement-vm.svg")?;
    let (names, networks) = (attributes(&svg, "data-service"), attributes(&svg, "data-networks"));
    assert_eq!(names.len(), networks.len(), "deploiement-vm.svg : chaque service porte data-networks, même vide");
    let drawn: BTreeMap<String, BTreeSet<String>> = names
        .into_iter()
        .zip(networks.iter().map(|list| list.split_whitespace().map(str::to_owned).collect()))
        .collect();
    assert_eq!(drawn, real, "deploiement-vm.svg : services et réseaux dessinés (à gauche), compose.yaml (à droite)");
    for (name, networks) in &drawn {
        let texts = box_texts(&svg, &format!("data-service=\"{name}\""));
        let list: Vec<&str> = networks.iter().map(String::as_str).collect();
        let expected = if list.is_empty() { "aucun réseau".to_owned() } else { list.join(", ") };
        assert!(texts.contains(name), "deploiement-vm.svg : nom de `{name}` non affiché dans sa case : {texts:?}");
        assert!(texts.contains(&expected), "deploiement-vm.svg : `{name}` doit afficher « {expected} » : {texts:?}");
    }
    Ok(())
}

#[test]
fn ac_docs_schemas_jobs_match_ci() -> TestResult {
    let ci = read(".github/workflows/ci.yml")?;
    let (_, jobs) = ci.split_once("\njobs:\n").ok_or("section jobs absente de ci.yml")?;
    let real: BTreeSet<String> = jobs
        .lines()
        .filter_map(|line| line.strip_prefix("  ").and_then(|l| l.strip_suffix(':')))
        .filter(|name| is_key(name))
        .map(str::to_owned)
        .collect();
    assert!(!real.is_empty(), "aucune tâche lue dans ci.yml");
    let svg = read("docs/schemas/livraison.svg")?;
    let drawn: BTreeSet<String> = attributes(&svg, "data-job").into_iter().collect();
    assert_eq!(drawn, real, "livraison.svg : tâches dessinées (à gauche) et tâches de ci.yml (à droite)");
    for name in &drawn {
        let texts = box_texts(&svg, &format!("data-job=\"{name}\""));
        assert!(texts.iter().any(|text| text.contains(name)), "livraison.svg : `{name}` non affiché : {texts:?}");
    }
    Ok(())
}

#[test]
fn ac_docs_schemas_tables_match_migrations() -> TestResult {
    let mut real = BTreeSet::new();
    let mut files: Vec<PathBuf> =
        fs::read_dir(root().join("crates/store/migrations"))?.filter_map(|e| e.ok().map(|e| e.path())).collect();
    files.sort();
    for file in files {
        let sql = fs::read_to_string(&file)?;
        for line in sql.lines() {
            if let Some(rest) = line.trim_start().strip_prefix("CREATE TABLE ") {
                let name: String = rest.chars().take_while(|c| is_name(&c.to_string()) || *c == '.').collect();
                real.insert(name.rsplit('.').next().unwrap_or_default().to_owned());
            } else if let Some(rest) = line.trim_start().strip_prefix("DROP TABLE ") {
                real.remove(rest.trim_end_matches(';').rsplit('.').next().unwrap_or_default());
            }
        }
    }
    let mut drawn = BTreeSet::new();
    for line in diagram("tables")? {
        if let Some(name) = line.strip_suffix(" {") {
            drawn.insert(name.to_owned());
        }
    }
    assert_eq!(drawn, real, "docs/SCHEMAS.md §8 : tables dessinées (à gauche) et tables des migrations (à droite)");
    Ok(())
}

/// Noms des tâches de fond dans `main.rs` : premier argument de `spawn_supervised("…")` et de `.named("…")`.
fn task_names(source: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for call in ["spawn_supervised(\"", ".named(\""] {
        for part in source.split(call).skip(1) {
            let name: String = part.chars().take_while(|c| *c != '"').collect();
            names.insert(name);
        }
    }
    names
}

#[test]
fn ac_docs_schemas_tasks_match_app_main() -> TestResult {
    let real = task_names(&read("crates/app/src/main.rs")?);
    assert!(!real.is_empty(), "aucune tâche de fond lue dans crates/app/src/main.rs");
    let lines = diagram("tasks")?;
    let mut drawn = BTreeSet::new();
    for line in subgraph(&lines, "tasks")? {
        if let Some((id, _)) = line.split_once('[') {
            drawn.insert(id.to_owned());
        }
    }
    assert_eq!(
        drawn, real,
        "docs/SCHEMAS.md §4 : tâches dessinées (à gauche) et tâches lancées par main.rs (à droite)"
    );
    Ok(())
}

/// Une planche oubliée dans `docs/schemas/` vieillirait sans que personne la relise ; une adresse fausse laisserait une
/// image cassée. Aucune planche n'appelle l'extérieur ni ne contient de script.
#[test]
fn ac_docs_schemas_boards_shown_and_self_contained() -> TestResult {
    let mut files = BTreeSet::new();
    for entry in fs::read_dir(root().join("docs/schemas"))? {
        files.insert(entry?.file_name().to_string_lossy().into_owned());
    }
    let mut shown = BTreeSet::new();
    for (page, prefix) in
        [("README.md", "](docs/schemas/"), ("docs/SCHEMAS.md", "](schemas/"), ("docs/INSTALLER.md", "](schemas/")]
    {
        let before = shown.len();
        let doc = read(page)?;
        shown.extend(doc.split(prefix).skip(1).map(|part| part.split(')').next().unwrap_or_default().to_owned()));
        assert!(page != "README.md" || shown.len() > before, "README.md ne montre aucun schéma");
    }
    assert_eq!(shown, files, "planches montrées (à gauche) et fichiers de docs/schemas/ (à droite)");
    for file in &files {
        let svg = read(&format!("docs/schemas/{file}"))?;
        assert!(svg.contains("<title") && svg.contains("<desc"), "{file} : titre et description exigés");
        assert_eq!(svg.matches("http").count(), 1, "{file} : une seule adresse, celle du format SVG");
        for refused in ["<script", "<image", "<foreignObject", "@import", "href=", " on"] {
            assert!(!svg.contains(refused), "{file} : {refused} refusé");
        }
    }
    Ok(())
}
