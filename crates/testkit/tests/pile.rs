//! Exploitation de la pile de staging (P2-T22e, audit du 22 déc. 2026) : commande `waqf-compose` (essayée avec un
//! `docker` simulé), arrêt propre de l'application, réglages de la base posés à sa création, clés du serveur.

use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

type TestResult = Result<(), Box<dyn Error>>;

fn staging() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/stack")
}

fn read(name: &str) -> Result<String, Box<dyn Error>> {
    Ok(fs::read_to_string(staging().join(name))?)
}

fn has_line(text: &str, line: &str) -> bool {
    text.lines().any(|l| l.trim() == line)
}

/// Dossier jetable : copie de `waqf-compose`, `waqf.env`, `state/`, un faux `docker` qui note ses arguments et son environnement.
struct Stack(PathBuf);

impl Stack {
    fn new(name: &str, digest: Option<&str>, config: &str) -> Result<Self, Box<dyn Error>> {
        let dir = std::env::temp_dir().join(format!("waqf-pile-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("bin"))?;
        fs::create_dir_all(dir.join("state"))?;
        fs::create_dir_all(dir.join("stack"))?;
        fs::copy(staging().join("waqf-compose"), dir.join("stack/waqf-compose"))?;
        fs::create_dir_all(dir.join("stack/antivirus"))?;
        for conf in ["clamd.conf", "freshclam.conf"] {
            fs::write(dir.join("stack/antivirus").join(conf), "LogTime no\n")?;
        }
        fs::write(dir.join("stack/Caddyfile"), "{$WAQF_DOMAIN} {\n}\n")?;
        fs::write(dir.join("stack/config.local.toml"), config)?;
        let env = format!(
            "WAQF_DOMAIN=staging.example.org\nWAQF_STATE={}\nWAQF_CONFIG={}\n",
            dir.join("state").display(),
            dir.join("stack/config.local.toml").display()
        );
        fs::write(dir.join("stack/waqf.env"), env)?;
        if let Some(d) = digest {
            fs::write(dir.join("state/current-digest"), format!("{d}\n"))?;
        }
        let docker = format!(
            "#!/bin/sh\necho \"docker digest=${{WAQF_APP_DIGEST:-}} domain=${{WAQF_DOMAIN:-}} config=${{WAQF_CONFIG_SHA:-}} av=${{WAQF_ANTIVIRUS_SHA:-}} $*\" >> '{}'\n",
            dir.join("calls.log").display()
        );
        fs::write(dir.join("bin/docker"), docker)?;
        fs::set_permissions(dir.join("bin/docker"), fs::Permissions::from_mode(0o755))?;
        Ok(Self(dir))
    }

    fn run(&self, args: &[&str]) -> Result<Output, Box<dyn Error>> {
        Ok(Command::new("bash")
            .arg(self.0.join("stack/waqf-compose"))
            .args(args)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.join("bin").display()))
            .env("WAQF_EGRESS", self.0.join("ponts"))
            .output()?)
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.0.join("calls.log")).unwrap_or_default()
    }
}

impl Drop for Stack {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const DIGEST: &str = "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";

/// Les commandes d'exploitation de la doc (`docker compose run --rm app …`) échouaient faute de `WAQF_APP_DIGEST` (audit
/// L6). `waqf-compose` donne à compose ce que `deploy.sh` lui donne : `waqf.env`, le digest en service, les
/// empreintes des fichiers, l'option de l'empreinte d'audit si la configuration la règle.
#[test]
fn ac_p2_t22e_waqf_compose_uses_the_running_digest() -> TestResult {
    let stack = Stack::new("digest", Some(DIGEST), "log_level = \"info\"\n")?;
    let out = stack.run(&["ps"])?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let dir = stack.0.join("stack");
    let calls = stack.calls();
    let prefix = format!("docker digest={DIGEST} domain=staging.example.org config=");
    assert!(calls.starts_with(&prefix), "{calls}");
    let tail = format!(" av= compose --project-directory {0} --file {0}/compose.yaml ps\n", dir.display());
    assert!(calls.ends_with(&tail), "{calls}");
    assert!(!calls.contains("compose.audit.yaml"), "pas d'option d'audit sans audit_anchor_to : {calls}");

    // Empreinte d'audit réglée : l'option est ajoutée, comme dans deploy.sh.
    let stack = Stack::new("audit", Some(DIGEST), "audit_anchor_to = \"x@example.org\"\n")?;
    assert!(stack.run(&["ps"])?.status.success());
    assert!(stack.calls().contains(&format!("--file {}/compose.audit.yaml ps", stack.0.join("stack").display())));

    // Antivirus réglé (P1-T7c2) : de même.
    let stack = Stack::new("antivirus", Some(DIGEST), "clamd_socket = \"/run/waqf-clamd/clamd.sock\"\n")?;
    assert!(stack.run(&["ps"])?.status.success());
    let added = format!("--file {}/compose.antivirus.yaml ps", stack.0.join("stack").display());
    assert!(stack.calls().contains(&added), "{}", stack.calls());
    // Rien ne démarre sans le filtre de sortie de son pont ; un réglage modifié change l'empreinte, donc recrée le conteneur.
    let up = ["up", "--detach", "clamd"];
    let out = stack.run(&up)?;
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("waqf-av"));
    assert!(!stack.calls().contains(" up "), "{}", stack.calls());
    fs::write(stack.0.join("ponts"), "waqf-mail\nwaqf-av\n")?;
    assert!(stack.run(&up)?.status.success());
    let seal =
        |calls: String| calls.lines().last().and_then(|l| l.split(" av=").nth(1)?.split(' ').next().map(str::to_owned));
    let before = seal(stack.calls()).ok_or("empreinte")?;
    assert_eq!(before.len(), 64);
    fs::write(stack.0.join("stack/antivirus/freshclam.conf"), "Checks 12\n")?;
    assert!(stack.run(&up)?.status.success());
    assert_ne!(seal(stack.calls()), Some(before));
    Ok(())
}

