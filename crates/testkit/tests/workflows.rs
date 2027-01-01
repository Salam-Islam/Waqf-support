//! Règles de la CI (P0-T9a2) : actions épinglées par SHA, publication de l'image seulement depuis main, par digest.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

type TestResult = Result<(), Box<dyn Error>>;

fn workflows() -> Result<Vec<(PathBuf, String)>, Box<dyn Error>> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows");
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "yml" || e == "yaml") {
            let text = fs::read_to_string(&path)?;
            files.push((path, text));
        }
    }
    Ok(files)
}

/// Lignes d'un job de premier niveau (`  nom:`), jusqu'à la ligne suivante indentée de deux espaces exactement.
fn job(workflow: &str, name: &str) -> Option<String> {
    let header = format!("  {name}:");
    let mut lines = workflow.lines().skip_while(|l| *l != header);
    let first = lines.next()?;
    let top_level = |l: &&str| l.starts_with("  ") && !l.starts_with("   ");
    let body: Vec<&str> = lines.take_while(|l| !top_level(l)).collect();
    Some(format!("{first}\n{}\n", body.join("\n")))
}

#[test]
fn ac_p0_t9a_actions_pinned_by_sha() -> TestResult {
    let files = workflows()?;
    assert!(!files.is_empty());
    for (path, text) in &files {
        let trigger = text.lines().any(|l| l.trim_start().trim_start_matches("- ").starts_with("pull_request_target"));
        assert!(!trigger, "{} : déclencheur pull_request_target interdit", path.display());
        // Lecture ligne par ligne : on refuse d'abord ce qui laisserait YAML lire une clé `uses` qu'aucune ligne ne montre.
        // Seul LF coupe une ligne : ni CR, ni fin de ligne Unicode (NEL, LS, PS), que YAML lirait comme une coupure.
        let plain = |c: char| c == '\n' || (' '..='~').contains(&c) || c.is_alphabetic() || "→«»’…".contains(c);
        let odd = text.chars().find(|c| !plain(*c));
        assert!(odd.is_none(), "{} : caractère non admis dans un workflow : {odd:?}", path.display());
        assert!(text.ends_with('\n'), "{} : le fichier doit finir par un retour à la ligne", path.display());
        for escape in ["\\x", "\\u", "\\U"] {
            assert!(!text.contains(escape), "{} : lettre échappée ({escape}) interdite", path.display());
        }
        let glued = text.lines().any(|l| l.ends_with('\\') && !l.ends_with(" \\"));
        assert!(!glued, "{} : barre oblique inverse collée en fin de ligne interdite", path.display());
        // Puis toute ligne hors commentaire qui contient « uses », quelle que soit la casse, doit avoir la forme exacte.
        let mentions =
            |l: &&str| !l.trim_start_matches(' ').starts_with('#') && l.to_ascii_lowercase().contains("uses");
        for line in text.lines().filter(mentions) {
            let head = line.split("uses:").next().unwrap_or(line).trim_start_matches(' ');
            assert!(head.is_empty() || head == "- ", "{} : écriture de `uses:` non admise : {line}", path.display());
            let reference = line.split("uses:").nth(1).unwrap_or("").trim();
            let (action, rest) = reference.split_once('@').unwrap_or((reference, ""));
            let sha = rest.get(..40).unwrap_or("");
            let pinned = sha.len() == 40 && sha.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase());
            let commented = rest.get(40..).is_some_and(|c| c.starts_with(" # v"));
            assert!(
                !action.is_empty() && pinned && commented,
                "{} : action non épinglée par SHA : {line}",
                path.display()
            );
        }
    }
    Ok(())
}

/// Délai de 3 jours avant d'adopter une version (SECURITY §9) : Cargo l'applique lui-même, avec la même durée que Renovate.
/// Les lignes utiles de `.cargo/config.toml` sont comparées en entier : y ajouter une exception fait échouer ce test.
#[test]
fn ac_p0_t1_publish_age_three_days() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let cargo = fs::read_to_string(root.join(".cargo/config.toml"))?;
    let rules: Vec<&str> = cargo.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
    assert_eq!(rules, ["[registry]", "global-min-publish-age = \"3 days\""], "réglage Cargo inattendu");
    let renovate: serde_json::Value = serde_json::from_str(&fs::read_to_string(root.join("renovate.json"))?)?;
    let quarantine = renovate.get("minimumReleaseAge").and_then(serde_json::Value::as_str);
    assert_eq!(quarantine, Some("3 days"), "Renovate et Cargo doivent attendre la même durée");
    // Aucun autre réglage Cargo dans le dépôt, et aucune commande de la CI, du justfile ou de l'image ne lève le délai.
    let names: Vec<_> =
        fs::read_dir(root.join(".cargo"))?.map(|e| e.map(|e| e.file_name())).collect::<Result<_, _>>()?;
    assert_eq!(names, ["config.toml"], "un seul fichier dans .cargo/");
    for entry in fs::read_dir(root.join("crates"))? {
        let nested = entry?.path().join(".cargo");
        assert!(!nested.exists(), "{} : réglage Cargo propre à une crate interdit", nested.display());
    }
    for file in [".github/workflows/ci.yml", "justfile", "Dockerfile"] {
        let text = fs::read_to_string(root.join(file))?;
        for word in ["PUBLISH_AGE", "publish-age", "CARGO_RESOLVER"] {
            assert!(!text.contains(word), "{file} : {word} lèverait le délai de publication");
        }
    }
    Ok(())
}

/// Toute version majeure attend l'accord du propriétaire dans le tableau de bord de Renovate, quel que soit le type de
/// dépendance (crate, paquet npm, image Docker, action, version de Node) : la règle ne se limite à aucun gestionnaire.
#[test]
fn ac_p0_t1_renovate_majors_need_approval() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let renovate: serde_json::Value = serde_json::from_str(&fs::read_to_string(root.join("renovate.json"))?)?;
    assert_eq!(renovate.get("automerge"), Some(&serde_json::json!(false)), "aucune fusion automatique");
    let rules = renovate.get("packageRules").and_then(serde_json::Value::as_array).ok_or("packageRules absent")?;
    let root_major = renovate.pointer("/major/dependencyDashboardApproval");
    assert_ne!(root_major, Some(&serde_json::json!(false)), "le bloc « major » ne lève pas l'accord préalable");
    let mut majors_gated = false;
    for rule in rules {
        let rule = rule.as_object().ok_or("règle Renovate mal formée")?;
        let approval = rule.get("dependencyDashboardApproval");
        assert_ne!(approval, Some(&serde_json::json!(false)), "aucune règle ne lève l'accord préalable");
        assert_ne!(rule.get("automerge"), Some(&serde_json::json!(true)), "aucune règle ne fusionne seule");
        let mut keys: Vec<&str> = rule.keys().map(String::as_str).filter(|k| *k != "description").collect();
        keys.sort_unstable();
        let unrestricted = keys == ["dependencyDashboardApproval", "matchUpdateTypes"];
        let major = rule.get("matchUpdateTypes") == Some(&serde_json::json!(["major"]));
        majors_gated |= unrestricted && major && approval == Some(&serde_json::json!(true));
    }
    assert!(
        majors_gated,
        "une règle sans autre filtre doit soumettre toute version majeure à l'accord du propriétaire"
    );
    Ok(())
}

/// Un SHA peut n'exister que dans un fork de l'action : la CI vérifie donc que chaque SHA épinglé est le commit de la
/// version écrite en commentaire, dans le dépôt officiel (`just actions-origin`), avant tout autre contrôle.
#[test]
fn ac_p0_t9a_actions_origin_checked() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let ci = fs::read_to_string(root.join(".github/workflows/ci.yml"))?;
    let check = job(&ci, "check").ok_or("job check absent de ci.yml")?;
    // L'étape tient sur une ligne, suivie aussitôt de l'étape suivante : ni `if:`, ni `continue-on-error`, ni commentaire.
    let step = "\n      - run: just actions-origin\n      - run: just fmt-check\n";
    assert!(check.contains(step), "la CI ne lance pas just actions-origin juste avant fmt-check");
    assert!(!check.contains("continue-on-error"), "le job check ne tolère aucun échec");
    let justfile = fs::read_to_string(root.join("justfile"))?;
    assert!(justfile.contains("\nactions-origin:\n"), "recette actions-origin absente du justfile");
    assert!(justfile.contains("git ls-remote \"https://github.com/$repo\""), "la recette doit lire le dépôt officiel");
    Ok(())
}

