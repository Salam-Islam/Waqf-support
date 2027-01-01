//! Livraison du staging en une commande (P2-T22k) : `deploy/stack/release.sh` sur un faux serveur (dossier jetable,
//! `WAQF_PREFIX`) et `deploy/release-info.sh` avec un faux `gh` et un vrai dépôt git jetable. Sans réseau ni Docker.

use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

type TestResult = Result<(), Box<dyn Error>>;

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const DIGEST: &str = "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const OLD: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn script(path: &Path, body: &str) -> TestResult {
    fs::write(path, format!("#!/usr/bin/env bash\n{body}\n"))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn text(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

/// `server/` : le faux serveur ; `Waqf-support-<commit>/` : l'archive ; `bin/` : outils simulés ; `calls.log` : appels notés.
struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> Result<Self, Box<dyn Error>> {
        let dir = std::env::temp_dir().join(format!("waqf-release-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let this = Self(dir);
        for d in [
            "bin",
            "server/srv/waqf/stack",
            "server/srv/waqf/state",
            "server/srv/waqf/secrets",
            "server/srv/extra-sites",
        ] {
            fs::create_dir_all(this.0.join(d))?;
        }
        for d in ["server/usr/local/sbin", "server/etc/systemd/system"] {
            fs::create_dir_all(this.0.join(d))?;
        }
        let archive = this.archive();
        fs::create_dir_all(archive.join("initdb"))?;
        let staging = repo().join("deploy/stack");
        for f in ["release.sh", "update.sh", "waqf-egress.sh", "waqf-egress.service", "waqf-backup.timer"] {
            fs::copy(staging.join(f), archive.join(f))?;
        }
        fs::write(archive.join("compose.yaml"), "neuf\n")?;
        let docs = this.0.join(format!("Waqf-support-{COMMIT}/docs"));
        fs::create_dir_all(&docs)?;
        fs::write(docs.join("VERSIONS.md"), "# Versions\n")?;
        // Comme `tar` sous un umask strict : rien pour les autres.
        fs::set_permissions(archive.join("compose.yaml"), fs::Permissions::from_mode(0o600))?;
        fs::write(archive.join("config.toml"), "log_level = \"info\"\n")?;
        fs::write(archive.join("initdb/10-waqf.sql"), "neuf\n")?;
        let log = this.0.join("calls.log");
        let log = log.display();
        script(
            &archive.join("deploy.sh"),
            &format!(
                "echo \"deploy.sh $* umask=$(umask) state=$WAQF_STATE\" >> '{log}'; [ -z \"${{FAKE_DEPLOY_FAIL:-}}\" ] || exit 1; echo \"$1\" > \"$WAQF_STATE/current-digest\""
            ),
        )?;
        script(
            &archive.join("waqf-compose"),
            "case \"$*\" in *tasksz) printf '%s' \"${FAKE_TASKS:-ok}\";; *logs*) printf 'ERROR secret-du-journal\\nWARN x\\nINFO y\\n';; esac",
        )?;

        let target = this.target();
        fs::write(target.join("compose.yaml"), "ancien\n")?;
        fs::write(target.join("config.toml"), "log_level = \"info\"\n")?;
        fs::write(target.join("config.local.toml"), "local\n")?;
        let state = this.0.join("server/srv/waqf/state");
        fs::write(
            target.join("waqf.env"),
            format!(
                "WAQF_DOMAIN=staging.example.org\nWAQF_STATE={}\nWAQF_SECRETS={}\n",
                state.display(),
                this.0.join("server/srv/waqf/secrets").display()
            ),
        )?;
        fs::write(this.0.join("server/srv/waqf/secrets/db_ro_password"), "ab".repeat(32))?;
        fs::write(state.join("current-digest"), format!("{OLD}\n"))?;

        let tools = [
            ("runuser", "[ \"$1 $2 $3\" = '-u deploy --' ] || exit 9; shift 3; exec \"$@\""),
            ("cosign", "[ -z \"${FAKE_COSIGN_FAIL:-}\" ]"),
            ("systemctl", "case \"$*\" in *\"${FAKE_INACTIVE:-aucune}\"*) exit 3;; esac"),
            ("df", "echo Avail; echo \"${FAKE_FREE:-9999999}\""),
            ("sleep", "touch \"$(dirname \"$0\")/slept\""),
            (
                "docker",
                "case \"$1\" in ps) a=\"${*: -1}\"; echo \"${a##*service=}\";; inspect) n=0; [ \"${FAKE_LOOP:-}\" != \"${*: -1}\" ] || [ ! -e \"$(dirname \"$0\")/slept\" ] || n=1; [ \"${FAKE_DOWN:-}\" != \"${*: -1}\" ] || { echo 'exited 0'; exit; }; echo \"running $n\";; esac",
            ),
            (
                "curl",
                "case \"$*\" in *healthz) printf '%s' \"${FAKE_HEALTH:-ok}\";; *) printf '%s' \"${FAKE_SITE:-200}\";; esac",
            ),
        ];
        for (tool, body) in tools {
            script(&this.0.join("bin").join(tool), &format!("echo \"{tool} home=$HOME $*\" >> '{log}'\n{body}"))?;
        }
        // Le groupe des secrets n'existe pas ici : ce geste est noté seulement, les autres sont les vrais.
        script(
            &this.0.join("bin/chown"),
            &format!(
                "case \"$1\" in root:*) echo \"chown $1\" >> '{log}'; [ -z \"${{FAKE_CHOWN_FAIL:-}}\" ];; *) exec /usr/bin/chown \"$@\";; esac"
            ),
        )?;
        Ok(this)
    }

    fn archive(&self) -> PathBuf {
        self.0.join(format!("Waqf-support-{COMMIT}/deploy/stack"))
    }

    fn target(&self) -> PathBuf {
        self.0.join("server/srv/waqf/stack")
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.join("bin").display()))
            .env("HOME", "/root")
            .env("WAQF_PREFIX", self.0.join("server"));
        command
    }

    fn run(&self, env: &[(&str, &str)]) -> Result<Output, Box<dyn Error>> {
        // Umask strict, comme à la livraison du 24 déc. 2026 : `current-digest` n'était plus lisible.
        let command = format!("umask 077; bash '{}' {DIGEST}", self.archive().join("release.sh").display());
        Ok(self.command("bash").args(["-c", &command]).envs(env.iter().copied()).output()?)
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.0.join("calls.log")).unwrap_or_default()
    }

    fn compose(&self) -> Result<String, Box<dyn Error>> {
        Ok(fs::read_to_string(self.target().join("compose.yaml"))?)
    }

    fn copies(&self) -> Result<Vec<PathBuf>, Box<dyn Error>> {
        let entries = fs::read_dir(self.0.join("server/srv/waqf"))?.collect::<Result<Vec<_>, _>>()?;
        Ok(entries.into_iter().map(|e| e.path()).filter(|p| p.to_string_lossy().contains(".avant-")).collect())
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn ac_p2_t22k_release_copies_deploys_and_proves() -> TestResult {
    let sandbox = Sandbox::new("ok")?;
    let extra = sandbox.0.join("server/srv/extra-sites");
    script(&extra.join("reapply.sh"), "echo raccord >> \"$1/compose.yaml\"")?;
    fs::write(extra.join("urls"), "https://voisin.example.org/\n")?;
    let out = sandbox.run(&[])?;
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains(&format!("LIVRÉ : {DIGEST} (commit {COMMIT})")) && !said.contains("ÉCHEC"), "{said}");
    assert!(said.contains("ok     https://voisin.example.org/"), "{said}");
    // Fichiers du dépôt posés, raccord rejoué après la copie, réglages du serveur gardés, copie d'avant complète.
    assert_eq!(sandbox.compose()?, "neuf\nraccord\n");
    assert_eq!(fs::read_to_string(sandbox.target().join("initdb/10-waqf.sql"))?, "neuf\n");
    assert_eq!(fs::read_to_string(sandbox.target().join("config.local.toml"))?, "local\n");
    for (file, expected) in [("deploy.sh", 0o755), ("compose.yaml", 0o644)] {
        let mode = fs::metadata(sandbox.target().join(file))?.permissions().mode();
        assert_eq!(mode & 0o777, expected, "{file} : droits posés malgré l'umask");
    }
    let copies = sandbox.copies()?;
    let copy = copies.first().ok_or("aucune copie d'avant")?;
    assert_eq!(fs::read_to_string(copy.join("compose.yaml"))?, "ancien\n");
    // La signature porte le commit de l'archive, est vérifiée avec le compte de deploy, avant la livraison.
    let calls = sandbox.calls();
    let position = |what: &str| calls.lines().position(|l| l.contains(what));
    let home = sandbox.0.join("server/home/deploy");
    assert!(calls.contains(&format!("cosign home={} verify ghcr.io/", home.display())), "{calls}");
    let signed = position(&format!("--certificate-github-workflow-sha {COMMIT}")).ok_or("commit non vérifié")?;
    let deployed = position(&format!("deploy.sh {DIGEST} umask=0022")).ok_or(format!("deploy.sh : {calls}"))?;
    let watched = position("sleep ").ok_or("aucune surveillance")?;
    assert!(signed < deployed && deployed < watched, "{calls}");
    assert!(calls.lines().any(|l| l.starts_with("sleep ") && l.ends_with(" 60")), "{calls}");
    // Ce que lit `waqf rollback` (P2-T54a) : version remplacée, ses fichiers, version livrée ; et la liste des versions.
    let noted = fs::read_to_string(sandbox.0.join("server/srv/waqf/state/previous"))?;
    let copy_name = copy.file_name().ok_or("nom")?.to_string_lossy();
    assert_eq!(noted, format!("{OLD} {copy_name} {DIGEST} -\n"));
    assert_eq!(fs::read_to_string(sandbox.target().join("VERSIONS.md"))?, "# Versions\n");
    // La sortie reste lisible sur le serveur si la connexion est coupée.
    assert!(fs::read_to_string(sandbox.0.join("server/srv/waqf/stack.log"))?.contains("LIVRÉ : "));
    // Le journal est compté, jamais recopié ; ce que cette commande n'installe pas est signalé.
    assert!(said.contains("1 ERROR, 1 WARN") && !said.contains("secret-du-journal"), "{said}");
    assert!(
        said.contains(
            "setup-server.sh : waqf-egress.sh waqf-update.sh waqf-egress.service waqf-backup.timer commande waqf"
        ),
        "{said}"
    );
    Ok(())
}

