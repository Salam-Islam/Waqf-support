//! Passage d'un serveur aux noms neutres (P2-T50d) : `deploy/stack/rename-stack.sh` sur un faux serveur (dossier jetable,
//! `WAQF_PREFIX`), sans Docker. Les deux piles sont simulées par un fichier témoin chacune : démarrer l'une pendant que
//! l'autre existe est noté « CONFLIT » (deux PostgreSQL sur les mêmes fichiers).

use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

type TestResult = Result<(), Box<dyn Error>>;

const DIGEST: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BEFORE: &str = "waqf-staging";
const AFTER: &str = "waqf";

fn stack() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/stack")
}

fn script(path: &Path, body: &str) -> TestResult {
    fs::write(path, format!("#!/usr/bin/env bash\n{body}\n"))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn text(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

/// `server/` : le faux serveur aux noms d'avant, en service ; `archive/` : les fichiers du dépôt ; `run/` : un témoin par
/// pile en service ; `bin/` : outils simulés ; `calls.log` : appels notés.
struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> Result<Self, Box<dyn Error>> {
        let dir = std::env::temp_dir().join(format!("waqf-rename-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let this = Self(dir);
        for d in ["bin", "run", "archive/initdb", "server/etc/systemd/system", "server/srv/extra-sites"] {
            fs::create_dir_all(this.0.join(d))?;
        }
        for d in ["staging", "state"] {
            fs::create_dir_all(this.srv(d))?;
        }
        let (old, archive) = (this.srv("staging"), this.0.join("archive"));
        this.fake_stack(&old, BEFORE, AFTER)?;
        this.fake_stack(&archive, AFTER, BEFORE)?;
        fs::write(this.0.join("run").join(BEFORE), "")?;

        fs::copy(stack().join("rename-stack.sh"), archive.join("rename-stack.sh"))?;
        fs::write(archive.join("compose.yaml"), "neuf\n")?;
        fs::write(archive.join("initdb/10-waqf.sql"), "neuf\n")?;
        fs::write(archive.join("waqf-backup.service"), "unité neuve\n")?;
        fs::write(archive.join("waqf-restore-check.timer"), "unité neuve\n")?;
        fs::write(this.unit("waqf-backup.service"), "unité ancienne\n")?;

        fs::write(old.join("compose.yaml"), "ancien\n")?;
        fs::write(old.join("config.local.toml"), "local\n")?;
        // Sans retour à la ligne final, comme un fichier complété à la main.
        let env = format!(
            "WAQF_DOMAIN=support.example.org\nWAQF_STATE={}\nWAQF_CONFIG={}/config.local.toml\nWAQF_SEND_SECRET=oui",
            this.srv("state").display(),
            old.display()
        );
        fs::write(old.join("staging.env"), env)?;
        fs::write(this.srv("state/current-digest"), format!("{DIGEST}\n"))?;

        let tools = [
            ("runuser", "[ \"$1 $2 $3 $PWD\" = '-u deploy -- /' ] || exit 9; shift 3; exec \"$@\""),
            (
                "systemctl",
                "case \"$1\" in show) echo \"${FAKE_STATE:-inactive}\";; is-active) exit \"${FAKE_FILTER:-0}\";; daemon-reload) exit \"${FAKE_RELOAD:-0}\";; esac",
            ),
            (
                "docker",
                "p=\"${*: -1}\"; [ \"$1\" = ps ] && { [ ! -e \"$(dirname \"$0\")/../run/${p##*project=}\" ] || echo cid; }",
            ),
            ("curl", "case \"$*\" in *healthz) printf ok;; *) printf '%s' \"${FAKE_SITE:-200}\";; esac"),
            ("sleep", "true"),
        ];
        for (tool, body) in tools {
            script(&this.0.join("bin").join(tool), body)?;
        }
        Ok(this)
    }

    /// Faux `waqf-compose` et `backup.sh` de la pile `me`.
    fn fake_stack(&self, dir: &Path, me: &str, other: &str) -> TestResult {
        let (log, run) = (self.0.join("calls.log"), self.0.join("run"));
        let (log, run) = (log.display(), run.display());
        script(
            &dir.join("waqf-compose"),
            &format!(
                "echo \"{me} $1\" >> '{log}'
case \"$1\" in
config) [ -z \"${{FAKE_BAD_CONFIG:-}}\" ];;
up) [ ! -e '{run}/{other}' ] || {{ echo CONFLIT >> '{log}'; exit 1; }}
  touch '{run}/{me}'
  [ \"${{FAKE_NO_UP:-}}\" != {me} ];;
down) [ \"$*\" = down ] || {{ echo \"VOLUMES $*\" >> '{log}'; exit 1; }}
  [ \"${{FAKE_NO_DOWN:-}}\" != {me} ] || exit 1
  rm -f '{run}/{me}';;
exec) [ -e '{run}/{me}' ] && [ \"${{FAKE_SICK:-}}\" != {me} ] && printf ready;;
esac"
            ),
        )?;
        script(
            &dir.join("backup.sh"),
            &format!("echo \"{me} backup $WAQF_BACKUPS\" >> '{log}'; [ -z \"${{FAKE_BACKUP_FAIL:-}}\" ]"),
        )
    }

    fn srv(&self, name: &str) -> PathBuf {
        self.0.join("server/srv/waqf").join(name)
    }

    fn unit(&self, name: &str) -> PathBuf {
        self.0.join("server/etc/systemd/system").join(name)
    }

    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Result<Output, Box<dyn Error>> {
        let _ = fs::remove_file(self.0.join("calls.log"));
        Ok(Command::new("bash")
            .arg(self.0.join("archive/rename-stack.sh"))
            .args(args)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.join("bin").display()))
            .env("WAQF_PREFIX", self.0.join("server"))
            .envs(env.iter().copied())
            .output()?)
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.0.join("calls.log")).unwrap_or_default()
    }

    /// Une seule pile en service, `project` ; jamais deux à la fois, jamais un volume effacé.
    fn assert_only(&self, project: &str, case: &str) {
        for (name, expected) in [(BEFORE, project == BEFORE), (AFTER, project == AFTER)] {
            assert_eq!(self.0.join("run").join(name).exists(), expected, "{case} : pile {name} ; {}", self.calls());
        }
        let calls = self.calls();
        assert!(!calls.contains("CONFLIT") && !calls.contains("VOLUMES"), "{case} : {calls}");
    }

    /// Les noms d'avant, exactement comme au départ.
    fn assert_before(&self, case: &str) -> TestResult {
        self.assert_only(BEFORE, case);
        assert!(!self.srv("stack").exists() && !self.srv("staging.avant-noms").exists(), "{case} : dossiers");
        assert_eq!(fs::read_to_string(self.srv("staging/compose.yaml"))?, "ancien\n", "{case}");
        assert_eq!(fs::read_to_string(self.unit("waqf-backup.service"))?, "unité ancienne\n", "{case}");
        let env = fs::read_to_string(self.srv("staging/staging.env"))?;
        assert!(env.contains("/srv/waqf/staging/config.local.toml") && !env.contains("WAQF_VOLUMES"), "{case} : {env}");
        Ok(())
    }

    fn assert_after(&self, case: &str) -> TestResult {
        self.assert_only(AFTER, case);
        assert!(!self.srv("staging").exists(), "{case} : ancien dossier");
        assert_eq!(fs::read_to_string(self.srv("stack/compose.yaml"))?, "neuf\n", "{case}");
        assert_eq!(fs::read_to_string(self.unit("waqf-backup.service"))?, "unité neuve\n", "{case}");
        Ok(())
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn ac_p2_t50_rename_keeps_data_and_settings() -> TestResult {
    let sandbox = Sandbox::new("ok")?;
    let hook = sandbox.0.join("server/srv/extra-sites/reapply.sh");
    script(&hook, "echo raccord > \"$1/raccord\"")?;
    let out = sandbox.run(&[], &[])?;
    let said = text(&out);
    assert!(out.status.success() && said.contains("RENOMMÉ : "), "{said}");
    sandbox.assert_after("passage")?;
    // La base et les certificats restent dans leurs volumes ; les réglages du serveur suivent, le raccord est rejoué.
    let env = fs::read_to_string(sandbox.srv("stack/waqf.env"))?;
    let config = format!("WAQF_CONFIG={}/config.local.toml", sandbox.srv("stack").display());
    for line in ["WAQF_VOLUMES=waqf-staging", "WAQF_SEND_SECRET=oui", "WAQF_DOMAIN=support.example.org", &config] {
        assert!(env.lines().any(|l| l == line), "{line} : {env}");
    }
    assert!(!sandbox.srv("stack/staging.env").exists());
    assert_eq!(fs::read_to_string(sandbox.srv("stack/config.local.toml"))?, "local\n");
    assert_eq!(fs::read_to_string(sandbox.srv("stack/initdb/10-waqf.sql"))?, "neuf\n");
    assert_eq!(fs::read_to_string(sandbox.srv("stack/raccord"))?, "raccord\n");
    // Une unité que le serveur n'avait pas n'est pas ajoutée.
    assert!(!sandbox.unit("waqf-restore-check.timer").exists());
    // Sauvegarde, puis arrêt complet, puis démarrage.
    let calls = sandbox.calls();
    let at = |what: &str| calls.lines().position(|l| l.starts_with(what)).ok_or(format!("{what} : {calls}"));
    assert!(at("waqf-staging backup")? < at("waqf-staging down")? && at("waqf-staging down")? < at("waqf up")?);
    // Relancé : rien à faire.
    let again = sandbox.run(&[], &[])?;
    assert!(again.status.success() && text(&again).contains("Déjà"), "{}", text(&again));
    assert_eq!(sandbox.calls(), "waqf exec\n", "seulement regardée");

    // Retour : les réglages changés depuis sont gardés.
    fs::write(sandbox.srv("stack/config.local.toml"), "local changé\n")?;
    let out = sandbox.run(&["--back"], &[])?;
    assert!(out.status.success(), "{}", text(&out));
    sandbox.assert_before("retour")?;
    assert_eq!(fs::read_to_string(sandbox.srv("staging/config.local.toml"))?, "local changé\n");
    assert!(sandbox.calls().contains("waqf backup"), "{}", sandbox.calls());
    // Puis de nouveau en avant.
    assert!(sandbox.run(&[], &[])?.status.success());
    sandbox.assert_after("second passage")
}

#[test]
fn ac_p2_t50_rename_stops_before_touching_the_stack() -> TestResult {
    let cases = [
        ("filtre", ("FAKE_FILTER", "3"), "filtre de sortie"),
        ("sauvegarde-en-cours", ("FAKE_STATE", "activating"), "en cours"),
        ("malade", ("FAKE_SICK", BEFORE), "ne répond pas"),
        ("fichiers", ("FAKE_BAD_CONFIG", "1"), "rien n'est changé"),
        ("sauvegarde", ("FAKE_BACKUP_FAIL", "1"), "sauvegarde en échec"),
    ];
    for (name, env, message) in cases {
        let sandbox = Sandbox::new(name)?;
        let out = sandbox.run(&[], &[env])?;
        assert!(!out.status.success() && text(&out).contains(message), "{name} : {}", text(&out));
        assert!(!sandbox.calls().contains(" down") && !sandbox.calls().contains(" up"), "{name} : {}", sandbox.calls());
        sandbox.assert_before(name)?;
    }
    // Une livraison en cours, par release.sh (avant ou après) ou par deploy.sh.
    for lock in ["staging.lock", "stack.lock", "state/deploy.lock"] {
        let sandbox = Sandbox::new("verrou")?;
        let held = fs::File::create(sandbox.srv(lock))?;
        held.lock()?;
        let out = sandbox.run(&[], &[])?;
        assert!(!out.status.success() && text(&out).contains("livraison est en cours"), "{lock} : {}", text(&out));
        sandbox.assert_before(lock)?;
    }
    let sandbox = Sandbox::new("usage")?;
    for args in [&["--volumes"][..], &["--back"], &["--back", "x"]] {
        assert!(!sandbox.run(args, &[])?.status.success(), "{args:?}");
        sandbox.assert_before("usage")?;
    }
    Ok(())
}

#[test]
fn ac_p2_t50_rename_failure_restores_the_stack_in_service() -> TestResult {
    let cases = [("FAKE_NO_UP", AFTER), ("FAKE_SICK", AFTER), ("FAKE_NO_DOWN", BEFORE), ("FAKE_RELOAD", "1")];
    for (key, value) in cases {
        let sandbox = Sandbox::new(key)?;
        // Le rechargement de systemd échoue aussi au retour : la pile est relancée, et l'écart est dit.
        let out = sandbox.run(&[], &[(key, value)])?;
        assert_eq!(out.status.code(), Some(1), "{key} : {}", text(&out));
        assert!(!text(&out).lines().any(|l| l.starts_with("RENOMMÉ")), "{key} : {}", text(&out));
        if key == "FAKE_RELOAD" {
            assert!(text(&out).contains("unités systemd ne sont pas remises"), "{}", text(&out));
            sandbox.assert_only(BEFORE, key);
            // Relancé une fois systemd réparé, il finit le travail.
            assert!(sandbox.run(&[], &[])?.status.success());
            sandbox.assert_after(key)?;
        } else {
            assert!(text(&out).contains("PAS RENOMMÉ"), "{key} : {}", text(&out));
            sandbox.assert_before(key)?;
        }
    }
    // La nouvelle pile ne démarre pas et ne s'arrête plus : l'ancienne n'est jamais lancée à côté d'elle.
    let sandbox = Sandbox::new("bloquee")?;
    let out = sandbox.run(&[], &[("FAKE_NO_UP", AFTER), ("FAKE_NO_DOWN", AFTER)])?;
    assert!(!out.status.success() && text(&out).contains("intervention manuelle"), "{}", text(&out));
    sandbox.assert_only(AFTER, "bloquée");

    // Retour en échec : les nouveaux noms restent en service.
    for (key, value) in [("FAKE_NO_UP", BEFORE), ("FAKE_SICK", BEFORE), ("FAKE_NO_DOWN", AFTER)] {
        let sandbox = Sandbox::new(&format!("retour-{key}"))?;
        assert!(sandbox.run(&[], &[])?.status.success());
        let out = sandbox.run(&["--back"], &[(key, value)])?;
        assert_eq!(out.status.code(), Some(1), "{key} : {}", text(&out));
        sandbox.assert_after(key)?;
        assert!(sandbox.run(&["--back"], &[])?.status.success(), "{key} : retour relancé");
        sandbox.assert_before(key)?;
    }
    Ok(())
}

/// Coupure (`kill -9`) juste avant la commande numéro N du script, pour chaque N, au passage comme au retour ; la même
/// commande relancée finit toujours, et l'autre ne laisse jamais le site arrêté.
/// Quatre parts, lancées en même temps : 236 coupures l'une après l'autre prenaient 40 s.
#[test]
fn ac_p2_t50_rename_resumes_after_a_power_cut() -> TestResult {
    let parts = [(false, 1), (false, 2), (true, 1), (true, 2)];
    std::thread::scope(|scope| {
        let running =
            parts.map(|(back, first)| scope.spawn(move || cut_every_step(back, first).map_err(|e| e.to_string())));
        for part in running {
            part.join().map_err(|_| "une part a paniqué")??;
        }
        Ok(())
    })
}

fn cut_every_step(back: bool, first: usize) -> TestResult {
    let args: &[&str] = if back { &["--back"] } else { &[] };
    let mut cuts = 0;
    for step in (first..).step_by(2) {
        let sandbox = Sandbox::new(&format!("coupure-{back}-{first}"))?;
        if back {
            assert!(sandbox.run(&[], &[])?.status.success());
        }
        // Lu par bash avant le script : le compteur ne vaut que pour lui, pas pour les outils simulés.
        let trap = sandbox.0.join("coupure.sh");
        fs::write(
            &trap,
            "case \"$0\" in */rename-stack.sh) set -T; n=0; trap '((BASHPID != $$ || ++n != CUT)) || kill -9 $$' DEBUG;; esac\n",
        )?;
        let env = [("BASH_ENV", trap.to_string_lossy().into_owned()), ("CUT", step.to_string())];
        let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
        if sandbox.run(args, &env)?.status.success() {
            break;
        }
        cuts += 1;
        let case = format!("retour={back} coupure={step}");
        // Une fois sur deux, l'autre commande d'abord : elle peut refuser, jamais laisser deux piles.
        if step % 2 == 0 {
            let other: &[&str] = if back { &[] } else { &["--back"] };
            let done = sandbox.run(other, &[])?.status.success();
            assert!(!sandbox.calls().contains("CONFLIT"), "{case}");
            if done {
                sandbox.assert_only(if back { AFTER } else { BEFORE }, &case);
            }
        }
        let out = sandbox.run(args, &[])?;
        if out.status.success() {
            if back { sandbox.assert_before(&case)? } else { sandbox.assert_after(&case)? }
        } else {
            // Le retour était déjà fini : il le dit, et la pile d'avant est en service.
            assert!(back && text(&out).contains("déjà aux noms d'avant"), "{case} : {}", text(&out));
            sandbox.assert_before(&case)?;
        }
    }
    assert!(cuts > 25, "retour={back} : {cuts} coupures seulement");
    Ok(())
}

/// Le Caddy recréé sert aussi les sites voisins : un voisin muet est signalé.
#[test]
fn ac_p2_t50_rename_reports_a_silent_neighbour() -> TestResult {
    let sandbox = Sandbox::new("voisin")?;
    fs::write(sandbox.0.join("server/srv/extra-sites/urls"), "https://voisin.example.org/\n")?;
    let out = sandbox.run(&[], &[("FAKE_SITE", "502")])?;
    assert!(out.status.success() && text(&out).contains("ATTENTION : https://voisin.example.org/"), "{}", text(&out));
    let out = sandbox.run(&["--back"], &[])?;
    assert!(out.status.success() && !text(&out).contains("ATTENTION"), "{}", text(&out));
    Ok(())
}

/// Le retour remet des fichiers écrits pour la version du passage : refusé si une autre est en service.
#[test]
fn ac_p2_t50_rename_back_needs_the_same_version() -> TestResult {
    let sandbox = Sandbox::new("version")?;
    assert!(sandbox.run(&[], &[])?.status.success());
    fs::write(sandbox.srv("state/current-digest"), format!("sha256:{}\n", "b".repeat(64)))?;
    let out = sandbox.run(&["--back"], &[])?;
    assert!(!out.status.success() && text(&out).contains(DIGEST), "{}", text(&out));
    sandbox.assert_after("refusé")
}

/// Les noms : ceux de la pile, et des volumes qui ne suivent pas le nom du projet.
#[test]
fn ac_p2_t50_neutral_names() -> TestResult {
    let compose = fs::read_to_string(stack().join("compose.yaml"))?;
    assert!(compose.lines().any(|l| l == "name: waqf"), "nom de la pile");
    for volume in ["pgdata", "caddy_data", "caddy_config"] {
        let block = format!("  {volume}:\n    name: ${{WAQF_VOLUMES:-waqf}}_{volume}\n");
        assert!(compose.contains(&block), "{volume}");
    }
    // Seuls les fichiers qui connaissent l'ancien nom pour en sortir le disent encore.
    let transition = ["rename-stack.sh", "release.sh", "setup-server.sh"];
    for entry in fs::read_dir(stack())?.chain(fs::read_dir(stack().join("initdb"))?) {
        let path = entry?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if path.is_file() && !transition.contains(&name.as_str()) {
            assert!(!fs::read_to_string(&path)?.to_lowercase().contains("staging"), "{name} parle encore de staging");
        }
    }
    // `veille.yml` lit encore `deploy/staging/compose.yaml` : le lien reste tant que ce fichier de la CI n'a pas changé.
    let watch = fs::read_to_string(stack().join("../../.github/workflows/veille.yml"))?;
    let link = fs::read_link(stack().join("../staging")).ok();
    let expected = watch.contains("deploy/staging/").then(|| PathBuf::from("stack"));
    assert_eq!(link, expected, "lien deploy/staging : seulement tant que veille.yml s'en sert");
    Ok(())
}