/// La recette refuse, avant tout accès au réseau, toute écriture de `uses` autre que `action@SHA # vX.Y.Z`.
/// Chaque cas ci-dessous est une étape que YAML lit comme `uses` et que la recette ne saurait pas vérifier
/// (trouvés par deux relectures indépendantes : autre écriture de la clé, lettre échappée, mot coupé, retour chariot).
#[test]
fn ac_p0_t9a_actions_origin_rejects_odd_uses() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let justfile = fs::read_to_string(root.join("justfile"))?;
    let body = justfile.split("\nactions-origin:\n").nth(1).ok_or("recette actions-origin absente")?;
    let script: Vec<&str> =
        body.lines().take_while(|l| l.starts_with("    ")).map(|l| l.get(4..).unwrap_or("")).collect();
    let good = "      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1\n";
    let odd = [
        "      -  uses: actions/checkout@0000000000000000000000000000000000000001 # v7.0.1\n",
        "      - uses : evil/x@main\n",
        "      - {uses: evil/x@main}\n",
        "      - \"uses\": evil/x@main\n",
        "      - 'uses': evil/x@main\n",
        "      - ? uses\n        : evil/x@main\n",
        "      - uses: evil/x@main\n",
        "      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v*\n",
        "      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1\r\n",
        "      - Uses: evil/x@main\n",
        "      - \"\\x75ses\": evil/x@main\n",
        "      - \"\\u0075ses\": evil/x@main\n",
        "      - ? \"us\\\n          es\"\n        : evil/x@main\n",
        "      # note\r      - uses: evil/x@main\n",
        "      # note\u{85}      - uses: evil/x@main\n",
        "      # note\u{2028}      - uses: evil/x@main\n",
        "      # note\u{2029}      - uses: evil/x@main\n",
        "\t# note\n\t- uses: evil/x@main\n",
    ];
    for (i, case) in odd.iter().enumerate() {
        let dir = std::env::temp_dir().join(format!("waqf-actions-origin-{}-{i}", std::process::id()));
        fs::create_dir_all(dir.join(".github/workflows"))?;
        fs::write(dir.join(".github/workflows/ci.yml"), format!("jobs:\n  check:\n    steps:\n{good}{case}"))?;
        fs::write(dir.join("recette.sh"), script.join("\n"))?;
        let run = std::process::Command::new("bash").arg("recette.sh").current_dir(&dir).output()?;
        fs::remove_dir_all(&dir)?;
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert!(!run.status.success(), "cas {i} accepté à tort : {case}");
        assert!(stderr.starts_with("actions-origin : "), "cas {i} refusé pour une autre raison : {stderr}");
    }
    // Deux fichiers : la dernière ligne du premier, sans retour à la ligne, ne doit pas avaler la première du second.
    let dir = std::env::temp_dir().join(format!("waqf-actions-origin-{}-deux", std::process::id()));
    fs::create_dir_all(dir.join(".github/workflows"))?;
    fs::write(dir.join(".github/workflows/a.yml"), format!("jobs:\n  check:\n    steps:\n{good}# fin"))?;
    fs::write(dir.join(".github/workflows/b.yml"), "{jobs: {x: {steps: [{uses: evil/x@main}]}}}\n")?;
    fs::write(dir.join("recette.sh"), script.join("\n"))?;
    let run = std::process::Command::new("bash").arg("recette.sh").current_dir(&dir).output()?;
    fs::remove_dir_all(&dir)?;
    assert!(!run.status.success(), "étape du second fichier acceptée à tort");
    assert!(String::from_utf8_lossy(&run.stderr).starts_with("actions-origin : "));
    Ok(())
}

#[test]
fn ac_p0_t9a_publish_only_on_main_by_digest() -> TestResult {
    let ci = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/ci.yml"))?;
    let publish = job(&ci, "publish").ok_or("job publish absent de ci.yml")?;
    let publish = publish.as_str();
    assert!(publish.contains("    if: github.event_name == 'push' && github.ref == 'refs/heads/main'\n"));
    let permissions = "    permissions:\n      contents: read\n      packages: write # pousser vers GHCR\n      id-token: write # jeton OIDC de cosign (signature sans clé)\n    env:";
    assert!(publish.contains(permissions), "permissions du job publish différentes du minimum attendu");
    assert!(publish.contains("echo \"REF=$IMAGE@$digest\""), "la référence publiée doit être un digest");
    for command in ["cosign sign --yes \"$REF\"", "cosign attest --yes --type cyclonedx", "cosign verify \"$REF\""] {
        assert!(publish.contains(command), "commande attendue par digest : {command}");
    }
    assert!(publish.contains("--exit-code 1 --severity CRITICAL,HIGH --ignore-unfixed"), "Trivy doit être bloquant");
    // Trivy (outil tiers) ne reçoit ni jeton, ni variable, ni socket Docker, et scanne avant toute connexion au registre.
    for line in publish.lines().filter(|l| l.to_ascii_lowercase().contains("trivy")) {
        let leaks = ["PASSWORD", "TOKEN", "docker.sock", " -e ", "--env"].iter().any(|w| line.contains(w));
        assert!(!leaks, "Trivy ne doit recevoir aucun identifiant : {line}");
    }
    let scan = publish.find("--exit-code 1").ok_or("scan Trivy absent")?;
    let login = publish.find("docker login").ok_or("connexion GHCR absente")?;
    assert!(scan < login, "Trivy doit passer avant la connexion au registre");
    assert!(publish.contains("--provenance=mode=max"), "provenance de build attendue");
    let images: Vec<&str> = publish.lines().filter(|l| l.trim_start().contains("_IMAGE: ")).collect();
    assert!(
        images.len() >= 2 && images.iter().all(|l| l.contains("@sha256:")),
        "images d'outils non épinglées : {images:?}"
    );
    // Les autres jobs n'obtiennent aucun droit d'écriture, sauf `release` (P2-T51, `ac_p2_t51_release_job_only_writes_the_page`) :
    // seules les permissions de tête (`contents: read`) s'appliquent.
    for (path, text) in workflows()? {
        let writes = text.matches(": write").count();
        let expected = if path.ends_with("ci.yml") { 3 } else { 0 };
        assert_eq!(writes, expected, "{} : droits d'écriture hors des jobs publish et release", path.display());
    }
    Ok(())
}

/// P2-T51 : la page d'une version vient après la signature, dans un job à part qui n'a que le droit de l'écrire : ni image,
/// ni identité de signature, ni outil tiers. Le numéro est inscrit dans l'image par les deux constructions.
#[test]
fn ac_p2_t51_release_job_only_writes_the_page() -> TestResult {
    let ci = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/ci.yml"))?;
    let publish = job(&ci, "publish").ok_or("job publish absent de ci.yml")?;
    let builds: Vec<&str> = publish.split("docker buildx build ").skip(1).collect();
    assert_eq!(builds.len(), 2, "une construction pour l'analyse, une pour le registre");
    for build in builds {
        assert!(build.contains("--build-arg \"WAQF_VERSION=$VERSION\""), "même numéro dans les deux constructions");
    }
    assert!(publish.contains("fetch-depth: 2"), "le commit précédent dit si le numéro est nouveau");
    let release = job(&ci, "release").ok_or("job release absent de ci.yml")?;
    let head = "  release:\n    needs: [publish]\n    if: needs.publish.outputs.release != ''\n";
    assert!(release.starts_with(head), "après la publication signée, pour un nouveau numéro seulement");
    assert!(release.contains("    permissions:\n      contents: write # "), "un seul droit");
    assert_eq!(release.matches(": write").count(), 1, "un seul droit d'écriture");
    assert!(release.contains("persist-credentials: false"), "le jeton n'est pas laissé dans .git/config");
    assert_eq!(release.matches("uses:").count(), 1, "aucune action hors checkout");
    assert!(!release.contains("docker "), "aucun conteneur");
    assert!(release.contains("--target \"$GITHUB_SHA\""), "l'étiquette désigne le commit de l'image");
    let known = release.find("git/matching-refs/tags/").ok_or("un numéro déjà pris n'est pas refusé")?;
    assert!(known < release.find("gh release create \"$tag\"").ok_or("page absente")?, "numéro contrôlé avant");
    // Rien de ce que le dépôt écrit n'est collé dans un script : tout passe par des variables.
    let script = release.split("run: |").nth(1).ok_or("script absent")?;
    assert!(!script.contains("${{"), "valeur collée dans le script");
    Ok(())
}