#[test]
fn ac_p2_t54_release_modes_do_not_depend_on_a_noexec_tmp() -> TestResult {
    // Essai du 31 déc. 2026 : l'archive est extraite dans /tmp ; monté en « noexec » (serveur durci), `[[ -x ]]` y répond non
    // pour tout fichier, et les scripts étaient posés sans droit d'exécution. Imité ici par un fichier qui porte le droit pour
    // d'autres que celui qui lance : le mode posé vient des bits du fichier, pas de ce que le système laisse exécuter là.
    let sandbox = Sandbox::new("noexec")?;
    fs::set_permissions(sandbox.archive().join("deploy.sh"), fs::Permissions::from_mode(0o655))?;
    let out = sandbox.run(&[])?;
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    let mode = fs::metadata(sandbox.target().join("deploy.sh"))?.permissions().mode();
    assert_eq!(mode & 0o777, 0o755, "{said}");
    // Même règle dans les deux autres scripts qui posent des fichiers depuis un dossier copié.
    for name in ["deploy/install.sh", "deploy/stack/release.sh", "deploy/stack/rename-stack.sh"] {
        let script = fs::read_to_string(repo().join(name))?;
        assert!(!script.contains("-x $file"), "{name}");
    }
    Ok(())
}

#[test]
fn ac_p2_t22k_release_stops_before_writing() -> TestResult {
    let cases = [
        ("signature", ("FAKE_COSIGN_FAIL", "1"), "autre commit"),
        ("filtre", ("FAKE_INACTIVE", "waqf-egress"), "filtre de sortie"),
        ("disque", ("FAKE_FREE", "1000"), "2 Gio"),
    ];
    for (name, env, message) in cases {
        let sandbox = Sandbox::new(name)?;
        let out = sandbox.run(&[env])?;
        assert_eq!(out.status.code(), Some(1), "{name}");
        assert!(text(&out).contains(message), "{name} : {}", text(&out));
        assert_eq!(sandbox.compose()?, "ancien\n", "{name}");
        assert!(sandbox.copies()?.is_empty() && !sandbox.calls().contains("deploy.sh"), "{name}");
    }
    // Une étiquette, ou un dossier qui ne nomme pas un commit complet.
    let sandbox = Sandbox::new("usage")?;
    let release = sandbox.archive().join("release.sh");
    assert!(!sandbox.command("bash").arg(&release).arg("latest").output()?.status.success());
    let main = sandbox.0.join("Waqf-support-main");
    fs::rename(sandbox.0.join(format!("Waqf-support-{COMMIT}")), &main)?;
    let out = sandbox.command("bash").arg(main.join("deploy/stack/release.sh")).arg(DIGEST).output()?;
    assert!(!out.status.success() && text(&out).contains("commit complet"), "{}", text(&out));
    assert!(sandbox.calls().is_empty(), "{}", sandbox.calls());
    // Une autre livraison en cours.
    let sandbox = Sandbox::new("verrou")?;
    let lock = sandbox.0.join("server/srv/waqf/stack.lock");
    let out = sandbox
        .command("flock")
        .arg(lock)
        .arg("bash")
        .arg(sandbox.archive().join("release.sh"))
        .arg(DIGEST)
        .output()?;
    assert!(!out.status.success() && text(&out).contains("en cours"), "{}", text(&out));
    assert_eq!(sandbox.compose()?, "ancien\n");
    Ok(())
}

