//! Mettre à jour en une commande (P2-T52a) : `deploy/stack/update.sh` sur un faux serveur (dossier jetable, `WAQF_PREFIX`),
//! avec de faux outils et une vraie archive. Sans réseau ni Docker.

use std::error::Error;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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

fn versions(numbers: &[&str]) -> String {
    listed(&numbers.iter().map(|n| (*n, PLAIN)).collect::<Vec<_>>())
}

/// Les trois lignes qu'une installation sans personne relit : rien à faire, retour possible, pas de faille.
const PLAIN: &str = "- **À faire avant** : rien.\n- **Retour arrière** : possible.\n- **Sécurité** : non.";

/// La liste, avec ces lignes pour chaque version.
fn listed(entries: &[(&str, &str)]) -> String {
    let entry = |(n, lines): &(&str, &str)| {
        format!(
            "## {n} (1 janvier 2027)\n\n- **Ce qui change** : nouveautés de {n}.\u{1b}[2J\u{9b}2J\u{202e}\n{lines}\n\n"
        )
    };
    format!("# Versions\n\nMode d'emploi.\n\n{}", entries.iter().map(entry).collect::<String>())
}

/// Ce que montre un passage.
struct Said {
    code: Option<i32>,
    text: String,
    calls: String,
}

/// `server/` : le faux serveur ; `web/` : ce que GitHub répond ; `bin/` : outils simulés ; `calls.log` : appels notés.
struct Server(PathBuf);

