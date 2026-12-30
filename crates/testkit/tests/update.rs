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
    let entry = |n: &&str| {
        format!("## {n} (1 janvier 2027)\n\n- **Ce qui change** : nouveautés de {n}.\u{1b}[2J\u{9b}2J\u{202e}\n\n")
    };
    format!("# Versions\n\nMode d'emploi.\n\n{}", numbers.iter().map(entry).collect::<String>())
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
                "echo \"release.sh $* $(basename \"$(cd \"$(dirname \"$0\")/../..\" && pwd)\")\" >> '{log}'; exit \"${{FAKE_RELEASE:-0}}\""
            ),
        )?;
        let tar = Command::new("tar")
            .args(["-czf", "archive.tar.gz", &format!("Waqf-support-{COMMIT}")])
            .current_dir(this.0.join("web"))
            .status()?;
        assert!(tar.success());
        let state = this.0.join("server/srv/waqf/state");
        fs::write(this.0.join("server/srv/waqf/stack/waqf.env"), format!("WAQF_STATE={}\n", state.display()))?;
        fs::write(state.join("current-digest"), format!("{OLD}\n"))?;
        let top = listed.first().copied().unwrap_or_default();
        let web = this.0.join("web").display().to_string();
        let env = if label.is_empty() { String::new() } else { format!("echo WAQF_VERSION={label};") };
        for (tool, body) in [
            ("runuser", "[ \"$1 $2 $3\" = '-u deploy --' ] || exit 9; shift 3; exec \"$@\"".to_owned()),
            ("docker", format!("case \"$*\" in *'image inspect'*@{OLD}) echo PATH=/bin; {env} ;; *'.Image}}}}') printf '[\"WAQF_VERSION=%s\"]' \"${{FAKE_BUILT:-{top}}}\" ;; *imagetools*:{COMMIT}*) [ -z \"${{FAKE_NO_ACCESS:-}}\" ] || exit 1; echo {DIGEST} ;; *) exit 9 ;; esac")),
            ("cosign", "exit \"${FAKE_COSIGN:-0}\"".to_owned()),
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
