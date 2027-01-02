//! Alerte extérieure (P2-T7c) : `deploy/stack/watch.sh` et le vrai `waqf status --local` sur un faux serveur (dossier jetable,
//! `WAQF_PREFIX`), avec de faux outils. Le faux `curl` note l'adresse appelée, lue sur l'entrée standard. Sans réseau ni Docker.

use std::error::Error;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

type TestResult = Result<(), Box<dyn Error>>;

const DIGEST: &str = "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const FINE: &str = "https://veille.example.org/ping/jeton";
const WRONG: &str = "https://veille.example.org/ping/jeton/fail";

fn stack() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/stack")
}

fn script(path: &Path, body: &str) -> TestResult {
    fs::write(path, format!("#!/usr/bin/env bash\n{body}\n"))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

struct Said {
    code: Option<i32>,
    text: String,
    /// Adresses appelées chez l'outil de surveillance, dans l'ordre.
    called: Vec<String>,
    calls: String,
}

struct Server(PathBuf);

impl Server {
    fn new(name: &str) -> Result<Self, Box<dyn Error>> {
        let dir = std::env::temp_dir().join(format!("waqf-watch-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let this = Self(dir);
        let root = this.root();
        for d in ["stack", "state", "backups"] {
            fs::create_dir_all(root.join(d))?;
        }
        fs::create_dir_all(this.0.join("bin"))?;
        for name in ["waqf", "watch.sh"] {
            fs::copy(stack().join(name), root.join("stack").join(name))?;
        }
        let state = root.join("state");
        fs::write(
            root.join("stack/waqf.env"),
            format!("WAQF_DOMAIN=support.example.org\nWAQF_STATE={}\n", state.display()),
        )?;
        fs::write(state.join("current-digest"), format!("{DIGEST}\n"))?;
        fs::write(state.join("deploy.lock"), "")?;
        fs::write(this.0.join("locks"), "")?;
        let log = this.0.join("calls.log").display().to_string();
        let urls = this.0.join("urls.log").display().to_string();
        for (tool, body) in [
            ("waqf-compose", "printf %s \"${FAKE_TASKS:-ok}\"".to_owned()),
            ("backup.sh", "exit \"${FAKE_BACKUP:-0}\"".to_owned()),
            ("offsite.sh", String::new()),
            ("update.sh", "exit 0".to_owned()),
        ] {
            script(&root.join("stack").join(tool), &format!("echo \"{tool} $*\" >> '{log}'\n{body}"))?;
        }
        for (tool, body) in [
            ("runuser", "[ \"$1 $2 $3\" = '-u deploy --' ] || exit 9; shift 3; exec \"$@\"".to_owned()),
            ("docker", "case \"$*\" in ps*) echo cid ;; esac".to_owned()),
            (
                "curl",
                format!(
                    "case \"$*\" in
                    *'--config -'*) url=$(sed -n 's/^url = \"\\(.*\\)\"$/\\1/p'); echo \"$url\" >> '{urls}'; printf %s \"${{FAKE_CODE:-200}}\"; [ \"$url\" != \"${{FAKE_DEAF:-}}\" ] ;;
                    *) printf ok ;;
                    esac"
                ),
            ),
            ("systemctl", "case \"$*\" in is-failed*) [ -n \"${FAKE_FAILED:-}\" ] ;; *\"${FAKE_INACTIVE:-aucune}\"*) exit 3 ;; esac".to_owned()),
            ("df", "echo Avail; echo 9999999".to_owned()),
            ("chown", String::new()),
            // Entre les deux regards, la panne peut passer.
            ("sleep", "[ -z \"${FAKE_MENDED:-}\" ] || echo \"${FAKE_THEN:-printf ok}\" > \"$FAKE_MENDED\"".to_owned()),
        ] {
            script(&this.0.join("bin").join(tool), &format!("echo \"{tool} $*\" >> '{log}'\n{body}"))?;
        }
        Ok(this)
    }

    fn root(&self) -> PathBuf {
        self.0.join("server/srv/waqf")
    }

    fn set(&self, fail: &str) -> TestResult {
        Ok(fs::write(self.root().join("watch.env"), format!("OK={FINE}\nFAIL={fail}\n"))?)
    }

    fn run(&self, name: &str, args: &[&str], answer: &str, env: &[(&str, &str)]) -> Result<Said, Box<dyn Error>> {
        for log in ["calls.log", "urls.log"] {
            let _ = fs::remove_file(self.0.join(log));
        }
        let mut child = Command::new("bash")
            .arg(self.root().join("stack").join(name))
            .args(args)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.join("bin").display()))
            .env("WAQF_PREFIX", self.0.join("server"))
            .env("WAQF_LOCKS", self.0.join("locks"))
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let _ = child.stdin.take().ok_or("entrée")?.write_all(answer.as_bytes());
        let out = child.wait_with_output()?;
        let read = |log: &str| fs::read_to_string(self.0.join(log)).unwrap_or_default();
        Ok(Said {
            code: out.status.code(),
            text: format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)),
            called: read("urls.log").lines().map(str::to_owned).collect(),
            calls: read("calls.log"),
        })
    }

    fn pass(&self, env: &[(&str, &str)]) -> Result<Said, Box<dyn Error>> {
        self.run("watch.sh", &["--pass"], "", env)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// « Tout va bien » n'est dit que si tout va bien ; une panne qui dure appelle l'alerte, jamais l'adresse de la bonne nouvelle.
#[test]
fn ac_p2_t7_watch_says_fine_only_when_everything_is() -> TestResult {
    let server = Server::new("passage")?;
    let said = server.pass(&[])?;
    assert!(said.code == Some(0) && said.called.is_empty() && said.calls.is_empty(), "sans réglage : {}", said.text);

    server.set(WRONG)?;
    let said = server.pass(&[])?;
    assert_eq!((said.code, said.called.as_slice()), (Some(0), &[FINE.to_owned()][..]), "{}", said.text);
    // Sous `deploy`, sans changer de compte ni chercher une version toutes les 5 minutes ; le jeton n'est dans aucune commande.
    assert!(!said.calls.contains("runuser") && !said.calls.contains("update.sh"), "{}", said.calls);
    assert!(!said.calls.contains("jeton"), "{}", said.calls);

    for (env, reason) in [
        (("FAKE_TASKS", "envoi_bloque"), "tâches de fond"),
        (("FAKE_BACKUP", "1"), "aucune sauvegarde récente"),
        (("FAKE_INACTIVE", "waqf-backup.timer"), "waqf-backup.timer arrêté"),
    ] {
        let said = server.pass(&[env])?;
        assert_eq!((said.code, said.called.as_slice()), (Some(1), &[WRONG.to_owned()][..]), "{reason} : {}", said.text);
        assert!(said.text.contains(reason) && !said.text.contains("   ok "), "{reason} : {}", said.text);
        assert!(said.calls.contains("sleep 120"), "{}", said.calls);
    }
    // L'outil n'a pas d'adresse d'alerte : le silence prévient. L'outil ne répond pas : l'unité échoue, rien d'autre.
    server.set("")?;
    let said = server.pass(&[("FAKE_TASKS", "retard")])?;
    assert!(said.code == Some(1) && said.called.is_empty(), "{}", said.text);
    let said = server.pass(&[("FAKE_CODE", "302")])?;
    assert!(said.code == Some(1) && said.text.contains("réponse 302"), "{}", said.text);
    let said = server.pass(&[("FAKE_DEAF", FINE)])?;
    assert!(said.code == Some(1) && said.text.contains("ne répond pas"), "{}", said.text);
    Ok(())
}

/// Une panne d'un instant et une livraison en cours n'alertent personne.
#[test]
fn ac_p2_t7_watch_stays_quiet_for_a_blip_or_a_delivery() -> TestResult {
    let server = Server::new("calme")?;
    server.set(WRONG)?;
    let compose = server.root().join("stack/waqf-compose").display().to_string();
    let said = server.pass(&[("FAKE_TASKS", "retard"), ("FAKE_MENDED", &compose)])?;
    assert_eq!((said.code, said.called.as_slice()), (Some(0), &[FINE.to_owned()][..]), "{}", said.text);

    let inode = fs::metadata(server.root().join("state/deploy.lock"))?.ino();
    let held = format!("1: FLOCK  ADVISORY  WRITE 42 fd:01:{inode} 0 EOF\n");
    // Livraison qui commence pendant le second regard.
    fs::write(&compose, "printf retard")?;
    let begins = format!("echo '{}' > '{}'", held.trim_end(), server.0.join("locks").display());
    let said = server.pass(&[("FAKE_MENDED", &compose), ("FAKE_THEN", &begins)])?;
    assert!(said.code == Some(0) && said.called.is_empty() && said.text.contains("livraison"), "{}", said.text);
    fs::write(server.0.join("locks"), held)?;
    fs::write(&compose, "printf %s \"${FAKE_TASKS:-ok}\"")?;
    let said = server.pass(&[("FAKE_TASKS", "retard")])?;
    assert!(said.code == Some(0) && said.called.is_empty() && said.text.contains("livraison"), "{}", said.text);
    fs::write(server.0.join("locks"), format!("1: FLOCK  ADVISORY  WRITE 42 fd:01:{inode}9 0 EOF\n"))?;
    assert_eq!(server.pass(&[])?.called.len(), 1, "verrou d'un autre fichier");

    // De vrais verrous, lus dans la vraie liste du noyau : celui de deploy.sh, et celui que garde une livraison ratée.
    for name in ["state/deploy.lock", "stack.lock"] {
        let lock = fs::File::create(server.root().join(name))?;
        lock.lock()?;
        let said = server.pass(&[("WAQF_LOCKS", "/proc/locks"), ("FAKE_TASKS", "retard")])?;
        assert!(said.code == Some(0) && said.called.is_empty(), "{name} : {}", said.text);
        lock.unlock()?;
        let said = server.pass(&[("WAQF_LOCKS", "/proc/locks")])?;
        assert_eq!(said.called.len(), 1, "{name} rendu : {}", said.text);
    }
    Ok(())
}

/// Le réglage n'est gardé qu'après un essai des deux adresses, et n'est « réglé » que si la fausse alerte est arrivée.
#[test]
fn ac_p2_t7_watch_setup_proves_the_alert_arrives() -> TestResult {
    let server = Server::new("reglage")?;
    let config = server.root().join("watch.env");
    let said = server.run("waqf", &["watch"], &format!("http://clair.example.org\n{FINE}\n{WRONG}\no\n"), &[])?;
    assert_eq!(said.code, Some(0), "{}", said.text);
    assert_eq!(said.called, [FINE, WRONG, FINE], "alerte d'essai, puis retour au calme");
    assert!(said.text.contains("RÉGLÉ") && said.text.contains("https://support.example.org/healthz"), "{}", said.text);
    assert_eq!(fs::read_to_string(&config)?, format!("OK={FINE}\nFAIL={WRONG}\nSEEN=oui\n"));
    assert_eq!(fs::metadata(&config)?.permissions().mode() & 0o777, 0o600, "elle porte un jeton");
    assert!(!said.calls.contains("jeton"), "{}", said.calls);

    let kuma = "https://kuma.example.org/api/push/j3t0n?status=up&msg=OK&ping=";
    let said = server.run("waqf", &["watch"], &format!("{kuma}\nn\n"), &[])?;
    assert!(said.code == Some(2) && said.text.contains("n'arrive à personne"), "{}", said.text);
    let down = kuma.replace("status=up&msg=OK", "status=down&msg=a-voir");
    assert_eq!(fs::read_to_string(&config)?, format!("OK={kuma}\nFAIL={down}\nSEEN=non\n"));
    let said = server.run("waqf", &["status"], "", &[])?;
    assert!(said.code == Some(1) && said.text.contains("n'arrive à personne"), "{}", said.text);

    for (answers, env) in [
        (format!("{FINE}\n{WRONG}\n"), ("FAKE_DEAF", FINE)),
        (format!("{FINE}\n{WRONG}\n"), ("FAKE_DEAF", WRONG)),
        (format!("{FINE}\n{FINE}\n"), ("FAKE_DEAF", "")),
        ("https://a b\nhttps://a\"b\nfile:///etc\n".to_owned(), ("FAKE_DEAF", "")),
        (format!("{FINE}\n{WRONG}\n"), ("FAKE_INACTIVE", "waqf-watch.timer")),
    ] {
        let said = server.run("waqf", &["watch"], &answers, &[env])?;
        assert_eq!(said.code, Some(1), "{answers} : {}", said.text);
        assert!(fs::read_to_string(&config)?.contains(kuma), "{answers} : l'ancien réglage reste");
    }
    // Sans adresse d'alerte : pas de fausse alerte possible d'ici, l'essai à faire est dit, et rappelé tant qu'il n'est pas fait.
    for (answer, reminded) in [("", true), ("o\n", false)] {
        let said = server.run("waqf", &["watch"], &format!("{FINE}\n\n{answer}"), &[])?;
        assert!(said.code == Some(0) && said.text.contains("À ESSAYER"), "{}", said.text);
        let said = server.run("waqf", &["status"], "", &[])?;
        assert_eq!(said.text.contains("jamais essayée"), reminded, "{}", said.text);
    }
    let said = server.run("waqf", &["watch", "--off"], "", &[])?;
    assert!(said.code == Some(0) && !config.exists(), "{}", said.text);
    Ok(())
}

/// L'état du serveur rappelle une alerte absente ou arrêtée ; l'installation pose la minuterie, et l'unité n'a pas plus de droits que celles d'à côté.
#[test]
fn ac_p2_t7_watch_is_installed_and_named_by_status() -> TestResult {
    let server = Server::new("etat")?;
    let said = server.run("waqf", &["status"], "", &[])?;
    assert!(said.code == Some(0) && said.text.contains("sudo waqf watch"), "{}", said.text);
    server.set(WRONG)?;
    let said = server.run("waqf", &["status"], "", &[])?;
    assert!(said.code == Some(0) && said.text.contains("alerte extérieure réglée"), "{}", said.text);
    let said = server.run("waqf", &["status"], "", &[("FAKE_INACTIVE", "waqf-watch.timer")])?;
    assert!(said.code == Some(1) && said.text.contains("alerte extérieure arrêtée"), "{}", said.text);
    let said = server.run("waqf", &["status"], "", &[("FAKE_FAILED", "1")])?;
    assert!(said.code == Some(1) && said.text.contains("dernier appel"), "{}", said.text);
    // Lancé par `deploy`, pas par root : ce passage-là seulement n'exige pas sudo.
    let waqf = fs::read_to_string(stack().join("waqf"))?;
    assert!(waqf.contains("[[ $EUID -eq 0 || ${as_self:-} == oui || -n $PREFIX ]]"));

    let read = |name: &str| fs::read_to_string(stack().join(name));
    let (service, setup) = (read("waqf-watch.service")?, read("setup-server.sh")?);
    for line in [
        "User=deploy",
        "ConditionPathExists=/srv/waqf/watch.env",
        "ExecStart=/srv/waqf/stack/watch.sh --pass",
        "ProtectSystem=strict",
        "NoNewPrivileges=true",
    ] {
        assert!(service.lines().any(|l| l == line), "{line}");
    }
    assert!(read("waqf-watch.timer")?.contains("OnCalendar=*:0/5\n"));
    assert!(setup.contains("waqf-watch.service waqf-watch.timer)"));
    assert!(setup.contains("waqf-offsite.timer waqf-watch.timer >/dev/null"), "minuterie activée");
    Ok(())
}