impl Server {
    /// Serveur où tourne une image qui porte `label` ; GitHub annonce `listed`, et l'archive contient `inside`.
    fn new(name: &str, label: &str, listed: &[&str], inside: &str) -> Result<Self, Box<dyn Error>> {
        let dir = std::env::temp_dir().join(format!("waqf-update-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let this = Self(dir);
        let root = format!("web/Waqf-support-{COMMIT}");
        for d in [
            "bin",
            "server/srv/waqf/stack",
            "server/srv/waqf/state",
            &format!("{root}/deploy/stack"),
            &format!("{root}/docs"),
        ] {
            fs::create_dir_all(this.0.join(d))?;
        }
        let log = this.0.join("calls.log").display().to_string();
        fs::write(this.0.join("web/VERSIONS.md"), versions(listed))?;
        fs::write(this.0.join(&root).join("docs/VERSIONS.md"), versions(&[inside]))?;
        script(
            &this.0.join(&root).join("deploy/stack/release.sh"),
            &format!(
                "echo \"release.sh $* $(basename \"$(cd \"$(dirname \"$0\")/../..\" && pwd)\")\" >> '{log}'; [ -n \"${{FAKE_REFUSED:-}}\" ] || mkdir -p \"$WAQF_PREFIX/srv/waqf/stack.avant-x$$\"; exit \"${{FAKE_RELEASE:-0}}\""
            ),
        )?;
        let tar = Command::new("tar")
            .args(["-czf", "archive.tar.gz", &format!("Waqf-support-{COMMIT}")])
            .current_dir(this.0.join("web"))
            .status()?;
        assert!(tar.success());
        // L'application : un mot par question.
        script(
            &this.0.join("server/srv/waqf/stack/waqf-compose"),
            &format!(
                "echo \"compose $*\" >> '{log}'; case \"$*\" in
                'run --rm --no-deps -T app update-due /etc/waqf/config.toml') echo \"${{FAKE_DUE-now}}\" ;;
                *' update-seen '*' by-hand /etc/waqf/config.toml') echo \"${{FAKE_BY_HAND-wait}}\" ;;
                *' update-seen none /etc/waqf/config.toml') echo wait ;;
                *' update-seen '*' alone /etc/waqf/config.toml') echo \"${{FAKE_SEEN-install}}\" ;;
                *) exit 9 ;; esac"
            ),
        )?;
        let state = this.0.join("server/srv/waqf/state");
        fs::write(this.0.join("server/srv/waqf/stack/waqf.env"), format!("WAQF_STATE={}\n", state.display()))?;
        fs::write(state.join("current-digest"), format!("{OLD}\n"))?;
        let top = listed.first().copied().unwrap_or_default();
        let web = this.0.join("web").display().to_string();
        let env = if label.is_empty() { String::new() } else { format!("echo WAQF_VERSION={label};") };
        for (tool, body) in [
            ("runuser", "[ \"$1 $2 $3\" = '-u deploy --' ] || exit 9; shift 3; exec \"$@\"".to_owned()),
            ("docker", format!("case \"$*\" in *'image inspect'*@{OLD}) echo PATH=/bin; {env} ;; *'.Image}}}}') printf '[\"WAQF_VERSION=%s\"]' \"${{FAKE_BUILT:-{top}}}\" ;; *imagetools*:{COMMIT}*) [ -z \"${{FAKE_NO_ACCESS:-}}\" ] || exit 1; echo {DIGEST} ;; *) exit 9 ;; esac")),
            ("cosign", "[ -z \"${FAKE_RACE:-}\" ] || echo autre > \"$WAQF_STATE/current-digest\"; exit \"${FAKE_COSIGN:-0}\"".to_owned()),
            (
                "curl",
                format!(
                    "out=''; for a; do [ \"$p\" != --output ] || out=$a; p=$a; done; url=$p
                    case \"$url\" in
                    https://raw.githubusercontent.com/salam-islam/waqf-support/main/docs/VERSIONS.md) [ -z \"${{FAKE_OFFLINE:-}}\" ] || exit 6; cp '{web}/VERSIONS.md' \"$out\" ;;
                    https://api.github.com/repos/salam-islam/waqf-support/commits/tags%2Fv*) case \" ${{FAKE_UNPUBLISHED:-}} \" in *\" ${{url##*%2Fv}} \"*) printf 422; exit ;; esac; printf %s {COMMIT} > \"$out\"; printf %s \"${{FAKE_STATUS:-200}}\" ;;
                    https://codeload.github.com/salam-islam/waqf-support/tar.gz/{COMMIT}) cp '{web}/archive.tar.gz' \"$out\" ;;
                    *) exit 9 ;; esac"
                ),
            ),
        ] {
            script(&this.0.join("bin").join(tool), &format!("echo \"{tool} $*\" >> '{log}'\n{body}"))?;
        }
        Ok(this)
    }

    fn run(&self, args: &[&str], answer: &str, env: &[(&str, &str)]) -> Result<Said, Box<dyn Error>> {
        let _ = fs::remove_file(self.0.join("calls.log"));
        let mut child = Command::new("bash")
            .arg(repo().join("deploy/stack/update.sh"))
            .args(args)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.join("bin").display()))
            .env("WAQF_PREFIX", self.0.join("server"))
            .env("TMPDIR", &self.0)
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        // Un passage qui ne demande rien ferme son entrée avant la réponse.
        let _ = child.stdin.take().ok_or("entrée")?.write_all(answer.as_bytes());
        let out = child.wait_with_output()?;
        let left = fs::read_dir(&self.0)?
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with("tmp."))
            .count();
        assert_eq!(left, 0, "dossier temporaire laissé");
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

/// Une version de retard ou plusieurs : tout ce qui les sépare est montré, puis release.sh reçoit l'image de ce commit.
#[test]
fn ac_p2_t52_update_shows_then_installs_the_latest() -> TestResult {
    let server = Server::new("ok", "0.9.0", &["0.11.0", "0.10.0", "0.9.0", "0.8.0"], "0.11.0")?;
    let said = server.run(&[], "oui\n", &[])?;
    assert_eq!(said.code, Some(0), "{}", said.text);
    assert!(said.text.contains("En service : 0.9.0\nNouvelle version : 0.11.0"), "{}", said.text);
    for (number, shown) in [("0.11.0", true), ("0.10.0", true), ("0.9.0", false), ("0.8.0", false)] {
        assert_eq!(said.text.contains(&format!("nouveautés de {number}.")), shown, "{number} : {}", said.text);
    }
    assert!(!said.text.contains(['\u{1b}', '\u{9b}', '\u{202e}']), "aucune commande de terminal venue de la liste");
    // Signature exigée pour ce commit, par le compte deploy, avant de télécharger la nouvelle version.
    let signed = format!("cosign verify ghcr.io/salam-islam/waqf-support@{DIGEST} ");
    let verified = said.calls.find(&signed).ok_or("signature pas vérifiée")?;
    assert!(said.calls.contains(&format!("--certificate-github-workflow-sha {COMMIT}\n")), "{}", said.calls);
    assert!(verified < said.calls.find("codeload").ok_or("archive")?, "{}", said.calls);
    assert!(said.calls.ends_with(&format!("release.sh {DIGEST} Waqf-support-{COMMIT}\n")), "{}", said.calls);
    // Le résultat de release.sh est rendu tel quel : 2, livré mais un contrôle a échoué.
    assert_eq!(server.run(&[], "oui\n", &[("FAKE_RELEASE", "2")])?.code, Some(2));
    Ok(())
}

