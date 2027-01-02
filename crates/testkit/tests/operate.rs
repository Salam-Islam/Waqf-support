//! La commande de tous les jours (P2-T54a) : `deploy/stack/waqf` sur un faux serveur (dossier jetable, `WAQF_PREFIX`),
//! avec de faux outils. Sans réseau ni Docker.

use std::error::Error;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

type TestResult = Result<(), Box<dyn Error>>;

const NEW: &str = "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const OLD: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const COPY: &str = "stack.avant-20270101T000000Z";

fn script(path: &Path, body: &str) -> TestResult {
    fs::write(path, format!("#!/usr/bin/env bash\n{body}\n"))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

/// La liste des versions, chacune avec ce qu'elle dit du retour arrière.
fn versions(entries: &[(&str, &str)]) -> String {
    let entry = |(n, back): &(&str, &str)| format!("## {n} (1 janvier 2027)\n\n- **Retour arrière** : {back}\n\n");
    format!("# Versions\n\n{}", entries.iter().map(entry).collect::<String>())
}

struct Said {
    code: Option<i32>,
    text: String,
    calls: String,
}

/// Serveur où la version 1.1.0 (`NEW`) a remplacé la 1.0.0 (`OLD`), dont les fichiers attendent dans `COPY`.
struct Server(PathBuf);

impl Server {
    fn new(name: &str) -> Result<Self, Box<dyn Error>> {
        let dir = std::env::temp_dir().join(format!("waqf-operate-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let this = Self(dir);
        let root = this.root();
        for d in ["stack", COPY, "state", "backups"] {
            fs::create_dir_all(root.join(d))?;
        }
        fs::create_dir_all(this.0.join("bin"))?;
        let log = this.0.join("calls.log").display().to_string();
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/stack/waqf");
        fs::copy(&repo, root.join("stack/waqf"))?;
        fs::copy(repo.with_file_name("domain.sh"), root.join("stack/domain.sh"))?;
        for (dir, version) in [("stack", "neuf"), (COPY, "ancien")] {
            let dir = root.join(dir);
            fs::write(dir.join("compose.yaml"), format!("{version}\n"))?;
            fs::write(dir.join("config.local.toml"), format!("réglages {version}\n"))?;
            fs::write(
                dir.join("waqf.env"),
                format!(
                    "WAQF_DOMAIN=support.example.org\nWAQF_STATE={}\nWAQF_CONFIG={}\n",
                    root.join("state").display(),
                    root.join("stack/config.local.toml").display()
                ),
            )?;
            script(
                &dir.join("deploy.sh"),
                &format!(
                    "echo \"deploy.sh {version} $*\" >> '{log}'; [ -z \"${{FAKE_DEPLOY_FAIL:-}}\" ] || exit 1; echo \"$1\" > \"$WAQF_STATE/current-digest\""
                ),
            )?;
            for (tool, body) in [
                (
                    "waqf-compose",
                    "case \"$*\" in *tasksz) printf %s \"${FAKE_TASKS:-ok}\" ;; *psql*c@example.org) echo live ;; *psql*d@example.org) ;; *psql*chef@example.org) echo 1 ;; *psql*) echo parallel ;; esac",
                ),
                ("backup.sh", "exit \"${FAKE_BACKUP:-0}\""),
                ("offsite.sh", "exit \"${FAKE_OFFSITE:-0}\""),
                (
                    "restore.sh",
                    "echo \"retour $WAQF_BACK_FILES $WAQF_BACK_DIGEST\"; [ -n \"${FAKE_RESTORE:-}\" ] || exit 7; TARGET=${BASH_SOURCE[0]%/*}; place \"$WAQF_BACK_FILES\"; echo \"$WAQF_BACK_DIGEST\" > \"$WAQF_STATE/current-digest\"",
                ),
                ("update.sh", "echo 'Nouvelle version : 1.1.0'; exit \"${FAKE_UPDATE:-0}\""),
            ] {
                script(&dir.join(tool), &format!("echo \"{tool} $*\" >> '{log}'\n{body}"))?;
            }
        }
        fs::write(root.join("stack/VERSIONS.md"), versions(&[("1.1.0", "possible."), ("1.0.0", "impossible.")]))?;
        fs::write(root.join("state/current-digest"), format!("{NEW}\n"))?;
        fs::write(root.join("state/previous"), format!("{OLD} {COPY} {NEW}\n"))?;
        fs::write(root.join("backups/restore-check.last"), "OK 2027-01-03T05:00:00Z waqf-x.dump\n")?;
        for (tool, body) in [
            ("runuser", "[ \"$1 $2 $3\" = '-u deploy --' ] || exit 9; shift 3; exec \"$@\"".to_owned()),
            (
                "docker",
                format!(
                    "case \"$*\" in *'image inspect'*@{NEW}) echo \"WAQF_VERSION=${{FAKE_NEW-1.1.0}}\" ;; *'image inspect'*@{OLD}) echo \"WAQF_VERSION=${{FAKE_OLD-1.0.0}}\" ;; ps*service=\"${{FAKE_DOWN:-aucun}}\"*) ;; ps*) echo c1 ;; pull*) exit \"${{FAKE_PULL:-0}}\" ;; esac"
                ),
            ),
            (
                "curl",
                "case \"$*\" in *\"${FAKE_SILENT:-aucun}/healthz\") ;; *) printf %s \"${FAKE_HEALTH:-ok}\" ;; esac"
                    .to_owned(),
            ),
            ("getent", "[ \"$2\" != inconnu.example.org ] && echo 192.0.2.10".to_owned()),
            ("systemctl", "case \"$*\" in *\"${FAKE_INACTIVE:-aucune}\"*) exit 3 ;; esac".to_owned()),
            ("df", "echo Avail; echo \"${FAKE_FREE:-9999999}\"".to_owned()),
        ] {
            script(&this.0.join("bin").join(tool), &format!("echo \"{tool} $*\" >> '{log}'\n{body}"))?;
        }
        Ok(this)
    }

    fn root(&self) -> PathBuf {
        self.0.join("server/srv/waqf")
    }

    fn read(&self, name: &str) -> Result<String, Box<dyn Error>> {
        Ok(fs::read_to_string(self.root().join(name))?)
    }

    fn run(&self, args: &[&str], answer: &str, env: &[(&str, &str)]) -> Result<Said, Box<dyn Error>> {
        let _ = fs::remove_file(self.0.join("calls.log"));
        let mut child = Command::new("bash")
            .arg(self.root().join("stack/waqf"))
            .args(args)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.join("bin").display()))
            .env("WAQF_PREFIX", self.0.join("server"))
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let _ = child.stdin.take().ok_or("entrée")?.write_all(answer.as_bytes());
        let out = child.wait_with_output()?;
        Ok(Said {
            code: out.status.code(),
            text: format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)),
            calls: fs::read_to_string(self.0.join("calls.log")).unwrap_or_default(),
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// L'état dit « tout va bien » seulement quand tout va bien ; chaque panne a sa ligne et le code 1.
#[test]
fn ac_p2_t54_status_names_every_problem() -> TestResult {
    let server = Server::new("status")?;
    let said = server.run(&["status"], "", &[])?;
    assert_eq!(said.code, Some(0), "{}", said.text);
    assert!(said.text.contains("Version : 1.1.0") && said.text.contains("Tout va bien."), "{}", said.text);
    // Pas de copie ailleurs : dit, sans être une panne.
    assert!(said.text.contains("aucune copie hors de cette machine"), "{}", said.text);
    let update = server.run(&["status"], "", &[("FAKE_UPDATE", "10")])?;
    assert!(update.code == Some(0) && update.text.contains("version plus récente existe"), "{}", update.text);
    // Quittée par un retour : ne pas la conseiller de nouveau.
    fs::write(server.root().join("state/update-tried"), "1.1.0\n")?;
    let left = server.run(&["status"], "", &[("FAKE_UPDATE", "10")])?;
    assert!(left.code == Some(0) && left.text.contains("puis quittée"), "{}", left.text);
    let offline = server.run(&["status"], "", &[("FAKE_UPDATE", "1")])?;
    assert!(offline.code == Some(0) && !offline.text.contains("dernière version"), "{}", offline.text);

    // Réglage de la copie disparu : offsite.sh le sait, l'état le dit.
    let lost = server.run(&["status"], "", &[("FAKE_OFFSITE", "1")])?;
    assert!(lost.code == Some(1) && lost.text.contains("copie hors du serveur en retard"), "{}", lost.text);
    fs::write(server.root().join("offsite.env"), "")?;
    for (env, expected) in [
        (("FAKE_DOWN", "render"), "render ne tourne pas"),
        (("FAKE_HEALTH", "non"), "pas de réponse en HTTPS"),
        (("FAKE_TASKS", "retard"), "tâches de fond en retard"),
        (("FAKE_BACKUP", "1"), "aucune sauvegarde récente"),
        (("FAKE_OFFSITE", "1"), "copie hors du serveur en retard"),
        (("FAKE_FREE", "1000"), "moins de 2 Gio libres"),
        (("FAKE_INACTIVE", "waqf-egress.service"), "waqf-egress.service arrêté"),
    ] {
        let said = server.run(&["status"], "", &[env])?;
        assert_eq!(said.code, Some(1), "{expected} : {}", said.text);
        assert!(said.text.contains(expected) && said.text.contains("1 point(s) à voir"), "{expected} : {}", said.text);
    }
    let last = fs::File::options().write(true).open(server.root().join("backups/restore-check.last"))?;
    last.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(17 * 24 * 3600))?;
    let said = server.run(&["status"], "", &[])?;
    assert!(said.code == Some(1) && said.text.contains("plus essayée"), "{}", said.text);
    fs::write(server.root().join("backups/restore-check.last"), "ECHEC 2027-01-03T05:00:00Z chaîne rompue\n")?;
    let said = server.run(&["status"], "", &[])?;
    assert!(said.code == Some(1) && said.text.contains("chaîne rompue"), "{}", said.text);
    // Jamais essayée : normal la première semaine, plus au bout de deux.
    fs::remove_file(server.root().join("backups/restore-check.last"))?;
    let said = server.run(&["status"], "", &[])?;
    assert!(said.code == Some(0) && said.text.contains("pas encore essayée"), "{}", said.text);
    let installed = fs::File::options().append(true).open(server.root().join("stack/waqf.env"))?;
    installed.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(17 * 24 * 3600))?;
    let said = server.run(&["status"], "", &[])?;
    assert!(said.code == Some(1) && said.text.contains("jamais essayée"), "{}", said.text);
    Ok(())
}

/// Retour : image et fichiers d'avant, réglages du serveur gardés ; refait, il s'annule.
#[test]
fn ac_p2_t54_rollback_returns_and_can_be_undone() -> TestResult {
    let server = Server::new("rollback")?;
    let said = server.run(&["rollback"], "oui\n", &[])?;
    assert_eq!(said.code, Some(0), "{}", said.text);
    assert!(said.text.contains("1.1.0 : possible") && !said.text.contains("1.0.0 : impossible"), "{}", said.text);
    assert!(said.calls.contains(&format!("deploy.sh ancien {OLD}")), "{}", said.calls);
    assert_eq!(server.read("stack/compose.yaml")?, "ancien\n");
    assert_eq!(server.read("stack/config.local.toml")?, "réglages neuf\n");
    assert_eq!(server.read("state/update-tried")?, "1.1.0\n", "la minuterie remettrait la version quittée");
    let noted = server.read("state/previous")?;
    assert!(noted.starts_with(&format!("{NEW} stack.avant-")) && noted.ends_with(&format!(" {OLD} -\n")), "{noted}");

    // Le nom d'une copie porte la seconde où elle est faite.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let said = server.run(&["rollback"], "oui\n", &[])?;
    assert_eq!(said.code, Some(0), "{}", said.text);
    assert_eq!(server.read("stack/compose.yaml")?, "neuf\n");
    assert_eq!(server.read("state/current-digest")?, format!("{NEW}\n"));
    // Revenu, mais un point à voir : ce n'est ni un échec ni un succès muet.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let said = server.run(&["rollback"], "oui\n", &[("FAKE_TASKS", "retard")])?;
    assert!(said.code == Some(2) && said.text.contains("REVENU"), "{}", said.text);
    Ok(())
}

/// La version d'avant ne marche plus sur la base : elle revient avec la sauvegarde faite juste avant sa mise à jour, jamais une autre.
#[test]
fn ac_p2_t54_rollback_with_its_backup_when_the_base_changed() -> TestResult {
    let server = Server::new("chaine")?;
    fs::write(server.root().join("stack/VERSIONS.md"), versions(&[("1.1.0", "impossible, base changée.")]))?;
    let right = "avant-migration-20270101T000009Z.dump";
    for name in ["avant-migration-20261231T235959Z.dump", right, "avant-migration-20270102T000000Z.dump"] {
        fs::write(server.root().join("backups").join(name), "PGDMP")?;
    }
    let previous = format!("{OLD} {COPY} {NEW} {right}\n");
    fs::write(server.root().join("state/previous"), &previous)?;
    let refused = server.run(&["rollback"], "", &[])?;
    assert_eq!(refused.code, Some(1), "{}", refused.text);
    assert!(refused.text.contains("ne marche plus sur la base"), "{}", refused.text);
    assert!(refused.calls.contains(&format!("restore.sh {right}")), "{}", refused.calls);
    assert_eq!(server.read("state/previous")?, previous);
    // Effacée depuis, ou jamais notée : refus, même si une autre plus récente est là.
    for lost in
        [format!("{OLD} {COPY} {NEW} avant-migration-20270101T000008Z.dump\n"), format!("{OLD} {COPY} {NEW} -\n")]
    {
        fs::write(server.root().join("state/previous"), &lost)?;
        let said = server.run(&["rollback"], "", &[("FAKE_RESTORE", "1")])?;
        assert!(said.code == Some(1) && said.text.contains("n'est plus là"), "{lost} : {}", said.text);
        assert!(!said.calls.contains("restore.sh"), "{lost} : {}", said.calls);
    }
    fs::write(server.root().join("state/previous"), &previous)?;

    let said = server.run(&["rollback"], "", &[("FAKE_RESTORE", "1")])?;
    assert_eq!(said.code, Some(0), "{}", said.text);
    assert!(said.text.contains("REVENU") && said.text.contains("sans rendre les données"), "{}", said.text);
    let back = format!("retour {} {OLD}", server.root().join(COPY).display());
    assert!(said.text.contains(&back) && !said.calls.contains("deploy.sh"), "{} {}", said.text, said.calls);
    assert_eq!(server.read("stack/compose.yaml")?, "ancien\n");
    let noted = server.read("state/previous")?;
    assert!(noted.starts_with(&format!("{NEW} stack.avant-")) && noted.ends_with(&format!(" {OLD} -\n")), "{noted}");
    assert_eq!(server.read("state/update-tried")?, "1.1.0\n");
    Ok(())
}

/// Au moindre doute, rien n'est touché.
#[test]
fn ac_p2_t54_rollback_stops_before_changing_anything() -> TestResult {
    let server = Server::new("doubt")?;
    let refused = |what: &str, answer: &str, env: &[(&str, &str)], expected: &str| -> TestResult {
        let said = server.run(&["rollback"], answer, env)?;
        assert_eq!(said.code, Some(1), "{what} : {}", said.text);
        assert!(said.text.contains(expected), "{what} : {}", said.text);
        assert!(!said.calls.contains("deploy.sh"), "{what} : {}", said.calls);
        assert_eq!(server.read("stack/compose.yaml")?, "neuf\n", "{what}");
        Ok(())
    };
    refused("sans oui", "non\n", &[], "rien n'a été changé")?;
    refused("sans réponse", "", &[], "rien n'a été changé")?;
    refused("disque plein", "oui\n", &[("FAKE_FREE", "1000")], "2 Gio")?;
    refused("image perdue", "oui\n", &[("FAKE_PULL", "1")], "non lisible")?;
    // Entre deux numéros, la liste ne peut rien garantir : dit avant la question.
    refused("version sans numéro", "non\n", &[("FAKE_NEW", "1.1.0+abc")], "rien ne garantit")?;
    let list = server.root().join("stack/VERSIONS.md");
    fs::write(
        &list,
        versions(&[("1.1.0", "possible."), ("1.0.5", "impossible, base changée."), ("1.0.0", "possible.")]),
    )?;
    refused("retour impossible en chemin", "oui\n", &[], "n'est plus là")?;
    fs::write(&list, "## 1.1.0 (1 janvier 2027)\n\n- **Sécurité** : non.\n")?;
    refused("ligne oubliée", "oui\n", &[], "ne dit pas si")?;
    fs::write(&list, versions(&[("1.0.0", "possible.")]))?;
    refused("version absente de la liste", "non\n", &[], "rien ne garantit")?;
    // Une image sans numéro est d'avant toutes les autres : ce que dit chaque version compte.
    fs::write(&list, versions(&[("1.1.0", "possible."), ("0.9.0", "impossible, aucune version avant.")]))?;
    refused("vers une image sans numéro", "oui\n", &[("FAKE_OLD", "")], "ne marche plus sur la base")?;
    fs::write(&list, versions(&[("1.1.0", "possible.")]))?;

    let hook = server.0.join("server/srv/extra-sites");
    fs::create_dir_all(&hook)?;
    script(&hook.join("reapply.sh"), "exit 1")?;
    refused("raccord en échec", "oui\n", &[], "ceux en service sont remis")?;
    fs::remove_dir_all(&hook)?;

    let previous = server.root().join("state/previous");
    for (what, text, expected) in [
        ("livrée à la main", format!("{OLD} {COPY} {OLD}\n"), "livrée à la main"),
        ("chemin détourné", format!("{OLD} ../../tmp/x {NEW}\n"), "aucune version d'avant"),
        ("fichiers perdus", format!("{OLD} stack.avant-20260101T000000Z {NEW}\n"), "absents"),
    ] {
        fs::write(&previous, text)?;
        refused(what, "oui\n", &[], expected)?;
    }
    fs::remove_file(&previous)?;
    refused("première version", "oui\n", &[], "aucune version d'avant")?;
    Ok(())
}

/// Livraison refusée : les fichiers de la version en service reviennent avec elle, et le retour reste possible.
#[test]
fn ac_p2_t54_rollback_failure_keeps_the_stack_in_service() -> TestResult {
    let server = Server::new("failure")?;
    let said = server.run(&["rollback"], "oui\n", &[("FAKE_DEPLOY_FAIL", "1")])?;
    assert!(
        said.code == Some(1) && said.text.contains("version 1.1.0 reste choisie") && !said.text.contains("REVENU"),
        "{}",
        said.text
    );
    assert_eq!(server.read("stack/compose.yaml")?, "neuf\n");
    assert_eq!(server.read("state/previous")?, format!("{OLD} {COPY} {NEW}\n"));
    assert!(said.calls.contains("waqf-compose up --detach --wait app caddy render"), "{}", said.calls);
    Ok(())
}

/// Connexion coupée en chemin (la sortie n'a plus de lecteur) : le retour va au bout, et ses fichiers vont avec son image.
#[test]
fn ac_p2_t54_rollback_survives_a_lost_connection() -> TestResult {
    let server = Server::new("coupure")?;
    let deploy = server.root().join(COPY).join("deploy.sh");
    script(
        &deploy,
        "touch \"$WAQF_STATE/reached\"; while [ -e \"$WAQF_STATE/wait\" ]; do sleep 0.05; done; echo bavard; echo \"$1\" > \"$WAQF_STATE/current-digest\"; echo déployé",
    )?;
    fs::write(server.root().join("state/wait"), "")?;
    let mut child = Command::new("bash")
        .arg(server.root().join("stack/waqf"))
        .arg("rollback")
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", server.0.join("bin").display()))
        .env("WAQF_PREFIX", server.0.join("server"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    child.stdin.take().ok_or("entrée")?.write_all(b"oui\n")?;
    while !server.root().join("state/reached").exists() {
        assert!(child.try_wait()?.is_none(), "arrêté avant la livraison");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    drop(child.stdout.take());
    fs::remove_file(server.root().join("state/wait"))?;
    let status = child.wait()?;
    assert!(status.success(), "{status} : {}", server.read("stack.log")?);
    assert_eq!(server.read("stack/compose.yaml")?, "ancien\n");
    assert_eq!(server.read("state/current-digest")?, format!("{OLD}\n"));
    assert!(server.read("stack.log")?.contains("REVENU"));
    Ok(())
}

/// Après une restauration, l'envoi reste coupé, l'état le rappelle, et seul un « oui » le rallume, pour ces boîtes-là.
#[test]
fn ac_p2_t54_resume_sends_again_only_when_asked() -> TestResult {
    let server = Server::new("resume")?;
    let said = server.run(&["resume"], "oui\n", &[])?;
    assert!(said.code == Some(1) && said.calls.is_empty(), "{}", said.text);
    fs::write(server.root().join("state/send-held"), "a@example.org\nc@example.org\nd@example.org\nb@example.org\n")?;
    let said = server.run(&["status"], "", &[])?;
    assert!(said.code == Some(1) && said.text.contains("sudo waqf resume"), "{}", said.text);
    let said = server.run(&["resume"], "non\n", &[])?;
    assert!(said.code == Some(1) && said.calls.is_empty(), "{}", said.calls);
    let said = server.run(&["resume"], "oui\n", &[])?;
    assert_eq!(said.code, Some(0), "{}", said.text);
    for address in ["a@example.org", "b@example.org"] {
        assert!(
            said.calls.contains(&format!("mailbox-send-mode --address {address} live /etc/waqf")),
            "{}",
            said.calls
        );
    }
    // Relancée après une coupure : une boîte déjà rallumée, ou retirée depuis, n'arrête pas les suivantes.
    assert_eq!(said.calls.matches("\nwaqf-compose run").count(), 2, "{}", said.calls);
    assert!(
        said.text.contains("c@example.org : déjà rallumée")
            && said.text.contains("d@example.org : cette boîte n'existe plus")
    );
    assert_eq!(server.read("state/send-held")?, "");
    // Machine d'exercice (P2-T7e) : dite par l'état, et rien n'y rallume l'envoi.
    fs::write(server.root().join("state/send-held"), "a@example.org\n")?;
    fs::write(server.root().join("state/exercise"), "")?;
    let said = server.run(&["resume"], "oui\n", &[])?;
    assert!(said.code == Some(1) && said.calls.is_empty() && said.text.contains("exercice"), "{}", said.text);
    assert!(server.run(&["status"], "", &[])?.text.contains("machine d'exercice"));
    Ok(())
}

/// Sauvegarde puis copie ailleurs ; une commande inconnue montre l'aide sans rien lancer.
#[test]
fn ac_p2_t54_backup_update_and_help() -> TestResult {
    let server = Server::new("other")?;
    let said = server.run(&["backup"], "", &[])?;
    assert_eq!(
        (said.code, said.calls.contains("backup.sh \n") && said.calls.contains("offsite.sh \n")),
        (Some(0), true)
    );
    let said = server.run(&["backup"], "", &[("FAKE_BACKUP", "1")])?;
    assert!(said.code == Some(1) && !said.calls.contains("offsite.sh"), "{}", said.calls);
    let said = server.run(&["update", "--check"], "", &[("FAKE_UPDATE", "10")])?;
    assert_eq!((said.code, said.calls.as_str()), (Some(10), "update.sh --check\n"));
    let said = server.run(&["restore", "--from", "/x"], "", &[])?;
    assert_eq!((said.code, said.calls.as_str()), (Some(7), "restore.sh --from /x\n"));
    for args in [&[][..], &["efface"], &["status", "x"]] {
        let said = server.run(args, "", &[])?;
        assert!(
            said.code == Some(1) && said.text.contains("sudo waqf rollback") && said.calls.is_empty(),
            "{}",
            said.text
        );
    }
    let setup = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/stack/setup-server.sh"))?;
    assert!(setup.lines().any(|l| l == "ln -sfn /srv/waqf/stack/waqf /usr/local/bin/waqf"), "commande pas posée");
    Ok(())
}

/// P2-T54g : l'adresse change partout à la fois, un propriétaire reçoit de quoi entrer, et rien ne bouge avant « oui ».
#[test]
fn ac_p2_t54_domain_changes_everywhere_or_nowhere() -> TestResult {
    const CONFIG: &str = "# réglages\npublic_origin = \"https://support.example.org\"\nlog_level = \"info\"\n";
    let site = |name: &str| -> Result<Server, Box<dyn Error>> {
        let server = Server::new(name)?;
        fs::write(server.root().join("stack/config.local.toml"), CONFIG)?;
        Ok(server)
    };
    let server = site("domaine")?;
    let env_before = server.read("stack/waqf.env")?;
    let answers = "chef@example.org\noui\n";
    let said = server.run(&["domain", "aide.example.net"], answers, &[])?;
    assert_eq!(said.code, Some(0), "{}", said.text);
    assert!(said.text.contains("clés d'accès") && said.text.contains("CHANGÉ : https://aide.example.net"));
    assert_eq!(server.read("stack/config.local.toml")?, CONFIG.replace("support.example.org", "aide.example.net"));
    assert_eq!(server.read("stack/waqf.env")?, env_before.replace("support.example.org", "aide.example.net"));
    let restarted = said.calls.find("waqf-compose up --detach --wait app caddy").ok_or("redémarrage")?;
    let link = "waqf-compose run --rm app agent-reset --email chef@example.org /etc/waqf/config.toml";
    assert!(restarted < said.calls.find(link).ok_or("lien")?, "{}", said.calls);

    // Connexion coupée après le changement : la même commande donne le lien, après avoir fini un passage coupé entre les deux fichiers.
    fs::write(server.root().join("stack/config.local.toml"), CONFIG)?;
    let said = server.run(&["domain", "aide.example.net"], answers, &[])?;
    assert_eq!(said.code, Some(0), "{}", said.text);
    assert!(said.text.contains("déjà l'adresse en service") && said.calls.contains(link), "{}", said.text);
    assert_eq!(server.read("stack/config.local.toml")?, CONFIG.replace("support.example.org", "aide.example.net"));
    let muet = [("FAKE_SILENT", "aide.example.net"), ("WAQF_DOMAIN_ATTEMPTS", "1")];
    let said = server.run(&["domain", "aide.example.net"], answers, &muet)?;
    assert!(said.code == Some(1) && !said.calls.contains("agent-reset"), "{}", said.text);

    // Le second fichier ne peut pas être préparé : le premier n'est pas remplacé.
    let server = site("domaine-plein")?;
    fs::create_dir(server.root().join("stack/config.local.toml.nouveau"))?;
    fs::create_dir(server.root().join("stack/config.local.toml.nouveau/config.local.toml"))?;
    let said = server.run(&["domain", "aide.example.net"], answers, &[("WAQF_DOMAIN_ATTEMPTS", "1")])?;
    assert!(said.code == Some(1) && said.text.contains("rien n'a été changé"), "{}", said.text);
    assert!(server.read("stack/waqf.env")?.contains("support.example.org"));

    // La nouvelle adresse ne répond pas : l'ancienne revient, et aucun accès n'est remis à zéro.
    let server = site("domaine-muet")?;
    let silent = [("FAKE_SILENT", "aide.example.net"), ("WAQF_DOMAIN_ATTEMPTS", "1")];
    let said = server.run(&["domain", "aide.example.net"], answers, &silent)?;
    assert!(said.code == Some(1) && said.text.contains("https://support.example.org est remise"), "{}", said.text);
    assert_eq!(server.read("stack/config.local.toml")?, CONFIG);
    assert_eq!(server.read("stack/waqf.env")?, env_before.replace("domaine-", "domaine-muet-"));
    assert!(
        !said.calls.contains("agent-reset") && said.calls.matches("\nwaqf-compose up --detach").count() == 2,
        "{}",
        said.calls
    );

    for (args, answers) in [
        (vec!["domain"], answers),
        (vec!["domain", "https://aide.example.net"], answers),
        (vec!["domain", "aide.example.net/&x"], answers),
        (vec!["domain", "inconnu.example.org"], answers),
        (vec!["domain", "aide.example.net"], "pas-une-adresse\noui\n"),
        (vec!["domain", "aide.example.net"], "chef@example.org\nnon\n"),
        (vec!["domain", "aide.example.net"], "autre@example.org\noui\n"),
    ] {
        let server = site("domaine-refus")?;
        let said = server.run(&args, answers, &[])?;
        assert_eq!(said.code, Some(1), "{args:?} : {}", said.text);
        assert_eq!(server.read("stack/config.local.toml")?, CONFIG, "{args:?}");
        assert!(!said.calls.contains("compose up"), "{args:?} : {}", said.calls);
    }
    Ok(())
}