#[test]
fn ac_p2_t22k_release_never_announces_a_failure_as_done() -> TestResult {
    // deploy.sh en échec (retour arrière compris) : pas livré.
    let sandbox = Sandbox::new("echec")?;
    let out = sandbox.run(&[("FAKE_DEPLOY_FAIL", "1")])?;
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out).contains("PAS LIVRÉ") && !text(&out).contains("LIVRÉ :"), "{}", text(&out));
    // La version en service garde ses fichiers : relancée et réussie, la livraison note bien ceux d'avant (P2-T54a).
    assert_eq!(sandbox.compose()?, "ancien\n");
    assert!(!sandbox.0.join("server/srv/waqf/state/previous").exists());
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert!(sandbox.run(&[])?.status.success());
    let noted = fs::read_to_string(sandbox.0.join("server/srv/waqf/state/previous"))?;
    let files = sandbox.0.join("server/srv/waqf").join(noted.split(' ').nth(1).ok_or("copie")?);
    assert_eq!(fs::read_to_string(files.join("compose.yaml"))?, "ancien\n");
    // Raccord en échec : rien n'est redémarré.
    let sandbox = Sandbox::new("raccord")?;
    script(&sandbox.0.join("server/srv/extra-sites/reapply.sh"), "exit 1")?;
    let out = sandbox.run(&[])?;
    assert_eq!(out.status.code(), Some(1));
    assert!(!sandbox.calls().contains("deploy.sh"), "{}", sandbox.calls());
    assert_eq!(sandbox.compose()?, "ancien\n", "fichiers d'avant remis");
    // Livré, mais une preuve manque : dite, et code 2. Un conteneur qui redémarre tout seul compte comme un échec.
    let cases = [
        ("FAKE_LOOP", "app", "conteneur app stable"),
        ("FAKE_DOWN", "render", "conteneur render stable"),
        ("FAKE_HEALTH", "non", "/healthz"),
        ("FAKE_TASKS", "envoi_bloque", "/tasksz"),
        ("FAKE_INACTIVE", "waqf-restore-check", "minuterie waqf-restore-check"),
        ("FAKE_SITE", "502", "https://voisin.example.org/"),
    ];
    for (key, value, proof) in cases {
        let sandbox = Sandbox::new(key)?;
        fs::write(sandbox.0.join("server/srv/extra-sites/urls"), "https://voisin.example.org/\n")?;
        let out = sandbox.run(&[(key, value)])?;
        let said = text(&out);
        assert_eq!(out.status.code(), Some(2), "{key} : {said}");
        let failed: Vec<&str> = said.lines().filter(|l| l.contains("ÉCHEC")).collect();
        assert!(matches!(failed.as_slice(), [one] if one.contains(proof)), "{key} : {said}");
    }
    Ok(())
}