/// L'exception Trivy datée (QUIC d'OpenSSL, 5-12 déc. 2026) est retirée : l'image de base est corrigée. Le scan bloquant ne lit
/// plus aucun fichier d'exceptions, et la version d'OpenSSL de l'image de base est la version corrigée ou plus récente.
#[test]
fn ac_p0_t9c_trivy_no_exception_left() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    assert!(!root.join(".trivyignore.yaml").exists(), "plus aucune exception Trivy dans le dépôt");
    let ci = fs::read_to_string(root.join(".github/workflows/ci.yml"))?;
    let publish = job(&ci, "publish").ok_or("job publish absent de ci.yml")?;
    assert!(
        !publish.contains("ignorefile") && !publish.contains("trivyignore"),
        "le scan ne lit aucun fichier d'exceptions"
    );
    let scan = publish.lines().find(|l| l.contains("--exit-code 1")).ok_or("scan Trivy absent")?;
    assert!(scan.contains("--severity CRITICAL,HIGH --ignore-unfixed"), "gravités inchangées : {scan}");
    // L'image de base reste épinglée par digest (64 chiffres hexadécimaux), quel qu'il soit : c'est le scan bloquant du job
    // publish, sans exception, qui prouve qu'elle est corrigée. Figer ici un digest précis rendait rouge chaque mise à jour
    // de la base, y compris celle qui apporte un correctif.
    let docker = fs::read_to_string(root.join("Dockerfile"))?;
    let base = docker
        .lines()
        .find(|l| l.starts_with("FROM gcr.io/distroless/cc-debian13:nonroot@"))
        .ok_or("image de base absente")?;
    let digest = base.rsplit_once("@sha256:").map(|(_, d)| d).ok_or("image de base sans digest")?;
    assert!(
        digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "image de base : {base}"
    );
    Ok(())
}

/// Veille quotidienne (SECURITY §9) : un workflow planifié relit chaque jour les alertes RustSec (cargo-deny, mêmes
/// exceptions que `deny.toml`) et rescanne l'image publiée de main avec le Trivy du job `publish`. Il ne fait que lire.
#[test]
fn ac_p0_t9a_daily_watch_read_only() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let watch = fs::read_to_string(root.join(".github/workflows/veille.yml"))?;
    let triggers =
        "on:\n  schedule:\n    - cron: \"17 5 * * *\"\n  workflow_dispatch:\n\npermissions:\n  contents: read\n";
    assert!(watch.contains(triggers), "déclencheurs : planifié chaque jour et lancement à la main, rien d'autre");
    let rights: Vec<&str> =
        watch.lines().map(str::trim).filter(|l| l.ends_with(": read") || l.contains(": read #")).collect();
    let expected = [
        "contents: read",
        "actions: read # trouver la dernière CI de main terminée",
        "contents: read",
        "packages: read # tirer l'image publiée (GHCR privé)",
    ];
    assert_eq!(rights, expected, "droits du workflow de veille");
    // Lecture seule et jamais muette : aucun droit d'écriture, un seul secret (le jeton du job image), aucun échec avalé.
    for word in ["write", "continue-on-error", "|| true", "cache/save", "pull_request", "push:"] {
        assert!(!watch.contains(word), "interdit dans la veille : {word}");
    }
    assert_eq!(watch.matches("secrets.").count(), 1, "un seul secret : le jeton du job image");
    assert_eq!(watch.matches("permissions:").count(), 2, "permissions : en tête et sur le job image seulement");
    // Alertes RustSec : l'outil vient du cache du job `check`, qu'on relit sans jamais l'écrire (pas de cache appauvri).
    let crates = job(&watch, "crates").ok_or("job crates absent de veille.yml")?;
    assert!(crates.contains("uses: actions/cache/restore@"), "le cache des outils est seulement relu");
    assert!(!watch.contains("uses: actions/cache@"), "la veille n'écrit aucun cache");
    assert!(crates.contains("cargo deny --locked check advisories"), "contrôle RustSec attendu");
    // Image : le runner tire l'image et se déconnecte ; Trivy ne voit qu'une archive, comme dans `publish`.
    let image = job(&watch, "image").ok_or("job image absent de veille.yml")?;
    let ci = fs::read_to_string(root.join(".github/workflows/ci.yml"))?;
    let pin = ci.lines().find(|l| l.contains("TRIVY_IMAGE: ")).ok_or("Trivy absent de ci.yml")?;
    assert!(watch.lines().any(|l| l.trim() == pin.trim()), "même Trivy épinglé que le job publish : {pin}");
    // Image de la dernière CI de main terminée, pas du commit de tête : la veille partait parfois pendant la
    // publication (« manifest unknown » du 17 déc. 2026). Une CI de main terminée en échec reste un signal rouge.
    assert!(!image.contains("$GITHUB_SHA"), "pas l'image du commit de tête, peut-être pas encore publiée");
    assert!(
        image.contains("actions/workflows/ci.yml/runs?branch=main&event=push&status=completed&per_page=1"),
        "dernière CI de main terminée"
    );
    assert!(image.contains("if [ \"$conclusion\" != success ]; then"), "CI de main en échec : veille rouge");
    assert!(image.contains("IMAGE=\"ghcr.io/${GITHUB_REPOSITORY,,}:$sha\""), "image publiée par cette CI");
    let scan = image.lines().find(|l| l.contains("--exit-code 1")).ok_or("scan Trivy absent")?;
    assert!(scan.contains("--input /out/image.tar"), "Trivy lit une archive : {scan}");
    // Images tierces (lues dans le fichier compose, pas recopiées) et paquets npm : même Trivy, mêmes gravités bloquantes.
    let others = job(&watch, "tiers").ok_or("job tiers absent de veille.yml")?;
    assert!(others.contains("deploy/stack/compose.yaml | sort -u"), "images lues dans le fichier compose");
    assert!(
        others.contains("fs --no-progress --scanners vuln --include-dev-deps --exit-code 1 "),
        "paquets npm contrôlés"
    );
    for line in watch.lines().filter(|l| l.contains("\"$TRIVY_IMAGE\" ")) {
        assert!(
            line.contains("--exit-code 1 --severity CRITICAL,HIGH --ignore-unfixed"),
            "gravités de publish : {line}"
        );
    }
    for line in watch.lines().filter(|l| l.to_ascii_lowercase().contains("trivy")) {
        let leaks = ["PASSWORD", "TOKEN", "docker.sock", " -e ", "--env"].iter().any(|w| line.contains(w));
        assert!(!leaks, "Trivy ne doit recevoir aucun identifiant : {line}");
    }
    // Exceptions : lues par le seul job tiers, jamais pour notre image ni nos crates ; toutes datées et justifiées.
    // Les prolonger ou en ajouter oblige à modifier ce test, donc à redemander l'accord du propriétaire.
    assert!(!image.contains("ignorefile") && !crates.contains("ignore"), "aucune exception hors du job tiers");
    assert_eq!(watch.matches("--ignorefile /exceptions.yaml").count(), 1, "une seule lecture des exceptions");
    let exceptions = fs::read_to_string(root.join(".github/veille-exceptions.yaml"))?;
    let count = |needle: &str| exceptions.lines().filter(|l| l.starts_with(needle)).count();
    assert_eq!(
        count("  - id: CVE-"),
        42,
        "revues une par une le 28 déc. 2026 : les 43 du 22 déc., moins shadow (corrigée dans l'image PostgreSQL)"
    );
    assert_eq!(count("    expired_at: 2027-01-11"), 42, "chaque exception finit le 11 janv. 2027");
    assert_eq!(count("    statement: "), 42, "chaque exception est justifiée");
    // Une justification est une valeur YAML nue : « : » ou « # » la casseraient, et Trivy refuserait tout le fichier.
    for line in exceptions.lines().filter_map(|l| l.strip_prefix("    statement: ")) {
        assert!(!line.contains(": ") && !line.contains(" #"), "justification illisible en YAML : {line}");
    }
    assert_eq!(count("      - usr/"), 37, "exceptions des binaires Go limitées à leur fichier");
    // Rien d'autre dans le fichier : une entrée d'une autre forme ou une autre section change ce compte.
    let data: Vec<&str> = exceptions.lines().filter(|l| !l.starts_with('#')).collect();
    assert_eq!(data.first(), Some(&"vulnerabilities:"), "une seule section : vulnerabilities");
    assert_eq!(data.len(), 1 + 42 * 3 + 37 * 2, "lignes du fichier d'exceptions");
    // Aucun autre moyen de taire un constat, dans aucun job : ni autre fichier, ni politique, ni VEX, ni fichier sauté.
    let quiet = |l: &&str| !l.trim_start().starts_with('#') && l.replace("--ignore-unfixed", "").contains("ignore");
    assert_eq!(watch.lines().filter(quiet).count(), 1, "une seule ligne lit des exceptions");
    for word in ["--vex", "--skip-", "--ignore-policy", "--ignore-status"] {
        assert!(!watch.contains(word), "interdit dans la veille : {word}");
    }
    let logout = image.find("docker logout ghcr.io").ok_or("déconnexion du registre absente")?;
    assert!(logout < image.find("--exit-code 1").unwrap_or(0), "déconnexion du registre avant Trivy");
    Ok(())
}