/// Sans « oui », ou avec `--check`, rien n'est téléchargé ni lancé.
#[test]
fn ac_p2_t52_update_changes_nothing_without_yes() -> TestResult {
    let server = Server::new("non", "0.9.0", &["0.10.0", "0.9.0"], "0.10.0")?;
    for (args, answer, code) in [(&[][..], "non\n", 1), (&[], "", 1), (&["--check"], "oui\n", 10)] {
        let said = server.run(args, answer, &[])?;
        assert_eq!(said.code, Some(code), "{}", said.text);
        assert!(said.text.contains("nouveautés de 0.10.0."), "{}", said.text);
        assert!(!said.calls.contains("release.sh") && !said.calls.contains("codeload"), "{}", said.calls);
    }
    assert_eq!(server.run(&["--force"], "oui\n", &[])?.code, Some(1), "option inconnue");
    Ok(())
}

/// Jamais en arrière, jamais la même version ; une image d'essai ou sans numéro prend la version suivante.
#[test]
fn ac_p2_t52_update_only_goes_forward() -> TestResult {
    for (name, label, listed, code) in [
        ("egale", "0.10.0", &["0.10.0", "0.9.0"][..], 0),
        ("avance", "0.11.0", &["0.10.0"], 0),
        ("dix", "0.10.0", &["0.9.0"], 0),
        ("essai", "0.10.0+0123456789ab", &["0.10.0"], 0),
        ("aucune", "0.10.0", &[], 1),
        ("essai-suite", "0.10.0+0123456789ab", &["0.11.0", "0.10.0"], 10),
        ("sans-numero", "", &["0.10.0"], 10),
        ("illisible", "abc", &["0.10.0"], 1),
    ] {
        let said = Server::new(name, label, listed, "x")?.run(&["--check"], "", &[])?;
        assert_eq!(said.code, Some(code), "{name} : {}", said.text);
        assert_eq!(said.text.contains("À jour"), code == 0, "{name} : {}", said.text);
    }
    Ok(())
}

/// Version écrite mais pas encore publiée : la précédente, si elle est plus récente que celle en service.
#[test]
fn ac_p2_t52_update_waits_for_the_publication() -> TestResult {
    let server = Server::new("attente", "0.9.0", &["0.11.0", "0.10.0", "0.9.0"], "0.10.0")?;
    let said = server.run(&["--check"], "", &[("FAKE_UNPUBLISHED", "0.11.0")])?;
    assert_eq!(said.code, Some(10), "{}", said.text);
    assert!(
        said.text.contains("Nouvelle version : 0.10.0") && !said.text.contains("nouveautés de 0.11.0"),
        "{}",
        said.text
    );
    let said = server.run(&["--check"], "", &[("FAKE_UNPUBLISHED", "0.11.0 0.10.0")])?;
    assert_eq!(said.code, Some(0), "{}", said.text);
    Ok(())
}

