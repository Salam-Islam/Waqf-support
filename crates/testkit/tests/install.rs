//! Installation chez une organisation en une commande (P2-T50b) : `deploy/install.sh` sur un faux serveur (dossier
//! jetable, `WAQF_PREFIX`), outils du système simulés. Sans réseau, ni Docker, ni droits d'administration.

use std::error::Error;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

type TestResult = Result<(), Box<dyn Error>>;

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const DIGEST: &str = "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
const ANSWERS: &str = "support.example.org\nresponsable@example.org\noui\n";

fn script(path: &Path, body: &str) -> TestResult {
    fs::write(path, format!("#!/usr/bin/env bash\n{body}\n"))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn text(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

/// `server/` : le faux serveur ; `Waqf-support-<commit>/` : l'archive ; `bin/` : outils simulés ; `calls.log` : appels.
struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> Result<Self, Box<dyn Error>> {
        let dir = std::env::temp_dir().join(format!("waqf-install-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let this = Self(dir);
        let archive = this.archive();
        for d in ["bin", "server/etc", "server/proc", "server/home/admin/.ssh", "server/srv"] {
            fs::create_dir_all(this.0.join(d))?;
        }
        fs::create_dir_all(archive.join("stack/initdb"))?;
        let real = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/install.sh");
        fs::copy(real, archive.join("install.sh"))?;
        fs::write(archive.join("stack/initdb/10-waqf.sql"), "neuf\n")?;
        // Les noms du vrai fichier : une constante du script qui en porterait un ferait échouer la lecture.
        let release = "PRETTY_NAME=\"Debian GNU/Linux 13 (trixie)\"\nNAME=\"Debian GNU/Linux\"\nVERSION_ID=\"13\"\nVERSION=\"13 (trixie)\"\nVERSION_CODENAME=trixie\nID=debian\nHOME_URL=\"https://www.debian.org/\"\n";
        fs::write(this.0.join("server/etc/os-release"), release)?;
        fs::write(this.0.join("server/proc/meminfo"), "MemTotal:        4000000 kB\n")?;
        fs::write(this.0.join("server/home/admin/.ssh/authorized_keys"), "cle fictive\n")?;
        let log = this.0.join("calls.log");
        let log = log.display();
        script(
            &archive.join("stack/setup-server.sh"),
            &format!(
                "echo \"setup admin=$WAQF_ADMIN_USER\" >> '{log}'; mkdir -p \"$WAQF_PREFIX/srv/waqf/stack\" \"$WAQF_PREFIX/srv/waqf/state\""
            ),
        )?;
        script(
            &archive.join("stack/first-deploy.sh"),
            &format!(
                "echo \"first-deploy $* domain=$WAQF_DOMAIN\" >> '{log}'; [ -z \"${{FAKE_DEPLOY_FAIL:-}}\" ] || exit 1; echo \"$1\" > \"$WAQF_PREFIX/srv/waqf/state/current-digest\""
            ),
        )?;
        script(
            &archive.join("stack/waqf-compose"),
            &format!("echo \"compose $*\" >> '{log}'; echo https://support.example.org/invitation/lien-fictif"),
        )?;
        let tools = [
            ("runuser", "[ \"$1 $2 $3 $PWD\" = '-u deploy -- /' ] || exit 9; shift 3; exec \"$@\""),
            ("uname", "echo \"${FAKE_ARCH:-x86_64}\""),
            ("df", "echo Avail; echo \"${FAKE_FREE:-99999999}\""),
            ("sshd", "printf 'port %s\\n' ${FAKE_SSH_PORTS:-22}"),
            ("ss", "case \"$*\" in *\":${FAKE_BUSY:-aucun}\") echo LISTEN;; esac"),
            ("ip", "echo '2: eth0 inet 192.0.2.10/24 scope global eth0'"),
            (
                "getent",
                "case \"$1\" in passwd) echo \"$2:x:1000:1000::/home/$2:/bin/bash\";; ahosts) [ -n \"${FAKE_NO_DNS:-}\" ] && exit 2; echo \"${FAKE_DNS:-192.0.2.10} STREAM\";; esac",
            ),
            ("ssh-keygen", "[ -s \"$2\" ] && [ -z \"${FAKE_BAD_KEY:-}\" ]"),
            ("cosign", "case \"$*\" in *\"${FAKE_UNSIGNED:-aucune}\"*) exit 1;; esac"),
            (
                "docker",
                "case \"$1\" in ps) printf '%s' \"${FAKE_CADDY:-}\";; compose) [ -z \"${FAKE_NO_COMPOSE:-}\" ];; buildx) [ \"$2\" != version ] || exit ${FAKE_NO_BUILDX:-0}; [ -z \"${FAKE_NO_IMAGE:-}\" ] || exit 1; echo \"${FAKE_DIGEST:-DIGEST}\";; esac",
            ),
        ];
        for (tool, body) in tools {
            let body = body.replace("DIGEST}", &format!("{DIGEST}}}"));
            script(&this.0.join("bin").join(tool), &format!("echo \"{tool} $*\" >> '{log}'\n{body}"))?;
        }
        Ok(this)
    }

    fn archive(&self) -> PathBuf {
        self.0.join(format!("Waqf-support-{COMMIT}/deploy"))
    }

    fn target(&self) -> PathBuf {
        self.0.join("server/srv/waqf/stack")
    }

    fn run(&self, args: &[&str], stdin: &str, env: &[(&str, &str)]) -> Result<Output, Box<dyn Error>> {
        self.run_at(&self.archive(), args, stdin, env)
    }

    fn run_at(&self, at: &Path, args: &[&str], stdin: &str, env: &[(&str, &str)]) -> Result<Output, Box<dyn Error>> {
        let mut child = Command::new("bash")
            .arg(at.join("install.sh"))
            .args(args)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.join("bin").display()))
            .env("WAQF_PREFIX", self.0.join("server"))
            .env("SUDO_USER", "admin")
            .env("WAQF_SOURCE", "Salam-Islam/Waqf-support")
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        // Un refus avant la dernière question ferme l'entrée : l'écriture peut alors échouer, sans conséquence.
        if let Some(mut input) = child.stdin.take() {
            let _ = input.write_all(stdin.as_bytes());
        }
        Ok(child.wait_with_output()?)
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.0.join("calls.log")).unwrap_or_default()
    }

    fn untouched(&self) -> bool {
        !self.0.join("server/srv/waqf").exists() && !self.calls().contains("setup ")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn ac_p2_t50_install_runs_every_step_in_order() -> TestResult {
    let sandbox = Sandbox::new("ok")?;
    let out = sandbox.run(&[], ANSWERS, &[])?;
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains(&format!("INSTALLÉ : https://support.example.org (version {COMMIT})")), "{said}");
    assert!(said.contains("invitation/lien-fictif") && !said.contains("attention"), "{said}");
    let calls = sandbox.calls();
    let mut from = 0;
    // La signature est liée au commit des fichiers, et vérifiée avant que l'application ne démarre.
    for step in [
        "setup admin=admin".to_owned(),
        format!("docker buildx imagetools inspect ghcr.io/salam-islam/waqf-support:{COMMIT}"),
        format!("cosign verify ghcr.io/salam-islam/waqf-support@{DIGEST}"),
        format!("--certificate-github-workflow-sha {COMMIT}"),
        format!("first-deploy {DIGEST} domain=support.example.org"),
        "compose run --rm app bootstrap-admin --email responsable@example.org /etc/waqf/config.toml".to_owned(),
    ] {
        from += calls[from..].find(&step).ok_or_else(|| format!("{step} absent ou en désordre : {calls}"))?;
    }
    for (file, mode) in [("initdb/10-waqf.sql", 0o644), ("waqf-compose", 0o755)] {
        assert_eq!(fs::metadata(sandbox.target().join(file))?.permissions().mode() & 0o777, mode, "{file}");
    }
    Ok(())
}

#[test]
fn ac_p2_t50_install_writes_nothing_before_yes() -> TestResult {
    let sandbox = Sandbox::new("non")?;
    let out = sandbox.run(&[], "support.example.org\nresponsable@example.org\nnon\n", &[])?;
    assert!(!out.status.success() && text(&out).contains("rien n'a été changé"), "{}", text(&out));
    assert!(sandbox.untouched(), "{}", sandbox.calls());
    // Réponses données d'avance et contrôles seuls : aucune question, aucune écriture.
    let env = [("WAQF_DOMAIN", "support.example.org"), ("WAQF_OWNER_EMAIL", "responsable@example.org")];
    let out = sandbox.run(&["--check"], "", &env)?;
    assert!(out.status.success() && text(&out).contains("machine prête"), "{}", text(&out));
    assert!(sandbox.untouched(), "{}", sandbox.calls());
    Ok(())
}

#[test]
fn ac_p2_t50_install_refuses_an_unfit_machine() -> TestResult {
    for (env, said) in [
        (("FAKE_ARCH", "aarch64"), "x86-64"),
        (("FAKE_FREE", "1000000"), "15 Gio"),
        (("FAKE_SSH_PORTS", "2222"), "port 22"),
        (("FAKE_SSH_PORTS", "22 2222"), "port 22"),
        (("FAKE_BUSY", "443"), "port 443"),
        (("FAKE_NO_DNS", "1"), "DNS"),
        (("SUDO_USER", "root"), "compte personnel"),
        (("SUDO_USER", "deploy"), "compte personnel"),
        (("SUDO_USER", "sanscle"), "clé SSH"),
        (("FAKE_BAD_KEY", "1"), "clé SSH"),
        (("FAKE_NO_COMPOSE", "1"), "buildx"),
        (("FAKE_NO_BUILDX", "1"), "buildx"),
    ] {
        let sandbox = Sandbox::new("inapte")?;
        let out = sandbox.run(&[], ANSWERS, &[env])?;
        let shown = text(&out);
        assert!(!out.status.success() && shown.contains(said), "{env:?} : {shown}");
        assert!(shown.contains("1 point(s) à corriger") && sandbox.untouched(), "{env:?} : {shown}");
    }
    for (file, content, said) in [
        ("etc/os-release", "ID=ubuntu\nVERSION_ID=\"22.04\"\n", "Debian 13"),
        ("proc/meminfo", "MemTotal: 2000000 kB\n", "4 Go"),
    ] {
        let sandbox = Sandbox::new("inapte")?;
        fs::write(sandbox.0.join("server").join(file), content)?;
        let out = sandbox.run(&[], ANSWERS, &[])?;
        assert!(!out.status.success() && text(&out).contains(said) && sandbox.untouched(), "{}", text(&out));
    }
    // Tous les points d'un coup, pas un par essai.
    let sandbox = Sandbox::new("inapte")?;
    let out = sandbox.run(&[], ANSWERS, &[("FAKE_BUSY", "80"), ("FAKE_NO_DNS", "1")])?;
    assert!(text(&out).contains("2 point(s) à corriger"), "{}", text(&out));
    Ok(())
}

#[test]
fn ac_p2_t50_install_warns_when_domain_points_elsewhere() -> TestResult {
    let sandbox = Sandbox::new("dns")?;
    let out = sandbox.run(&["--check"], ANSWERS, &[("FAKE_DNS", "198.51.100.7")])?;
    assert!(
        out.status.success()
            && text(&out).contains("attention : support.example.org mène à 198.51.100.7 qui n'est pas")
    );
    // Une seule bonne adresse sur deux (ancienne IPv6 oubliée) : le certificat peut échouer, c'est dit aussi.
    let both = "192.0.2.10 STREAM\n2001:db8::7";
    let out = sandbox.run(&["--check"], ANSWERS, &[("FAKE_DNS", both)])?;
    assert!(text(&out).contains("mène à 2001:db8::7 qui n'est pas"), "{}", text(&out));
    Ok(())
}

#[test]
fn ac_p2_t50_install_refuses_bad_answers() -> TestResult {
    for answers in [
        "https://support.example.org\na@example.org\noui\n",
        "support\na@example.org\noui\n",
        "Support.example.org\na@example.org\noui\n",
        "support.example.org\npas-une-adresse\noui\n",
        "support.example.org\na@example.org --autre\noui\n",
        "",
    ] {
        let sandbox = Sandbox::new("reponses")?;
        let out = sandbox.run(&[], answers, &[])?;
        assert!(!out.status.success() && sandbox.untouched(), "{answers:?} : {}", text(&out));
    }
    Ok(())
}

#[test]
fn ac_p2_t50_install_starts_only_the_signed_image_of_these_files() -> TestResult {
    for (env, said) in [
        (("FAKE_NO_IMAGE", "1"), "docker login ghcr.io"),
        (("FAKE_DIGEST", "latest"), "réponse inattendue"),
        (("FAKE_UNSIGNED", COMMIT), "non signée"),
    ] {
        let sandbox = Sandbox::new("image")?;
        let out = sandbox.run(&[], ANSWERS, &[env])?;
        assert!(!out.status.success() && text(&out).contains(said), "{env:?} : {}", text(&out));
        assert!(!sandbox.calls().contains("first-deploy"), "{env:?} : {}", sandbox.calls());
    }
    // Dossier sans commit complet : la version ne peut pas être prouvée.
    let sandbox = Sandbox::new("image")?;
    let other = sandbox.0.join("Waqf-support-main/deploy");
    fs::create_dir_all(&other)?;
    fs::copy(sandbox.archive().join("install.sh"), other.join("install.sh"))?;
    let out = sandbox.run_at(&other, &[], ANSWERS, &[])?;
    assert!(!out.status.success() && text(&out).contains("version inconnue") && sandbox.untouched(), "{}", text(&out));
    Ok(())
}

#[test]
fn ac_p2_t50_install_from_a_clone_needs_clean_files() -> TestResult {
    let sandbox = Sandbox::new("clone")?;
    let clone = sandbox.0.join("clone");
    fs::create_dir_all(&clone)?;
    let copy = Command::new("cp").arg("-a").arg(sandbox.archive()).arg(&clone).status()?;
    assert!(copy.success());
    let git = |args: &[&str]| -> Result<String, Box<dyn Error>> {
        let base = ["-c", "user.name=t", "-c", "user.email=t@example.org", "-c", "commit.gpgsign=false"];
        let out = Command::new("git").args(base).args(args).current_dir(&clone).output()?;
        assert!(out.status.success(), "{}", text(&out));
        Ok(String::from_utf8(out.stdout)?.trim().to_owned())
    };
    git(&["init", "-q"])?;
    git(&["add", "."])?;
    git(&["commit", "-q", "-m", "essai"])?;
    let head = git(&["rev-parse", "HEAD"])?;
    let out = sandbox.run_at(&clone.join("deploy"), &["--check"], ANSWERS, &[])?;
    assert!(out.status.success() && text(&out).contains(&format!("version {head}")), "{}", text(&out));
    fs::write(clone.join("deploy/stack/compose.yaml"), "ajouté à la main\n")?;
    let out = sandbox.run_at(&clone.join("deploy"), &[], ANSWERS, &[])?;
    assert!(!out.status.success() && text(&out).contains("modifiés") && sandbox.untouched(), "{}", text(&out));
    Ok(())
}

#[test]
fn ac_p2_t50_install_resumes_and_never_updates() -> TestResult {
    let sandbox = Sandbox::new("reprise")?;
    let out = sandbox.run(&[], ANSWERS, &[("FAKE_DEPLOY_FAIL", "1")])?;
    assert!(!out.status.success() && text(&out).contains("relancer ce script"), "{}", text(&out));
    assert!(!sandbox.calls().contains("bootstrap-admin"), "pas de lien sans application : {}", sandbox.calls());
    // Reprise : les ports sont tenus par le Caddy de la pile, ce n'est pas un autre programme ; le disque
    // a déjà reçu Docker et les images.
    let out = sandbox.run(&[], ANSWERS, &[("FAKE_BUSY", "443"), ("FAKE_CADDY", "abc123"), ("FAKE_FREE", "3000000")])?;
    assert!(out.status.success(), "{}", text(&out));
    // Déjà en service : ni serveur ni version touchés, seul le lien du premier compte est redemandé.
    let count = |start: &str| sandbox.calls().lines().filter(|l| l.starts_with(start)).count();
    let before = (count("setup "), count("first-deploy "));
    let out = sandbox.run(&[], ANSWERS, &[])?;
    assert!(out.status.success() && text(&out).contains("déjà installée"), "{}", text(&out));
    assert_eq!((count("setup "), count("first-deploy ")), before);
    assert_eq!(count("compose run --rm app bootstrap-admin"), 2, "{}", sandbox.calls());
    Ok(())
}

/// P2-T50d : une installation aux noms d'avant n'est ni reprise ni doublée.
#[test]
fn ac_p2_t50_install_refuses_the_old_names() -> TestResult {
    let sandbox = Sandbox::new("noms-d-avant")?;
    fs::create_dir_all(sandbox.0.join("server/srv/waqf/staging"))?;
    let out = sandbox.run(&[], ANSWERS, &[])?;
    assert!(!out.status.success() && text(&out).contains("rename-stack.sh"), "{}", text(&out));
    assert!(!sandbox.calls().contains("setup "), "{}", sandbox.calls());
    Ok(())
}

/// P2-T54e : cloné depuis la copie de l'organisation, tout vient d'elle (image, signature, mises à jour), sans question de plus.
#[test]
fn ac_p2_t54_install_follows_the_cloned_copy() -> TestResult {
    let cases = [
        ("https", "https://github.com/Autre-Asso/Support.git", "Autre-Asso/Support"),
        ("jeton", "https://x:secret-fictif@github.com/Autre-Asso/Support", "Autre-Asso/Support"),
        ("ssh", "git@github.com:Autre-Asso/Support.git", "Autre-Asso/Support"),
        ("nous", "https://github.com/salam-islam/waqf-support", "Salam-Islam/Waqf-support"),
        ("barre", "https://github.com/Autre-Asso/Support/", "Autre-Asso/Support"),
        // Origine qui ne dit pas quel dépôt GitHub publie : la question est posée, et la réponse suivie.
        ("ailleurs", "https://git.example.org/github.com/a/b.git", "Reponse/Donnee"),
        ("imite", "https://github.com.example.org/a/b.git", "Reponse/Donnee"),
        ("alias", "github-asso:Autre-Asso/Support.git", "Reponse/Donnee"),
    ];
    for (name, origin, source) in cases {
        let sandbox = Sandbox::new(&format!("copie-{name}"))?;
        let clone = sandbox.archive();
        let clone = clone.parent().ok_or("dossier")?;
        for args in [
            &["init", "-q"][..],
            &["remote", "add", "origin", origin],
            &["add", "."],
            &["-c", "user.name=t", "-c", "user.email=t@example.org", "commit", "-q", "-m", "x"],
        ] {
            assert!(Command::new("git").arg("-C").arg(clone).args(args).status()?.success(), "git {args:?}");
        }
        let asked = source == "Reponse/Donnee";
        let answers = if asked { ANSWERS.replacen("oui", "Reponse/Donnee\noui", 1) } else { ANSWERS.to_owned() };
        let out = sandbox.run(&[], &answers, &[("WAQF_SOURCE", "")])?;
        assert!(out.status.success(), "{name} : {}", text(&out));
        assert!(text(&out).contains(&format!("viennent de github.com/{source}\n")), "{name} : {}", text(&out));
        assert!(!text(&out).contains("secret-fictif"), "{}", text(&out));
        let calls = sandbox.calls();
        assert!(calls.contains(&format!("imagetools inspect ghcr.io/{}:", source.to_lowercase())), "{calls}");
        assert!(calls.contains(&format!("--certificate-identity https://github.com/{source}/.github/")), "{calls}");
        assert_eq!(fs::read_to_string(sandbox.0.join("server/etc/waqf/source"))?, format!("{source}\n"));
    }
    // Image pas signée par cette copie : rien n'est noté.
    let sandbox = Sandbox::new("copie-refus")?;
    assert!(!sandbox.run(&[], ANSWERS, &[("FAKE_UNSIGNED", "verify")])?.status.success());
    assert!(!sandbox.0.join("server/etc/waqf").exists());
    Ok(())
}

#[test]
fn ac_p2_t50_install_accepts_debian_and_ubuntu_lts() -> TestResult {
    let setup = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/stack/setup-server.sh"))?;
    let env = [("WAQF_DOMAIN", "support.example.org"), ("WAQF_OWNER_EMAIL", "responsable@example.org")];
    for (id, version, accepted) in [
        ("debian", "13", true),
        ("ubuntu", "24.04", true),
        ("ubuntu", "26.04", true),
        ("debian", "12", false),
        ("ubuntu", "24.10", false),
        ("linuxmint", "24.04", false),
    ] {
        let sandbox = Sandbox::new("systeme")?;
        let release = format!("NAME=x\nID={id}\nVERSION_ID=\"{version}\"\n");
        fs::write(sandbox.0.join("server/etc/os-release"), release)?;
        let out = sandbox.run(&["--check"], "", &env)?;
        assert_eq!(out.status.success(), accepted, "{id} {version} : {}", text(&out));
        // Les deux scripts acceptent les mêmes.
        assert_eq!(setup.contains(&format!("\"{id} {version}\"")), accepted, "{id} {version}");
    }
    Ok(())
}