/// La liste des images tierces est exécutée telle quelle : une image citée deux fois compte pour une (veille rouge du 1er janv. 2027,
/// plus aucune image scannée), et une image sans digest arrête toujours le job.
#[test]
fn ac_p0_t9a_daily_watch_lists_each_third_party_image_once() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let watch = fs::read_to_string(root.join(".github/workflows/veille.yml"))?;
    let others = job(&watch, "tiers").ok_or("job tiers absent de veille.yml")?;
    let (_, script) = others.split_once("        run: |\n").ok_or("script des images absent")?;
    let (script, _) = script.split_once("          status=0\n").ok_or("début du scan absent")?;
    let dir = std::env::temp_dir().join(format!("waqf-veille-{}", std::process::id()));
    fs::create_dir_all(dir.join("deploy/stack"))?;
    let listed = |compose: &str| -> Result<(bool, String), Box<dyn Error>> {
        fs::write(dir.join("deploy/stack/compose.yaml"), compose)?;
        let out =
            Command::new("bash").args(["-ec", &format!("{script}\necho \"$refs\"")]).current_dir(&dir).output()?;
        Ok((out.status.success(), String::from_utf8(out.stdout)?))
    };
    let shipped = fs::read_to_string(root.join("deploy/stack/compose.yaml"))?;
    let (ok, images) = listed(&shipped)?;
    assert!(ok, "fichier livré : {images}");
    for name in ["caddy:", "postgres:"] {
        assert_eq!(images.lines().filter(|l| l.starts_with(name)).count(), 1, "{name} une fois : {images}");
    }
    let (caddy, postgres) = (
        format!("    image: caddy:2@sha256:{}\n", "a".repeat(64)),
        format!("    image: postgres:18@sha256:{}\n", "b".repeat(64)),
    );
    assert_eq!(listed(&format!("{caddy}{postgres}{postgres}"))?.1.lines().count(), 2);
    for bare in ["    image: redis:8\n", "    image: postgres:18\n"] {
        assert!(!listed(&format!("{caddy}{postgres}{bare}"))?.0, "sans digest : {bare}");
    }
    assert!(!listed("services:\n")?.0, "aucune image : la veille ne reste pas muette");
    fs::remove_dir_all(&dir)?;
    Ok(())
}

/// P2-T2a : le test de mutation tourne sur chaque PR, seulement sur le code Rust modifié, et un mutant manqué fait échouer.
#[test]
fn ac_p2_t2a_mutants_on_pr_diff() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let ci = fs::read_to_string(root.join(".github/workflows/ci.yml"))?;
    let job = job(&ci, "mutants").ok_or("job `mutants` absent de ci.yml")?;
    assert!(job.contains("if: github.event_name == 'pull_request'"), "mutants : sur PR seulement");
    assert!(
        job.contains("persist-credentials: false"),
        "mutants : exécute du code tiers, aucun jeton dans .git/config"
    );
    assert!(job.contains("fetch-depth: 0"), "mutants : il faut l'historique pour calculer le diff");
    assert!(job.contains("just mutants-diff \"origin/$BASE_REF\" --in-place"));
    assert!(job.contains("uses: actions/cache/restore@"), "mutants : le cache Cargo de `check` est relu, jamais écrit");
    assert!(!job.contains("permissions:"), "mutants : aucun droit en plus de `contents: read`");

    let tools = fs::read_to_string(root.join("tools.toml"))?;
    assert!(tools.lines().any(|l| l.starts_with("cargo-mutants = \"")), "cargo-mutants épinglé dans tools.toml");

    let justfile = fs::read_to_string(root.join("justfile"))?;
    let recipe: String = justfile
        .lines()
        .skip_while(|l| !l.starts_with("mutants-diff "))
        .take_while(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        recipe.contains("-- 'crates/*.rs' ':!crates/*/tests/*'"),
        "seul le code Rust de production des crates est muté"
    );
    assert!(recipe.contains("cargo mutants --in-diff target/mutants.diff --test-tool nextest"));
    // La liste des manqués fait foi, avant toute lecture du code de sortie : avec un délai dépassé et un mutant manqué,
    // cargo-mutants rend le code « délai », que la recette tolère (PR #116 et #117 vertes à tort avant ce contrôle).
    let missed =
        recipe.find("if [ -s target/mutants.out/missed.txt ]").ok_or("la recette ne lit pas la liste des manqués")?;
    let codes = recipe.find("case \"$status\"").ok_or("la recette ne lit pas le code de sortie")?;
    assert!(missed < codes, "les manqués sont lus avant le code de sortie");
    assert!(
        recipe.contains("cat target/mutants.out/missed.txt >&2; exit 2"),
        "un mutant manqué est affiché et fait échouer"
    );
    assert!(recipe.contains("if [ ! -f target/mutants.out/missed.txt ]"), "pas de bilan : échec, jamais succès");
    assert!(recipe.contains("rm -rf target/mutants.out"), "le bilan d'un passage précédent n'est jamais relu");
    Ok(())
}

