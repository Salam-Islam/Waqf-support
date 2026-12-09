//! Scripts d'installation du staging (P0-T9c2) : `setup-server.sh` (lu seulement : il exige root et Debian 13) et
//! `first-deploy.sh` (essayé avec `cosign` et `docker` simulés). Aucun nom de l'ancien dépôt n'y reste.

use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

type TestResult = Result<(), Box<dyn Error>>;

/// Nom de l'ancien dépôt, écrit en deux morceaux pour ne jamais apparaître tel quel dans ce dépôt.
const OLD_NAME: &str = concat!("maw", "aqit");
const DIGEST: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn staging() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/staging")
}

fn read(name: &str) -> Result<String, Box<dyn Error>> {
    Ok(fs::read_to_string(staging().join(name))?)
}

fn has_line(text: &str, line: &str) -> bool {
    text.lines().any(|l| l.trim() == line)
}

#[test]
fn ac_p0_t9c_scripts_parse_and_use_waqf_names() -> TestResult {
    for name in ["backup.sh", "restore-check.sh", "setup-server.sh", "first-deploy.sh", "deploy.sh"] {
        let status = Command::new("bash").arg("-n").arg(staging().join(name)).status()?;
        assert!(status.success(), "{name} : syntaxe bash");
        let text = read(name)?;
        assert!(!text.to_lowercase().contains(OLD_NAME), "{name} : un nom de l'ancien dépôt");
        let mode = fs::metadata(staging().join(name))?.permissions().mode();
        assert_eq!(mode & 0o111, 0o111, "{name} : exécutable");
    }
    Ok(())
}