/// La sauvegarde promise pour un retour est celle que `deploy.sh` a notée pour la version remplacée, jamais celle d'une autre.
#[test]
fn ac_p2_t54_release_keeps_the_backup_noted_for_the_replaced_version() -> TestResult {
    let backup = "avant-migration-20270101T000000Z.dump";
    for (name, replaced, expected) in [
        ("bonne", format!("{OLD} 190 {backup}\n"), backup),
        ("autre", format!("{DIGEST} 190 {backup}\n"), "-"),
        ("rien", String::new(), "-"),
    ] {
        let sandbox = Sandbox::new(name)?;
        let state = sandbox.0.join("server/srv/waqf/state");
        fs::write(state.join("replaced"), replaced)?;
        assert!(sandbox.run(&[])?.status.success(), "{name}");
        let previous = fs::read_to_string(state.join("previous"))?;
        assert_eq!(previous.split_whitespace().nth(3), Some(expected), "{name}");
    }
    Ok(())
}

#[test]
fn ac_p2_t22k_release_checks_the_same_signer_as_deploy() -> TestResult {
    let read = |name: &str| fs::read_to_string(repo().join("deploy/stack").join(name));
    let (release, deploy) = (read("release.sh")?, read("deploy.sh")?);
    for constant in ["readonly IMAGE=", "readonly IDENTITY=", "readonly ISSUER="] {
        let line = |s: &str| s.lines().find(|l| l.starts_with(constant)).map(str::to_owned);
        assert!(line(&release).is_some() && line(&release) == line(&deploy), "{constant}");
    }
    Ok(())
}