/// Revue DevOps (P2-T22c) : Renovate voit aussi les outils de `tools.toml` et les images d'outils des workflows (Trivy,
/// BuildKit), que ses gestionnaires ordinaires ne lisent pas. Chaque ligne à suivre doit être prise par un gestionnaire
/// `regex` de `renovate.json` (expression rejouée avec `grep -E`, groupes nommés ramenés à des groupes simples).
#[test]
fn ac_p2_t22c_renovate_sees_every_tool() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let renovate: serde_json::Value = serde_json::from_str(&fs::read_to_string(root.join("renovate.json"))?)?;
    let managers =
        renovate.get("customManagers").and_then(serde_json::Value::as_array).ok_or("customManagers absent")?;
    let mut tracked: Vec<(String, String)> = Vec::new();
    let tools = fs::read_to_string(root.join("tools.toml"))?;
    for line in tools.lines().filter(|l| l.contains(" = \"")) {
        tracked.push(("tools.toml".to_owned(), line.to_owned()));
    }
    for (path, text) in workflows()? {
        let name = format!(".github/workflows/{}", path.file_name().and_then(|n| n.to_str()).ok_or("nom")?);
        for line in text.lines().filter(|l| l.trim_start().split(':').next().is_some_and(|k| k.ends_with("_IMAGE"))) {
            tracked.push((name.clone(), line.to_owned()));
        }
    }
    assert!(tracked.len() >= 8, "lignes à suivre : {tracked:?}");
    for (file, line) in &tracked {
        let covered = managers.iter().any(|m| {
            let files = m.get("managerFilePatterns").and_then(serde_json::Value::as_array).cloned().unwrap_or_default();
            let file_ok = files.iter().filter_map(serde_json::Value::as_str).any(|p| {
                let re = p.trim_matches('/');
                Command::new("grep").args(["-qE", re]).stdin_text(file)
            });
            let strings = m.get("matchStrings").and_then(serde_json::Value::as_array).cloned().unwrap_or_default();
            file_ok
                && strings.iter().filter_map(serde_json::Value::as_str).any(|s| {
                    let re = plain_groups(s);
                    Command::new("grep").args(["-qE", &re]).stdin_text(line)
                })
        });
        assert!(covered, "{file} : ligne non suivie par Renovate : {line}");
    }
    // Les images restent épinglées par digest : le gestionnaire des workflows lit et réécrit le digest.
    let images = managers.iter().filter(|m| m.get("datasourceTemplate") == Some(&serde_json::json!("docker")));
    assert!(
        images
            .flat_map(|m| m.get("matchStrings").and_then(serde_json::Value::as_array).cloned().unwrap_or_default())
            .all(|s| s.as_str().is_some_and(|s| s.contains("(?<currentDigest>")))
    );
    Ok(())
}

/// `(?<nom>…)` (groupe nommé de Renovate) devient `(…)`, que `grep -E` comprend.
fn plain_groups(re: &str) -> String {
    let mut out = String::new();
    let mut rest = re;
    while let Some(i) = rest.find("(?<") {
        out.push_str(rest.get(..i).unwrap_or(""));
        out.push('(');
        let after = rest.get(i + 3..).unwrap_or("");
        rest = after.split_once('>').map_or("", |(_, r)| r);
    }
    out.push_str(rest);
    out
}

trait StdinText {
    fn stdin_text(&mut self, text: &str) -> bool;
}

impl StdinText for Command {
    /// Lance la commande avec `text` sur l'entrée standard ; vrai si elle réussit.
    fn stdin_text(&mut self, text: &str) -> bool {
        use std::io::Write;
        let Ok(mut child) = self.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).spawn() else {
            return false;
        };
        let wrote = child.stdin.take().is_some_and(|mut s| s.write_all(format!("{text}\n").as_bytes()).is_ok());
        wrote && child.wait().is_ok_and(|s| s.success())
    }
}

/// Revue DevOps (P2-T22b) : `publish` construit l'image deux fois (l'archive scannée par Trivy, puis l'image poussée
/// avec sa provenance). Avant toute signature, les couches de l'image poussée doivent être celles de l'archive scannée
/// (`rootfs.diff_ids`) : une image signée est toujours une image scannée.
#[test]
fn ac_p2_t22b_publish_signs_only_the_scanned_layers() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let ci = fs::read_to_string(root.join(".github/workflows/ci.yml"))?;
    let publish = job(&ci, "publish").ok_or("job publish absent de ci.yml")?;
    let scanned = publish.find("scan/image.tar manifest.json").ok_or("couches de l'archive scannée non lues")?;
    let pushed = publish.find("imagetools inspect \"$REF\"").ok_or("couches de l'image poussée non lues")?;
    let compare = publish.find("[ \"$scanned\" = \"$pushed\" ]").ok_or("comparaison des couches absente")?;
    let push = publish.find("docker buildx build --push").ok_or("poussée absente")?;
    let sign = publish.find("cosign sign --yes").ok_or("signature absente")?;
    assert!(scanned < compare && push < pushed && pushed < compare, "couches lues puis comparées après la poussée");
    assert!(compare < sign, "la comparaison précède la signature");
    Ok(())
}

/// La veille relit le cache d'outils écrit par `check` (même clé) : sinon elle recompile cargo-deny chaque matin (P2-T22b).
#[test]
fn ac_p2_t22b_watch_reads_check_tools_cache() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let ci = fs::read_to_string(root.join(".github/workflows/ci.yml"))?;
    let watch = fs::read_to_string(root.join(".github/workflows/veille.yml"))?;
    let check = job(&ci, "check").ok_or("job check absent de ci.yml")?;
    let key = |text: &str| -> Option<String> {
        let start = text.find("path: /home/runner/.tools")?;
        text.get(start..)?.lines().find_map(|l| l.trim().strip_prefix("key: ").map(str::to_owned))
    };
    let written = key(&check).ok_or("clé du cache d'outils absente de check")?;
    let crates = job(&watch, "crates").ok_or("job crates absent de veille.yml")?;
    assert_eq!(key(&crates), Some(written), "la veille doit relire le cache d'outils de check");
    Ok(())
}

/// Aucune donnée de l'événement (branches, titre, corps…) n'est collée dans un script `run:` par `${{ }}` : elle passe
/// par une variable d'environnement (P2-T22b ; motif d'injection relevé par les linters de workflows).
#[test]
fn ac_p2_t22b_no_event_data_in_run_scripts() -> TestResult {
    for (path, text) in workflows()? {
        for line in text
            .lines()
            .filter(|l| ["github.base_ref", "github.head_ref", "github.event."].iter().any(|w| l.contains(w)))
        {
            let t = line.trim_start().trim_start_matches("- ");
            let key = t.split_once(": ").map(|(k, _)| k).unwrap_or("");
            let allowed = key == "group"
                || key == "if"
                || (!key.is_empty() && key.bytes().all(|b| b.is_ascii_uppercase() || b == b'_'));
            assert!(allowed, "{} : donnée d'événement hors de `env:`/`if:` : {line}", path.display());
        }
    }
    Ok(())
}

/// Une commande qui échoue au début d'un tube ne doit pas sauter une vérification en silence (P2-T22b, audit L3) : sans
/// `pipefail`, `git diff … | grep` ou `just mutants-list … | wc -l` en échec donnaient « rien à prouver » ou « 0 mutant »,
/// et le job était vert sans rien tester. La sortie est d'abord gardée dans une variable : un échec arrête l'étape.
#[test]
fn ac_p2_t22b_failed_listing_fails_the_job() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let ci = fs::read_to_string(root.join(".github/workflows/ci.yml"))?;
    for (name, listing) in [("scope", "git diff --name-only"), ("mutants", "just mutants-list")] {
        let job = job(&ci, name).ok_or(format!("job {name} absent"))?;
        let lines: Vec<&str> = job.lines().filter(|l| l.contains(listing)).collect();
        assert!(!lines.is_empty(), "{name} : {listing} absent");
        for line in lines {
            let t = line.trim();
            assert!(t.contains("=\"$(") && t.ends_with(")\""), "{name} : sortie gardée dans une variable : {t}");
            assert!(!t.contains(" | "), "{name} : pas de tube après {listing} : {t}");
        }
    }
    Ok(())
}

/// Chaque commit de main a sa CI et son image signée (P2-T22b, audit L8) : GitHub ne garde qu'un passage en attente par
/// groupe, et des fusions rapprochées annulaient celui du milieu. Sur main, un groupe par commit ; sur une PR, la
/// nouvelle poussée remplace l'ancienne.
#[test]
fn ac_p2_t22b_every_main_commit_runs() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let ci = fs::read_to_string(root.join(".github/workflows/ci.yml"))?;
    let group = ci.lines().find(|l| l.trim_start().starts_with("group: ")).ok_or("groupe de concurrence absent")?;
    assert_eq!(group.trim(), "group: ci-${{ github.event.pull_request.number || github.sha }}");
    assert!(
        ci.contains("cancel-in-progress: ${{ github.event_name == 'pull_request' }}"),
        "annulation sur PR seulement"
    );
    Ok(())
}