#[test]
fn ac_p0_t9c_setup_server_hardening() -> TestResult {
    let script = read("setup-server.sh")?;
    for line in [
        "PasswordAuthentication no",
        "KbdInteractiveAuthentication no",
        "PermitRootLogin no",
        "AllowUsers debian deploy",
        "ufw default deny incoming >/dev/null",
        "ufw allow 22/tcp >/dev/null",
        "ufw allow 80/tcp >/dev/null",
        "ufw allow 443/tcp >/dev/null",
        "groupadd --gid 10999 waqf-secrets",
        "install -d -m 750 -o root -g waqf-secrets /srv/waqf/secrets",
        "chmod 0440 \"$f\"",
        "install -d -m 700 -o deploy -g deploy /srv/waqf/backups",
    ] {
        assert!(has_line(&script, line), "setup-server.sh : {line} attendu");
    }
    assert_eq!(script.matches("ufw allow ").count(), 3, "seuls 22, 80 et 443 sont ouverts");
    // Les six secrets aléatoires de compose.yaml, générés au hasard et jamais affichés.
    for secret in ["csrf_key", "db_password", "ip_hash_key", "migrator_password", "superuser_password", "reply_key"] {
        assert!(script.contains(secret), "secret {secret}");
    }
    assert!(script.contains("openssl rand -hex 32"), "secrets aléatoires");
    assert!(!script.contains("echo \"$(cat"), "aucun secret affiché");
    Ok(())
}

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> Result<Self, Box<dyn Error>> {
        let dir = std::env::temp_dir().join(format!("waqf-first-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("bin"))?;
        fs::create_dir_all(dir.join("staging"))?;
        let log = dir.join("calls.log");
        // `cosign` échoue sur la sous-commande nommée par FAKE_COSIGN_FAIL ; `docker` et `deploy.sh` notent leurs appels.
        let tools = [
            ("bin/cosign", "echo \"cosign $*\" >> LOG\n[ \"$1\" != \"${FAKE_COSIGN_FAIL:-}\" ]"),
            ("bin/docker", "echo \"docker digest=${WAQF_APP_DIGEST:-} $*\" >> LOG"),
            ("staging/deploy.sh", "echo \"deploy.sh $* domain=${WAQF_DOMAIN:-} config=${WAQF_CONFIG:-}\" >> LOG"),
        ];
        for (path, body) in tools {
            let script = format!("#!/bin/sh\n{}\n", body.replace("LOG", &format!("'{}'", log.display())));
            fs::write(dir.join(path), script)?;
            fs::set_permissions(dir.join(path), fs::Permissions::from_mode(0o755))?;
        }
        fs::copy(staging().join("first-deploy.sh"), dir.join("staging/first-deploy.sh"))?;
        fs::copy(staging().join("config.toml"), dir.join("staging/config.toml"))?;
        Ok(Self(dir))
    }

    fn run(&self, arg: &str, env: &[(&str, &str)]) -> Result<Output, Box<dyn Error>> {
        let path = format!("{}:/usr/bin:/bin", self.0.join("bin").display());
        Ok(Command::new("bash")
            .arg(self.0.join("staging/first-deploy.sh"))
            .arg(arg)
            .env_clear()
            .env("PATH", path)
            .env("WAQF_ROOT", &self.0)
            .envs(env.iter().copied())
            .output()?)
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.0.join("calls.log")).unwrap_or_default()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Le serveur vérifie les signatures avec la même version de cosign que la CI qui les produit : quand la CI change de
/// version (mise à jour proposée par Renovate), ce test échoue tant que `setup-server.sh` n'a pas suivi.
#[test]
fn ac_p0_t9c_server_cosign_matches_ci() -> TestResult {
    let ci = fs::read_to_string(staging().join("../../.github/workflows/ci.yml"))?;
    let releases: Vec<&str> = ci.lines().filter_map(|l| l.trim().strip_prefix("cosign-release: v")).collect();
    let [release] = releases.as_slice() else {
        return Err(format!("une seule ligne cosign-release attendue dans ci.yml, trouvé {}", releases.len()).into());
    };
    let script = read("setup-server.sh")?;
    let wanted = format!("readonly COSIGN_VERSION={release}");
    assert!(has_line(&script, &wanted), "setup-server.sh : {wanted} attendu (version de la CI)");
    // Audit du 9 déc. 2026 (M13) : les sommes épinglées sont celles de cette version, pas d'une version précédente.
    let sums_for = format!("readonly COSIGN_SUMS_FOR={release}");
    assert!(
        has_line(&script, &sums_for),
        "setup-server.sh : {sums_for} attendu (sommes relevées pour la version de la CI)"
    );
    Ok(())
}

/// Audit du 9 déc. 2026 (M13) : une somme téléchargée à la même source que le paquet ne prouve rien. Les sommes sont
/// des constantes relues en PR ; le paquet est vérifié contre elles avant `dpkg -i`.
#[test]
fn ac_p0_t9c_server_cosign_sums_pinned() -> TestResult {
    let script = read("setup-server.sh")?;
    for name in ["COSIGN_SHA256_AMD64", "COSIGN_SHA256_ARM64"] {
        let prefix = format!("readonly {name}=");
        let value =
            script.lines().find_map(|l| l.trim().strip_prefix(prefix.as_str())).ok_or(format!("{name} absente"))?;
        assert!(
            value.len() == 64 && value.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')),
            "{name} : 64 hexadécimaux attendus"
        );
    }
    assert!(!script.contains("cosign_checksums.txt"), "plus de somme téléchargée à la même source que le paquet");
    assert!(
        script.contains("$COSIGN_SUMS_FOR == \"$COSIGN_VERSION\""),
        "refus si les sommes ne sont pas celles de la version"
    );
    assert!(script.contains("dpkg --print-architecture"), "somme choisie selon l'architecture");
    let check = script.find("sha256sum --check --status").ok_or("vérification de la somme absente")?;
    let install = script.find("dpkg -i").ok_or("dpkg -i absent")?;
    assert!(check < install, "la somme est vérifiée avant `dpkg -i`");
    Ok(())
}

#[test]
fn ac_p0_t9c_first_deploy_verifies_before_docker() -> TestResult {
    for failing in ["verify", "verify-attestation"] {
        let sandbox = Sandbox::new(failing)?;
        let out = sandbox.run(DIGEST, &[("WAQF_DOMAIN", "staging.example.org"), ("FAKE_COSIGN_FAIL", failing)])?;
        assert!(!out.status.success(), "{failing} en échec : le script doit s'arrêter");
        assert!(!sandbox.calls().contains("docker"), "{failing} : aucune commande Docker avant la vérification");
    }
    let sandbox = Sandbox::new("ok")?;
    let out = sandbox.run(DIGEST, &[("WAQF_DOMAIN", "staging.example.org")])?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let calls = sandbox.calls();
    let order = [
        "cosign verify ",
        "cosign verify-attestation ",
        "pull postgres caddy",
        "pull app",
        "up --detach --wait postgres",
        "run --rm bootstrap",
        "deploy.sh ",
    ];
    let mut from = 0;
    for step in order {
        let at = calls[from..].find(step).ok_or_else(|| format!("{step} absent ou dans le désordre : {calls}"))?;
        from += at;
    }
    assert!(
        calls.contains(&format!("deploy.sh {DIGEST} domain=staging.example.org")),
        "deploy.sh reçoit le digest : {calls}"
    );
    assert!(
        calls.contains(&format!("docker digest={DIGEST}")),
        "le digest est exporté aux commandes compose : {calls}"
    );
    let local = fs::read_to_string(sandbox.0.join("staging/config.local.toml"))?;
    assert!(has_line(&local, "public_origin = \"https://staging.example.org\""), "public_origin du domaine : {local}");
    let env = fs::read_to_string(sandbox.0.join("staging/staging.env"))?;
    assert!(has_line(&env, "WAQF_DOMAIN=staging.example.org"), "staging.env : {env}");
    assert!(
        !env.contains("sha256") && !env.to_lowercase().contains("password"),
        "aucun secret ni digest dans staging.env"
    );
    Ok(())
}

#[test]
fn ac_p0_t9c_first_deploy_refuses_tag_or_bad_domain() -> TestResult {
    for (arg, domain) in [
        ("latest", "staging.example.org"),
        (DIGEST, ""),
        (DIGEST, "staging.example.org/x"),
        (DIGEST, "-bad.example.org"),
    ] {
        let sandbox = Sandbox::new("bad")?;
        let out = sandbox.run(arg, &[("WAQF_DOMAIN", domain)])?;
        assert!(!out.status.success(), "{arg} / {domain} : refusé");
        assert!(sandbox.calls().is_empty(), "{arg} / {domain} : aucune commande lancée");
    }
    Ok(())
}