/// Au premier doute, arrêt avant release.sh, avec une raison lisible.
#[test]
fn ac_p2_t52_update_stops_on_doubt() -> TestResult {
    for (name, inside, env, reason) in [
        ("reseau", "0.10.0", ("FAKE_OFFLINE", "1"), "liste des versions illisible"),
        ("limite", "0.10.0", ("FAKE_STATUS", "403"), "GitHub répond 403"),
        ("acces", "0.10.0", ("FAKE_NO_ACCESS", "1"), "Accès à l'image"),
        ("signature", "0.10.0", ("FAKE_COSIGN", "1"), "image non signée"),
        ("autre-image", "0.10.0", ("FAKE_BUILT", "0.10.0+0123456789ab"), "l'image n'est pas la version 0.10.0"),
        // L'étiquette mène à un commit qui n'est pas cette version.
        ("etiquette", "0.9.5", ("X", ""), "n'est pas la version 0.10.0"),
    ] {
        let said = Server::new(name, "0.9.0", &["0.10.0"], inside)?.run(&[], "oui\n", &[env])?;
        assert_eq!(said.code, Some(1), "{name} : {}", said.text);
        assert!(said.text.contains(reason), "{name} : {}", said.text);
        assert!(!said.calls.contains("release.sh"), "{name} : {}", said.calls);
    }
    Ok(())
}

/// Les questions posées à l'application, sans leur enrobage.
fn asked(said: &Said) -> Vec<&str> {
    said.calls
        .lines()
        .filter_map(|line| {
            line.strip_prefix("compose run --rm --no-deps -T app ")?.strip_suffix(" /etc/waqf/config.toml")
        })
        .collect()
}

impl Server {
    /// Récrit la liste de `main` et celle de l'archive.
    fn list(&self, main: &str, inside: &str) -> TestResult {
        fs::write(self.0.join("web/VERSIONS.md"), main)?;
        let root = format!("Waqf-support-{COMMIT}");
        fs::write(self.0.join("web").join(&root).join("docs/VERSIONS.md"), inside)?;
        let tar =
            Command::new("tar").args(["-czf", "archive.tar.gz", &root]).current_dir(self.0.join("web")).status()?;
        assert!(tar.success());
        Ok(())
    }
}

/// P2-T52b : en automatique, l'application décide ; aucune question, et la même signature exigée.
#[test]
fn ac_p2_t52_auto_installs_only_when_told() -> TestResult {
    let server = Server::new("auto", "0.9.0", &["0.10.0", "0.9.0"], "0.10.0")?;
    let said = server.run(&["--auto"], "", &[])?;
    assert_eq!(said.code, Some(0), "{}", said.text);
    assert_eq!(asked(&said), ["update-due", "update-seen 0.10.0 ordinary alone"]);
    assert!(said.calls.find("cosign").ok_or("signature")? < said.calls.find("codeload").ok_or("archive")?);
    assert!(said.calls.ends_with(&format!("release.sh {DIGEST} Waqf-support-{COMMIT}\n")), "{}", said.calls);
    for (env, questions, code) in [
        (("FAKE_DUE", "later"), &["update-due"][..], 0),
        // Une réponse vide ou inconnue n'est jamais une permission.
        (("FAKE_DUE", ""), &["update-due"], 1),
        (("FAKE_SEEN", "wait"), &["update-due", "update-seen 0.10.0 ordinary alone"], 0),
        (("FAKE_SEEN", ""), &["update-due", "update-seen 0.10.0 ordinary alone"], 0),
    ] {
        fs::remove_file(server.0.join("server/srv/waqf/state/update-tried"))
            .or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) })?;
        let said = server.run(&["--auto"], "oui\n", &[env])?;
        assert_eq!((said.code, asked(&said)), (Some(code), questions.to_vec()), "{env:?} : {}", said.text);
        assert!(!said.calls.contains("release.sh") && !said.calls.contains("codeload"), "{env:?} : {}", said.calls);
    }
    let said = Server::new("auto-jour", "0.10.0", &["0.10.0"], "x")?.run(&["--auto"], "", &[])?;
    assert_eq!((said.code, asked(&said)), (Some(0), vec!["update-due", "update-seen none"]), "{}", said.text);
    Ok(())
}