/// Dépôt jetable (deux commits, le second ajoute la migration 0050) et faux `gh`.
fn release_info(name: &str, env: &[(&str, &str)]) -> Result<Output, Box<dyn Error>> {
    let dir = std::env::temp_dir().join(format!("waqf-release-info-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("bin"))?;
    script(
        &dir.join("bin/gh"),
        &format!(
            "case \"$2\" in *check-runs*) printf 'check (1)\\tcompleted\\tsuccess\\t5\\ncheck (2)\\tcompleted\\t%s\\t1\\ne2e (1)\\tcompleted\\tsuccess\\t6\\n%s\\tcompleted\\tsuccess\\t7\\nimage\\tcompleted\\tsuccess\\t2\\nmutants\\tcompleted\\tskipped\\t3\\n' \"${{FAKE_CHECK:-success}}\" \"${{FAKE_PART:-e2e (2)}}\"; [ -n \"${{FAKE_UNPUBLISHED:-}}\" ] || printf 'publish\\tcompleted\\tsuccess\\t4\\n';; */jobs/4/logs) echo '2026   REF: ghcr.io/salam-islam/waqf-support@{DIGEST}';; */pulls\\?*) echo 7;; */pulls/7/files*page=1) echo \"${{FAKE_FILE:-README.md}}\";; */pulls/7/files*) ;; *) exit 1;; esac"
        ),
    )?;
    let setup = "set -e
        git init -q -b main origin; cd origin; git config user.email t@example.org; git config user.name t
        mkdir -p crates/store/migrations crates/store/src deploy/stack
        echo 'pub const SUPERUSER_MIGRATIONS: [i64; 2] = [1, '${FAKE_SUPER:-41}'];' > crates/store/src/setup.rs
        touch crates/store/migrations/0041_a.sql; git add .; git commit -qm a
        touch crates/store/migrations/0050_b.sql deploy/stack/compose.yaml; git add .; git commit -qm b
        cd ..; git clone -q origin clone; cd clone; bash \"$SCRIPT\" \"$(git rev-parse origin/main~1)\"";
    let out = Command::new("bash")
        .args(["-c", setup])
        .current_dir(&dir)
        .env("PATH", format!("{}:/usr/bin:/bin", dir.join("bin").display()))
        .env("SCRIPT", fs::canonicalize(repo().join("deploy/release-info.sh"))?)
        .envs(env.iter().copied())
        .output()?;
    let _ = fs::remove_dir_all(&dir);
    Ok(out)
}

#[test]
fn ac_p2_t22k_release_info_gives_the_exact_command() -> TestResult {
    let out = release_info("ok", &[])?;
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("Migrations nouvelles : 1\n  0050_b.sql"), "{said}");
    assert!(said.contains("deploy/stack/compose.yaml"), "{said}");
    assert!(said.contains(&format!("sudo bash ./*/deploy/stack/release.sh {DIGEST}")), "{said}");
    // Une PR qui apporte une migration plus grande ne gêne pas.
    let later = [("FAKE_FILE", "crates/store/migrations/0051_c.sql")];
    assert!(release_info("apres", &later)?.status.success());
    let refused = [
        ("FAKE_CHECK", "failure", "pas verte"),
        ("FAKE_CHECK", "skipped", "« check (2) » absent ou sauté"),
        ("FAKE_PART", "autre", "« e2e (2) » absent ou sauté"),
        ("FAKE_UNPUBLISHED", "1", "publish"),
        ("FAKE_SUPER", "50", "superutilisateur"),
        ("FAKE_FILE", "crates/store/migrations/0049_c.sql", "renuméroter"),
    ];
    for (key, value, message) in refused {
        let out = release_info(key, &[(key, value)])?;
        let said = text(&out);
        assert!(!out.status.success() && said.contains(message), "{key} : {said}");
        assert!(!said.contains("sudo bash"), "{key} : commande donnée malgré le refus");
    }
    Ok(())
}

/// P2-T50d : sur un serveur aux noms d'avant, `release.sh` n'écrit rien et donne la commande du passage.
#[test]
fn ac_p2_t50_release_asks_for_the_rename_first() -> TestResult {
    let sandbox = Sandbox::new("noms-d-avant")?;
    fs::create_dir_all(sandbox.0.join("server/srv/waqf/staging"))?;
    let out = sandbox.run(&[])?;
    let rename = sandbox.archive().join("rename-stack.sh");
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out).contains(&format!("sudo bash {}", rename.display())), "{}", text(&out));
    assert!(sandbox.copies()?.is_empty() && sandbox.calls().is_empty(), "{}", sandbox.calls());
    assert_eq!(sandbox.compose()?, "ancien\n");
    Ok(())
}