#[test]
fn ac_p2_t22e_waqf_compose_refuses_without_running_digest() -> TestResult {
    let stack = Stack::new("no-digest", None, "log_level = \"info\"\n")?;
    let out = stack.run(&["ps"])?;
    assert!(!out.status.success(), "accepté sans digest en service");
    assert!(String::from_utf8_lossy(&out.stderr).contains("current-digest"), "message sans la cause");
    assert!(stack.calls().is_empty(), "docker appelé : {}", stack.calls());
    let stack = Stack::new("bad-digest", Some("latest"), "log_level = \"info\"\n")?;
    assert!(!stack.run(&["ps"])?.status.success(), "étiquette acceptée comme digest");
    assert!(stack.calls().is_empty());
    Ok(())
}

/// Docker coupe un conteneur 10 s après la demande d'arrêt : trop court pour finir un envoi en cours (audit, T3 de
/// 08-taches-de-fond). L'application a 270 s, plus que son propre délai interne le plus long (255 s, PR 300).
#[test]
fn ac_p2_t22e_app_stops_gracefully() -> TestResult {
    let compose = read("compose.yaml")?;
    let app =
        compose.split("\n  app:\n").nth(1).and_then(|s| s.split("\n  render:\n").next()).ok_or("service app absent")?;
    assert!(has_line(app, "stop_grace_period: 270s"), "stop_grace_period du service app");
    Ok(())
}

/// Une vraie restauration recrée la base comme `initdb` puis restaure l'export, qui ne contient pas les réglages de la
/// base elle-même : ils sont posés à sa création (audit, B6 de 04), en plus des migrations 0003 et 0065.
#[test]
fn ac_p2_t22e_initdb_sets_database_settings() -> TestResult {
    let sql = read("initdb/10-waqf.sql")?;
    for line in ["REVOKE TEMPORARY ON DATABASE waqf FROM PUBLIC;", "ALTER DATABASE waqf SET jit = off;"] {
        assert!(has_line(&sql, line), "initdb : {line} attendu");
    }
    let create = sql.find("CREATE DATABASE waqf").ok_or("CREATE DATABASE absent")?;
    let revoke = sql.find("REVOKE TEMPORARY").ok_or("REVOKE absent")?;
    assert!(create < revoke, "réglages après la création");
    Ok(())
}

/// Clés du serveur (audit M1, M2) : une relance de `setup-server.sh` ne remplace plus la clé SSH dédiée de `deploy`, et
/// la clé du dépôt Docker doit être une seule clé primaire, celle de l'empreinte attendue.
#[test]
fn ac_p2_t22e_setup_keeps_keys_strict() -> TestResult {
    let script = read("setup-server.sh")?;
    let copy = "[[ -s /home/deploy/.ssh/authorized_keys ]] || install -m 600 -o deploy -g deploy \"$admin_keys\" /home/deploy/.ssh/authorized_keys";
    assert!(has_line(&script, copy), "copie des clés seulement si deploy n'en a aucune");
    assert!(script.contains("awk -F: '$1==\"pub\"' <<<\"$keys\" | wc -l"), "nombre de clés primaires compté");
    assert!(script.contains("[[ $primaries -eq 1 && $actual == \"$DOCKER_KEY_FPR\" ]]"), "une seule clé, la bonne");
    Ok(())
}