/// cargo-deny ne regarde que les cibles où le code tourne, Linux x86_64 et arm64 (P2-T22f, choix du propriétaire du
/// 22 déc. 2026) : un doublon propre à Windows (windows-sys) bloquait tokio et trybuild sans jamais être compilé chez nous.
/// Les autres contrôles (`multiple-versions = "deny"`, licences, avis) restent tels quels.
#[test]
fn ac_p2_t22f_deny_checks_linux_targets_only() -> TestResult {
    let deny = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deny.toml"))?;
    let graph =
        deny.split("\n[graph]\n").nth(1).and_then(|s| s.split("\n[").next()).ok_or("section [graph] absente")?;
    let targets = graph
        .lines()
        .find(|l| l.trim_start().starts_with("targets"))
        .ok_or("[graph] targets absent : toutes les plateformes sont contrôlées")?;
    assert_eq!(targets.trim(), r#"targets = ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"]"#);
    assert!(deny.contains("\nmultiple-versions = \"deny\"\n"), "les doublons restent refusés");
    Ok(())
}

/// Un test bloqué s'arrête au bout de 5 min au lieu d'attendre la limite du job (P2-T22g, audit M5).
#[test]
fn ac_p2_t22g_hung_test_is_terminated() -> TestResult {
    let nextest = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.config/nextest.toml"))?;
    let default = nextest
        .split("[profile.default]")
        .nth(1)
        .and_then(|s| s.split("\n[").next())
        .ok_or("profil par défaut absent")?;
    assert!(
        default.lines().any(|l| l.trim() == r#"slow-timeout = { period = "60s", terminate-after = 5 }"#),
        "slow-timeout du profil par défaut"
    );
    Ok(())
}

/// La liste des tests réussis n'est pas affichée : elle pesait plus de 50 Ko pour la seule crate `domain` (P2-T22j).
#[test]
fn ac_p2_t22j_passing_tests_not_listed() -> TestResult {
    let nextest = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.config/nextest.toml"))?;
    let default = nextest
        .split("[profile.default]")
        .nth(1)
        .and_then(|s| s.split("\n[").next())
        .ok_or("profil par défaut absent")?;
    for line in [r#"status-level = "slow""#, r#"final-status-level = "slow""#] {
        assert!(default.lines().any(|l| l.trim() == line), "{line}");
    }
    Ok(())
}

/// Kani et la mutation ne réservent des runners que si la PR les demande (P2-T22h) : un job `scope` décide une fois,
/// avant eux. Avant, chaque poussée lançait 10 runners de plus, presque tous vides, et la file d'attente des runners
/// retardait les jobs utiles (`check`, `e2e`) de 4 à 8 min en médiane. Sur main, Kani tourne toujours.
#[test]
fn ac_p2_t22h_unneeded_runners_not_reserved() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let ci = fs::read_to_string(root.join(".github/workflows/ci.yml"))?;
    let scope = job(&ci, "scope").ok_or("job scope absent")?;
    assert!(
        scope.contains("kani: ${{ steps.scope.outputs.kani }}")
            && scope.contains("rust: ${{ steps.scope.outputs.rust }}")
    );
    assert!(scope.contains("kani=true; rust=true; shards="), "par défaut (main) : tout tourne");
    assert!(scope.contains("if [ \"$EVENT\" = pull_request ]; then"), "seule une PR peut sauter Kani ou la mutation");
    let kani = job(&ci, "kani").ok_or("job kani absent")?;
    assert!(
        kani.contains("    needs: scope\n    if: needs.scope.outputs.kani == 'true'\n"),
        "kani : lancé seulement si demandé"
    );
    let mutants = job(&ci, "mutants").ok_or("job mutants absent")?;
    assert!(
        mutants.contains(
            "    needs: scope\n    if: github.event_name == 'pull_request' && needs.scope.outputs.rust == 'true'\n"
        ),
        "mutants : lancé seulement si du code Rust change"
    );
    for (name, body) in [("kani", &kani), ("mutants", &mutants)] {
        assert!(!body.contains("steps.scope"), "{name} : plus de décision dans chaque runner");
    }
    Ok(())
}

/// P2-T22l : la mutation prend 8 runners, 4 pour un petit diff, sans perdre de mutant : les parts se suivent depuis 0 et
/// le partage (`--shard k/N`) divise par le nombre de parts réellement lancées.
#[test]
fn ac_p2_t22l_mutation_parts_follow_diff_size() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let ci = fs::read_to_string(root.join(".github/workflows/ci.yml"))?;
    let scope = job(&ci, "scope").ok_or("job scope absent")?;
    assert!(scope.contains("      shards: ${{ steps.scope.outputs.shards }}\n"), "scope rend la liste des parts");
    assert!(scope.contains("echo \"shards=$shards\" >> \"$GITHUB_OUTPUT\""));
    let lists: Vec<&str> =
        scope.split("shards='[").skip(1).map(|rest| rest.split("]'").next().unwrap_or_default()).collect();
    assert_eq!(lists, ["0,1,2,3,4,5,6,7", "0,1,2,3"], "8 parts par défaut, 4 pour un petit diff, sans trou");
    let mutants = job(&ci, "mutants").ok_or("job mutants absent")?;
    assert!(
        mutants.contains("        shard: ${{ fromJSON(needs.scope.outputs.shards) }}\n"),
        "parts décidées par scope"
    );
    assert!(
        mutants.contains("SHARD: --shard ${{ matrix.shard }}/${{ strategy.job-total }} --sharding round-robin\n"),
        "un mutant dans une part et une seule"
    );
    assert!(mutants.contains("      fail-fast: false\n"), "une part en échec n'arrête pas les autres");
    Ok(())
}

/// P2-T22m : une part ne rejoue plus tous les tests sans mutant (`check` le fait sur la même PR), mais garde trois
/// protections : chaque crate à muter compile seule sans mutant (sinon tous seraient « non viables », et le job vert), un
/// essai témoin sur la base (base en panne = tous les tests échouent = tous les mutants
/// « détectés » à tort) et un délai fixe très large (un mutant arrêté par le délai compte comme détecté).
#[test]
fn ac_p2_t22m_mutation_without_baseline_keeps_a_witness() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let ci = fs::read_to_string(root.join(".github/workflows/ci.yml"))?;
    let mutants = job(&ci, "mutants").ok_or("job mutants absent")?;
    let run = mutants
        .find("run: just mutants-diff \"origin/$BASE_REF\" --in-place --baseline=skip --timeout 1800 $SHARD\n")
        .ok_or("mutants : sans passage à blanc, délai fixe de 30 min")?;
    let witness =
        "      - if: steps.part.outputs.count != '0'\n        run: just mutants-witness \"origin/$BASE_REF\" $SHARD\n";
    assert!(mutants.find(witness).ok_or("essai témoin absent")? < run, "essai témoin avant les mutants");
    // En deux parts qui couvrent toute la liste (P2-T22o).
    let parts = "- run: just test ${{ matrix.part }}/${{ strategy.job-total }}\n";
    assert!(job(&ci, "check").ok_or("job check absent")?.contains(parts), "`check` joue tous les tests");
    let justfile = fs::read_to_string(root.join("justfile"))?;
    let recipe =
        justfile.split("\nmutants-witness BASE").nth(1).and_then(|r| r.split("\n\n").next()).unwrap_or_default();
    assert!(
        recipe.contains("cargo nextest run --locked --cargo-quiet --no-run -p \"$crate\"\n"),
        "chaque crate compile seule"
    );
    assert!(recipe.ends_with("cargo nextest run --locked --cargo-quiet -p store --test database"), "essai sur la base");
    Ok(())
}