/// P2-T54j : la pile exige le secret du rôle de lecture. Un serveur préparé avant lui le reçoit avant la livraison, sans que
/// sa valeur s'affiche ; un secret présent n'est jamais remplacé ; s'il ne peut pas être créé, rien n'est livré.
#[test]
fn ac_p2_t54_release_creates_the_missing_read_only_secret() -> TestResult {
    let sandbox = Sandbox::new("read-secret")?;
    let secret = sandbox.0.join("server/srv/waqf/secrets/db_ro_password");
    assert!(sandbox.run(&[])?.status.success());
    assert_eq!(fs::read_to_string(&secret)?, "ab".repeat(32), "secret présent gardé");

    let sandbox = Sandbox::new("no-read-secret")?;
    let secret = sandbox.0.join("server/srv/waqf/secrets/db_ro_password");
    fs::remove_file(&secret)?;
    let out = sandbox.run(&[("FAKE_CHOWN_FAIL", "1")])?;
    assert!(!out.status.success() && text(&out).contains("impossible à créer"), "{}", text(&out));
    assert!(!secret.exists() && !sandbox.calls().contains("deploy.sh"), "{}", sandbox.calls());
    assert_eq!(sandbox.compose()?, "ancien\n");

    let sandbox = Sandbox::new("new-read-secret")?;
    let secret = sandbox.0.join("server/srv/waqf/secrets/db_ro_password");
    fs::remove_file(&secret)?;
    let out = sandbox.run(&[])?;
    assert!(out.status.success(), "{}", text(&out));
    let value = fs::read_to_string(&secret)?;
    assert!(value.len() == 64 && value.chars().all(|c| c.is_ascii_hexdigit()), "forme attendue par app-ro.sh");
    assert_eq!(fs::metadata(&secret)?.permissions().mode() & 0o777, 0o440);
    assert!(!text(&out).contains(&value) && !sandbox.calls().contains(&value), "jamais affiché");
    let calls = sandbox.calls();
    assert!(calls.contains("chown root:waqf-secrets\n") && calls.contains("deploy.sh "), "{calls}");
    Ok(())
}