/// La sauvegarde rattrapée au démarrage (`Persistent=true`) attend Docker, comme le contrôle de restauration (audit M3).
#[test]
fn ac_p2_t22e_backup_waits_for_docker() -> TestResult {
    for unit in ["waqf-backup.service", "waqf-restore-check.service"] {
        assert!(has_line(&read(unit)?, "After=docker.service"), "{unit} : After=docker.service attendu");
    }
    Ok(())
}

/// P6-T11c2 : `ai_relay` vers notre relais ajoute l'option, comme dans `deploy.sh`, et rien ne démarre sans le filtre de son pont.
#[test]
fn ac_p6_t11_waqf_compose_adds_the_relay_only_when_asked() -> TestResult {
    let up = ["up", "--detach", "relay"];
    for (name, config, added) in [
        ("ours", "ai_relay = \"http://relay:3128\"\n", true),
        ("literal", "  ai_relay='http://relay:3128' # essai\n", true),
        ("off", "# ai_relay = \"http://relay:3128\"\n", false),
        ("theirs", "ai_relay = \"http://proxy.example.org:3128\"\n", false),
        ("near", "ai_relay = \"http://relay:31280\"\n", false),
    ] {
        let stack = Stack::new(&format!("relay-{name}"), Some(DIGEST), config)?;
        assert!(stack.run(&["ps"])?.status.success());
        assert_eq!(stack.calls().contains("/compose.relay.yaml ps"), added, "{name} : {}", stack.calls());
        fs::write(stack.0.join("ponts"), "waqf-mail\nwaqf-av\n")?;
        let out = stack.run(&up)?;
        assert_eq!(out.status.success(), !added, "{name}");
        assert_eq!(String::from_utf8_lossy(&out.stderr).contains("waqf-ai"), added, "{name}");
        assert_eq!(stack.calls().contains(" up "), !added, "{name} : {}", stack.calls());
        fs::write(stack.0.join("ponts"), "waqf-mail\nwaqf-av\nwaqf-ai\n")?;
        assert!(stack.run(&up)?.status.success(), "{name}");
        // Un guillemet rendrait toute commande illisible : refusé par son nom, seulement si le relais sert.
        let env = stack.0.join("stack/waqf.env");
        fs::write(&env, format!("{}WAQF_AI_HOSTS=\"api.example.org' b\"\n", fs::read_to_string(&env)?))?;
        let out = stack.run(&["ps"])?;
        assert_eq!(out.status.success(), !added, "{name}");
        assert_eq!(String::from_utf8_lossy(&out.stderr).contains("WAQF_AI_HOSTS"), added, "{name}");
    }
    Ok(())
}

/// P1-T25e : `[voice]` vers le service de la pile l'ajoute, comme dans `deploy.sh` ; un autre serveur de voix n'ajoute rien.
#[test]
fn ac_p1_t25_waqf_compose_adds_the_voice_only_when_asked() -> TestResult {
    for (name, url, added) in [
        ("ours", "url = \"http://voice:8080/v1\"", true),
        ("literal", "  url='http://voice:8080/v1' # essai", true),
        ("off", "# url = \"http://voice:8080/v1\"", false),
        ("theirs", "url = \"http://transcription:8000/v1\"", false),
        ("near", "url = \"http://voice:8080/v10\"", false),
    ] {
        let stack =
            Stack::new(&format!("voice-{name}"), Some(DIGEST), &format!("[voice]\n{url}\nmodel = \"small\"\n"))?;
        assert!(stack.run(&["ps"])?.status.success());
        assert_eq!(stack.calls().contains("/compose.voice.yaml ps"), added, "{name} : {}", stack.calls());
    }
    Ok(())
}

/// P2-T38a : l'option du fournisseur d'envoi suit `WAQF_SEND_SECRET` de `waqf.env` ; une faute de frappe arrête tout, au
/// lieu de démarrer sans le secret.
#[test]
fn ac_p2_t38_waqf_compose_adds_the_send_overlay_only_when_asked() -> TestResult {
    for (value, added) in [("oui", Some(true)), ("non", Some(false)), ("Oui", None)] {
        let stack = Stack::new(&format!("send-{value}"), Some(DIGEST), "log_level = \"info\"\n")?;
        let env = stack.0.join("stack/waqf.env");
        fs::write(&env, format!("{}WAQF_SEND_SECRET={value}\n", fs::read_to_string(&env)?))?;
        let out = stack.run(&["ps"])?;
        assert_eq!(out.status.success(), added.is_some(), "{value}");
        assert_eq!(stack.calls().contains("/compose.send.yaml ps"), added == Some(true), "{value}");
        assert!(added.is_some() || stack.calls().is_empty(), "refusé avant Docker");
    }
    Ok(())
}