/// P2-T22n : `check` n'est plus coupé quand le cache des outils manque. Outils gardés dès leur installation, cache Cargo réduit
/// aux dépendances et écrit seulement quand elles changent (à 5,4 Go par poussée, il faisait effacer les autres), et 40 min.
/// Aucun contrôle en moins : la liste des commandes est figée ici.
#[test]
fn ac_p2_t22n_check_survives_a_lost_tools_cache() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let ci = fs::read_to_string(root.join(".github/workflows/ci.yml"))?;
    let check = job(&ci, "check").ok_or("job check absent")?;
    assert!(check.contains("\n    timeout-minutes: 40\n"), "check : 40 min");
    let at = |text: &str| check.find(text).ok_or(format!("absent de check : {text}"));

    let kept = at("if: steps.tools-cache.outputs.cache-hit != 'true'\n        uses: actions/cache/save@")?;
    assert!(
        at("just install-tools")? < kept && kept < at("- run: just actions-origin")?,
        "outils gardés dès l'installation"
    );
    assert!(check.contains("key: ${{ steps.tools-cache.outputs.cache-primary-key }}"), "même clé à l'écriture");

    let emptied = "if: github.ref == 'refs/heads/main' && steps.cargo-cache.outputs.cache-hit != 'true'\n";
    // Écrit par la part qui lance clippy (P2-T22o) : son `target` a les dépendances de clippy et celles des tests.
    let changed =
        "if: github.ref == 'refs/heads/main' && matrix.part == 1 && steps.cargo-cache.outputs.cache-hit != 'true'\n";
    let clean = at(&format!("{changed}        run: |\n          cargo clean --workspace\n"))?;
    let saved = at(&format!("- {changed}        uses: actions/cache/save@"))?;
    assert!(clean < saved, "nos crates retirées avant l'écriture");
    at(&format!("{emptied}        run: rm -rf target\n"))?;

    // La clé suit les dépendances, jamais le commit, et `mutants` relit la même.
    let key = |job: &str| job.lines().find_map(|l| l.trim().strip_prefix("key: cargo-").map(str::to_owned));
    let written = key(&check).ok_or("clé du cache Cargo absente de check")?;
    assert!(written.contains("'Cargo.lock'") && !written.contains("github.sha"), "clé par dépendances : {written}");
    assert_eq!(
        key(&job(&ci, "mutants").ok_or("job mutants absent")?),
        Some(written),
        "mutants relit le cache de check"
    );

    let runs: Vec<&str> = check.lines().filter_map(|l| l.trim().strip_prefix("- run: ")).collect();
    let expected = ["rustup toolchain install", "just actions-origin", "just fmt-check", "just db-fast"];
    let last = ["just test ${{ matrix.part }}/${{ strategy.job-total }}", "just deny", "just sqlx-check"];
    assert_eq!(runs, [expected.as_slice(), last.as_slice()].concat(), "aucun contrôle retiré");
    // Une clé sous l'étape (`if:`…) la rendrait facultative : la ligne d'après commence une autre étape ou un commentaire.
    for (line, next) in check.lines().zip(check.lines().skip(1)) {
        let alone = next.starts_with("      - ") || next.starts_with("      #");
        assert!(!line.starts_with("      - run: ") || alone, "contrôle sous condition : {line} / {next}");
    }
    Ok(())
}

/// P2-T22o : `check` et `e2e` tournent en deux parts, sans qu'aucun test ne soit perdu : nextest partage toute la liste,
/// et Playwright donne à la part 1 exactement ce que la part 2 ne prend pas. Clippy, seul contrôle hors des deux parts, tourne
/// dans la première. `publish` attend les deux parts (`needs` sur une matrice), et l'une rouge n'arrête pas l'autre.
#[test]
fn ac_p2_t22o_tests_split_without_losing_any() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let ci = fs::read_to_string(root.join(".github/workflows/ci.yml"))?;
    for name in ["check", "e2e"] {
        let job = job(&ci, name).ok_or(format!("job {name} absent"))?;
        let matrix = "\n    strategy:\n      fail-fast: false\n      matrix:\n        part: [1, 2]\n";
        assert!(job.contains(matrix), "{name} : deux parts, chacune va au bout");
        assert!(!job.contains("exclude:") && !job.contains("include:"), "{name} : aucune part retirée");
        assert!(!job.contains("continue-on-error"), "{name} : aucun échec toléré");
    }
    // La livraison exige chaque part par son nom : en ajouter une ici sans elle la bloquerait, ou la laisserait sans contrôle.
    let release = fs::read_to_string(root.join("deploy/release-info.sh"))?;
    let named = "for name in \"check (1)\" \"check (2)\" \"e2e (1)\" \"e2e (2)\" image publish; do\n";
    assert!(release.contains(named), "release-info.sh attend les mêmes parts que ci.yml");
    let publish = job(&ci, "publish").ok_or("job publish absent")?;
    assert!(publish.contains("\n    needs: [check, gitleaks, kani, e2e, image]\n"), "publish attend toutes les parts");
    let check = job(&ci, "check").ok_or("job check absent")?;
    assert!(check.contains("\n      - if: matrix.part == 1\n        run: just clippy\n"), "clippy dans la part 1");

    let justfile = fs::read_to_string(root.join("justfile"))?;
    let recipe = justfile.split("\ntest PART=\"\": ").nth(1).and_then(|s| s.split("\n\n").next());
    let run = r#"cargo nextest run --workspace --locked --cargo-quiet {{ if PART == "" { "" } else { "--partition slice:" + PART } }}"#;
    assert!(recipe.ok_or("recette test absente")?.contains(run), "sans part, tous les tests");

    let e2e = job(&ci, "e2e").ok_or("job e2e absent")?;
    let step = "      - run: npx playwright test --trace off\n        working-directory: e2e\n        env:\n          WAQF_E2E_PART: ${{ matrix.part }}\n";
    assert!(e2e.contains(step), "chaque runner lance sa part");
    let config = fs::read_to_string(root.join("e2e/playwright.config.ts"))?;
    for line in [
        "if (part === \"\") return projects;",
        "firstPart.includes(p.name ?? \"\") === (part === \"1\")",
        "part === \"1\" ? { grepInvert: second } : { grep: [second, /\\bac_p0_/] }",
    ] {
        assert!(config.contains(line), "partage de playwright.config.ts : {line}");
    }
    Ok(())
}

/// P2-T22i : chaque preuve Kani a sa durée dans le tableau de répartition (une preuve absente pèse 400 s par défaut et
/// déséquilibre les parts), et une part a 30 min avant d'être coupée.
#[test]
fn ac_p2_t22i_kani_proofs_all_costed() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let ci = fs::read_to_string(root.join(".github/workflows/ci.yml"))?;
    let kani = job(&ci, "kani").ok_or("job kani absent")?;
    assert!(kani.contains("\n    timeout-minutes: 30\n"), "kani : 30 min par part");
    let proofs = fs::read_to_string(root.join("crates/domain/src/proofs.rs"))?;
    // Marque écrite en deux morceaux : le job compte les marques de preuve de tout `crates/`, ce fichier compris.
    let mark = format!("#[{}::proof", "kani");
    let lines: Vec<&str> = proofs.lines().collect();
    let mut names = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if line.trim() == format!("{mark}]") {
            let name = lines
                .iter()
                .skip(i + 1)
                .take(4)
                .find_map(|l| l.split("fn kani_").nth(1))
                .and_then(|rest| rest.split('(').next())
                .ok_or("preuve sans nom")?;
            names.push(format!("kani_{name}"));
        }
    }
    let total = fs::read_dir(root.join("crates/domain/src"))?
        .filter_map(Result::ok)
        .filter_map(|e| fs::read_to_string(e.path()).ok())
        .map(|s| s.matches(mark.as_str()).count())
        .sum::<usize>();
    assert_eq!(names.len(), total, "toutes les preuves sont dans proofs.rs");
    assert!(names.len() >= 16);
    for name in &names {
        assert!(kani.contains(&format!("[proofs::{name}]=")), "{name} absente du tableau des durées");
    }
    Ok(())
}