/// Tout ce qui sépare les deux versions compte : une faille corrigée, un geste, un retour impossible, une ligne douteuse.
#[test]
fn ac_p2_t52_auto_reads_every_version_between() -> TestResult {
    let server = Server::new("auto-lignes", "0.9.0", &["0.11.0"], "0.11.0")?;
    for (between, expected) in [
        (PLAIN.to_owned(), "ordinary alone"),
        (PLAIN.replace("rien.", "Rien"), "ordinary alone"),
        (PLAIN.replace("non.", "oui, une faille."), "security alone"),
        (PLAIN.replace("rien.", "relancer setup-server.sh."), "ordinary by-hand"),
        (PLAIN.replace("rien.", "rien, sauf un ancien serveur."), "ordinary by-hand"),
        (PLAIN.replace("possible", "impossible").replace("non.", "oui."), "security by-hand"),
        (PLAIN.replace("- **Sécurité** : non.", ""), "ordinary by-hand"),
        (PLAIN.replace("non.", "peut-être."), "ordinary by-hand"),
        (format!("{PLAIN}\n- **À faire avant** : une copie."), "ordinary by-hand"),
        (PLAIN.replace("rien.", "rien.\n  sauf relancer setup-server.sh."), "ordinary by-hand"),
        (format!("- **Ce qui change** : ceci,\n  et cela.\n{PLAIN}"), "ordinary alone"),
        (String::new(), "ordinary by-hand"),
    ] {
        // La version en service demandait un geste : il est déjà fait.
        let list = listed(&[("0.11.0", PLAIN), ("0.10.0", &between), ("0.9.0", "- **À faire avant** : tout.")]);
        server.list(&list, &list)?;
        let said = server.run(&["--auto"], "", &[("FAKE_SEEN", "wait")])?;
        assert_eq!(said.code, Some(0), "{}", said.text);
        assert_eq!(asked(&said), ["update-due", &format!("update-seen 0.11.0 {expected}")], "{between}");
    }
    Ok(())
}

/// La liste de `main` n'est pas signée : si l'archive signée dit autre chose, rien ne s'installe.
#[test]
fn ac_p2_t52_auto_trusts_only_the_signed_lines() -> TestResult {
    let server = Server::new("auto-signe", "0.9.0", &["0.10.0"], "0.10.0")?;
    for signed in [PLAIN.replace("rien.", "une copie."), PLAIN.replace("non.", "oui.")] {
        server.list(&listed(&[("0.10.0", PLAIN)]), &listed(&[("0.10.0", &signed)]))?;
        let said = server.run(&["--auto"], "", &[])?;
        assert_eq!(said.code, Some(1), "{}", said.text);
        assert!(said.text.contains("ne dit pas la même chose") && !said.calls.contains("release.sh"), "{}", said.text);
    }
    Ok(())
}