/// P2-T2b : chaque semaine, sur main seulement et en lecture seule, un huitième de `domain` et tout `ai::verify` sont mutés et
/// comparés aux seuils de TESTING §2. Les 48 parts tournent avec le numéro du passage : relancer un passage rouge remue le même code.
#[test]
fn ac_p2_t2b_weekly_mutation_samples_all_sensitive_code() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let weekly = fs::read_to_string(root.join(".github/workflows/mutation.yml"))?;
    let mutants = job(&weekly, "mutants").ok_or("job mutants absent de mutation.yml")?;
    assert!(weekly.contains("    - cron: \"17 3 * * 0\"\n"), "une fois par semaine");
    assert!(!weekly.contains("pull_request") && !weekly.contains("push:"), "jamais sur une PR ni une poussée");
    assert!(weekly.contains("\npermissions:\n  contents: read\n") && !mutants.contains("permissions:"));
    assert!(!weekly.contains("secrets."), "aucun secret");
    assert!(!mutants.contains("actions/cache@") && !mutants.contains("cache/save"), "aucun cache écrit");
    assert!(mutants.contains("if: github.ref == 'refs/heads/main'") && mutants.contains("persist-credentials: false"));
    assert!(mutants.contains("mutants-score 85 -p ai -f crates/ai/src/verify.rs --shard \"${PART#*-}/2\""));
    assert!(mutants.contains("mutants-score 90 -p domain --shard \"$((turn * 6 + PART))/48\" --sharding round-robin"));
    assert!(
        mutants.contains("part: [0, 1, 2, 3, 4, 5, verify-0, verify-1]")
            && mutants.contains("turn=$((GITHUB_RUN_NUMBER % 8))")
    );
    Ok(())
}

/// P2-T2b : le seuil de mutation refuse ce qu'il doit refuser. La vraie recette, avec un faux `cargo mutants` qui écrit son bilan.
#[test]
fn ac_p2_t2b_mutation_score_enforces_its_threshold() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    // (détectés, délais dépassés, survivants, code de cargo-mutants) et l'issue attendue avec un seuil de 90 %.
    for (caught, timeout, missed, code, passes) in [
        (9, 0, 1, 2, true),
        (8, 1, 1, 3, true),
        (89, 0, 11, 2, false),
        (10, 0, 0, 0, true),
        (0, 0, 0, 0, false),
        (10, 0, 0, 4, false),
        (10, 0, 0, 1, false),
        (7, 1, 2, 3, false),
    ] {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("mutation-{caught}-{timeout}-{missed}-{code}"));
        fs::create_dir_all(&dir)?;
        fs::copy(root.join("justfile"), dir.join("justfile"))?;
        let bin = dir.join("cargo");
        fs::write(
            &bin,
            format!(
                "#!/bin/bash\nset -e\necho \"$@\" > args.txt\no=target/mutants.out; mkdir -p $o\nlines() {{ for ((i = 0; i < $1; i++)); do echo mutant; done; }}\n\
                 lines {caught} > $o/caught.txt; lines {timeout} > $o/timeout.txt; lines {missed} > $o/missed.txt\nexit {code}\n"
            ),
        )?;
        fs::set_permissions(&bin, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
        let path = format!("{}:{}", dir.display(), std::env::var("PATH")?);
        let done = Command::new("just")
            .args(["mutants-score", "90", "-p", "domain", "--shard", "3/48"])
            .current_dir(&dir)
            .env("PATH", path)
            .output()?;
        let said = String::from_utf8_lossy(&done.stderr).into_owned();
        assert_eq!(done.status.success(), passes, "{caught} {timeout} {missed} {code} : {said}");
        let asked = fs::read_to_string(dir.join("args.txt"))?;
        assert!(
            asked.contains("--exclude crates/domain/src/proofs.rs") && asked.contains("-p domain --shard 3/48"),
            "{asked}"
        );

        // Sans bilan, même un code 0 est un échec.
        fs::write(&bin, "#!/bin/bash\nexit 0\n")?;
        let path = format!("{}:{}", dir.display(), std::env::var("PATH")?);
        let empty = Command::new("just").args(["mutants-score", "90"]).current_dir(&dir).env("PATH", path).output()?;
        assert!(!empty.status.success(), "aucun bilan : échec");
    }
    Ok(())
}

/// P2-T3 : fuzzing de nuit, hors de la file des PR, en lecture seule. Dépôt public : l'entrée qui fait échouer une cible
/// n'est ni publiée en artefact, ni mise en cache, ni écrite au journal.
#[test]
fn ac_p2_t3_night_fuzz_read_only_and_discreet() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let night = fs::read_to_string(root.join(".github/workflows/fuzz.yml"))?;
    let triggers =
        "on:\n  schedule:\n    - cron: \"43 1 * * *\"\n  workflow_dispatch:\n\npermissions:\n  contents: read\n";
    assert!(night.contains(triggers), "déclencheurs : la nuit et à la main, rien d'autre");
    assert_eq!(night.matches("permissions:").count(), 1, "aucun droit en plus de la lecture");
    for word in ["pull_request", "push:", "write", "secrets.", "upload-artifact", "cache/save", "actions/cache@"] {
        assert!(!night.contains(word), "interdit dans le fuzzing de nuit : {word}");
    }
    for word in ["continue-on-error", "|| true"] {
        assert!(!night.contains(word), "échec avalé : {word}");
    }
    let fuzz = job(&night, "fuzz").ok_or("job fuzz absent")?;
    assert!(fuzz.contains("    timeout-minutes: 90\n"), "durée bornée");

    // Chaque cible déclarée est admise par la recette et dotée d'un corpus versionné, et lancée la nuit, sauf celles
    // nommées ici : les ajouter à `fuzz.yml` est un changement de CI, à accorder à part. Leur propriété est vérifiée à
    // chaque PR en attendant.
    let manifest = fs::read_to_string(root.join("fuzz/Cargo.toml"))?;
    let names: Vec<&str> = manifest
        .split("[[bin]]\n")
        .skip(1)
        .filter_map(|b| b.lines().next()?.strip_prefix("name = \"")?.strip_suffix('"'))
        .collect();
    assert_eq!(names, ["email", "html", "search", "reply_token", "article_html"]);
    let waiting = ["article_html"]; // P2-T3b
    let nightly: Vec<&str> = names.iter().copied().filter(|name| !waiting.contains(name)).collect();
    assert!(fuzz.contains(&format!(
        "for target in {}; do\n            just fuzz \"$target\" 600 || failed=1",
        nightly.join(" ")
    )));
    assert!(fuzz.contains("exit \"$failed\""), "une cible en échec rend le workflow rouge");
    let justfile = fs::read_to_string(root.join("justfile"))?;
    assert!(justfile.contains(&format!("in {}) ;;", names.join(" | "))), "cibles admises par `just fuzz`");
    for name in &names {
        assert!(fs::read_dir(root.join("fuzz/corpus").join(name))?.count() >= 4, "corpus de {name}");
    }

    // Sur GitHub, la sortie de la cible (message, entrée en base64) va dans un fichier que rien n'affiche en entier.
    let recipe = justfile.split("\nfuzz TARGET").nth(1).ok_or("recette fuzz absente")?;
    let ci = recipe.split("if [ -z \"${GITHUB_ACTIONS:-}\" ]").nth(1).ok_or("pas de mode discret")?;
    assert!(ci.contains("\"${run[@]}\" > target/fuzz.log 2>&1 || code=$?"), "sortie de la cible non détournée");
    assert!(ci.contains("erreur d'outil, aucun cas trouvé (code de sortie $code"), "échec sans cas trouvé : le dire");
    assert!(
        justfile.contains("\n[positional-arguments]\nfuzz TARGET") && !recipe.contains("{{"),
        "rien collé dans le script"
    );
    assert_eq!(ci.matches("target/fuzz.log").count(), 2, "journal relu une fois, pour deux compteurs");
    assert!(ci.contains("grep -E '^stat::(number_of_executed_units|peak_rss_mb)' target/fuzz.log"));

    // Paquet à part, une seule dépendance propre, versions fixes.
    assert!(manifest.contains("\n[workspace]\n"), "hors du workspace de production");
    let own: Vec<&str> = manifest
        .split("[dependencies]\n")
        .nth(1)
        .and_then(|d| d.split("\n\n").next())
        .ok_or("[dependencies] absent")?
        .lines()
        .filter(|l| !l.starts_with('#') && !l.contains("path = \"../crates/"))
        .collect();
    assert_eq!(own, ["libfuzzer-sys = \"=0.4.13\""], "seule dépendance accordée (23 déc. 2026)");
    let toolchain = fs::read_to_string(root.join("fuzz/rust-toolchain.toml"))?;
    assert!(toolchain.contains("\nchannel = \"nightly-20"), "nightly daté");
    Ok(())
}