/// Un échec se dit aux propriétaires, et l'application n'est pas arrêtée chaque nuit pour la même version.
#[test]
fn ac_p2_t52_auto_failure_told_and_not_repeated() -> TestResult {
    let (alone, by_hand) = ("update-seen 0.10.0 ordinary alone", "update-seen 0.10.0 ordinary by-hand");
    // Avant release.sh : dit, puis essayé à nouveau le lendemain.
    let server = Server::new("auto-echec", "0.9.0", &["0.10.0"], "0.10.0")?;
    let said = server.run(&["--auto"], "", &[("FAKE_COSIGN", "1")])?;
    assert_eq!((said.code, asked(&said)), (Some(1), vec!["update-due", alone, by_hand]), "{}", said.text);
    let said = server.run(&["--auto"], "", &[("FAKE_RELEASE", "1")])?;
    assert_eq!((said.code, asked(&said)), (Some(1), vec!["update-due", alone, by_hand]), "{}", said.text);
    let said = server.run(&["--auto"], "", &[])?;
    assert_eq!((said.code, asked(&said)), (Some(0), vec!["update-due", by_hand]), "{}", said.text);
    assert!(!said.calls.contains("release.sh"), "{}", said.calls);
    // Même si l'application le demande.
    let said = server.run(&["--auto"], "", &[("FAKE_BY_HAND", "install")])?;
    assert_eq!(said.code, Some(1), "{}", said.text);
    assert!(!said.calls.contains("codeload"), "{}", said.calls);
    // À la main, la même version s'installe toujours.
    assert_eq!(server.run(&[], "oui\n", &[])?.code, Some(0));
    // Refusée par les contrôles de release.sh, sans rien toucher : essayée à nouveau.
    let server = Server::new("auto-refus", "0.9.0", &["0.10.0"], "0.10.0")?;
    let said = server.run(&["--auto"], "", &[("FAKE_RELEASE", "1"), ("FAKE_REFUSED", "1")])?;
    assert_eq!((said.code, asked(&said)), (Some(1), vec!["update-due", alone, by_hand]), "{}", said.text);
    let said = server.run(&["--auto"], "", &[])?;
    assert_eq!((said.code, asked(&said)), (Some(0), vec!["update-due", alone]), "{}", said.text);
    // Installée, puis retirée par un retour arrière : jamais remise seule. De même après une installation à la main.
    assert_eq!(asked(&server.run(&["--auto"], "", &[])?), ["update-due", by_hand]);
    let server = Server::new("auto-retour", "0.9.0", &["0.10.0"], "0.10.0")?;
    assert_eq!(server.run(&[], "oui\n", &[])?.code, Some(0));
    assert_eq!(asked(&server.run(&["--auto"], "", &[])?), ["update-due", by_hand]);
    // Une livraison à la main finit pendant la vérification.
    let server = Server::new("auto-course", "0.9.0", &["0.10.0"], "0.10.0")?;
    let said = server.run(&["--auto"], "", &[("FAKE_RACE", "1")])?;
    assert!(said.text.contains("vient d'être livrée") && !said.calls.contains("release.sh"), "{}", said.text);
    // Livrée, un contrôle en échec : elle est en service, rien n'est dit « pas installé ».
    let server = Server::new("auto-controle", "0.9.0", &["0.10.0"], "0.10.0")?;
    let said = server.run(&["--auto"], "", &[("FAKE_RELEASE", "2")])?;
    assert_eq!((said.code, asked(&said)), (Some(2), vec!["update-due", alone]), "{}", said.text);
    Ok(())
}

/// La minuterie passe chaque heure, sur la copie de root posée par setup-server.sh.
#[test]
fn ac_p2_t52_timer_runs_the_root_copy() -> TestResult {
    let read = |name: &str| fs::read_to_string(repo().join("deploy/stack").join(name));
    let (service, timer, setup) = (read("waqf-update.service")?, read("waqf-update.timer")?, read("setup-server.sh")?);
    for line in ["Type=oneshot", "ExecStart=/usr/local/sbin/waqf-update.sh --auto", "TimeoutStartSec=6h"] {
        assert!(service.lines().any(|l| l == line), "{line}");
    }
    for line in ["OnCalendar=*-*-* *:25:00", "RandomizedDelaySec=30min", "FixedRandomDelay=true"] {
        assert!(timer.lines().any(|l| l == line), "{line}");
    }
    assert!(setup.contains("install -m 755 -o root -g root \"$here/update.sh\" /usr/local/sbin/waqf-update.sh"));
    assert!(setup.contains("systemctl enable --now waqf-update.timer"));
    Ok(())
}

/// P2-T54e : les versions suivies sont celles du dépôt noté par root à l'installation, jamais les nôtres.
#[test]
fn ac_p2_t54_update_follows_the_noted_copy() -> TestResult {
    let server = Server::new("copie", "0.9.0", &["0.10.0"], "0.10.0")?;
    fs::create_dir_all(server.0.join("server/etc/waqf"))?;
    fs::write(server.0.join("server/etc/waqf/source"), "Autre-Asso/Support\n")?;
    let said = server.run(&["--check"], "", &[])?;
    assert_eq!(said.code, Some(1), "ce faux GitHub ne connaît que notre dépôt : {}", said.text);
    assert!(said.calls.contains("https://raw.githubusercontent.com/autre-asso/support/main/docs/VERSIONS.md"));
    assert!(!said.calls.contains("salam-islam"), "{}", said.calls);
    Ok(())
}
