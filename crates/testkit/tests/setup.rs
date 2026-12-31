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
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/stack")
}

fn read(name: &str) -> Result<String, Box<dyn Error>> {
    Ok(fs::read_to_string(staging().join(name))?)
}

fn has_line(text: &str, line: &str) -> bool {
    text.lines().any(|l| l.trim() == line)
}

#[test]
fn ac_p0_t9c_scripts_parse_and_use_waqf_names() -> TestResult {
    for name in [
        "backup.sh",
        "restore-check.sh",
        "offsite.sh",
        "offsite-open.sh",
        "setup-server.sh",
        "first-deploy.sh",
        "deploy.sh",
        "release.sh",
        "rename-stack.sh",
        "set-ro-password.sh",
        "mailbox-secret.sh",
        "waqf-firewall.sh",
        "waqf",
        "restore.sh",
    ] {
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
        "AllowUsers $ADMIN deploy",
        "readonly ADMIN=${WAQF_ADMIN_USER:-${known_admin:-debian}}",
        "bash \"$here/waqf-firewall.sh\"",
        "groupadd --gid 10999 waqf-secrets",
        "install -d -m 750 -o root -g waqf-secrets /srv/waqf/secrets",
        "chmod 0440 \"$f\"",
        "install -d -m 700 -o deploy -g deploy /srv/waqf/backups",
    ] {
        assert!(has_line(&script, line), "setup-server.sh : {line} attendu");
    }
    // Le pare-feu est posé par `waqf-firewall.sh` (P2-T22a), seul à appeler ufw : jamais une seconde liste de règles ici.
    assert!(
        !script.contains("ufw allow") && !script.contains("ufw --force reset"),
        "règles ufw hors de waqf-firewall.sh"
    );
    let firewall = script.find("\"$here/waqf-firewall.sh\"").ok_or("pare-feu absent")?;
    let docker = script.find("apt-get install -y -qq docker-ce").ok_or("installation de Docker absente")?;
    assert!(firewall < docker, "le pare-feu est posé avant Docker");
    // Les sept secrets aléatoires de la pile (option de l'empreinte d'audit comprise), générés au hasard et jamais affichés.
    let secrets = [
        "csrf_key",
        "db_password",
        "db_ro_password",
        "ip_hash_key",
        "migrator_password",
        "superuser_password",
        "reply_key",
    ];
    for secret in secrets {
        assert!(script.contains(secret), "secret {secret}");
    }
    assert!(script.contains("openssl rand -hex 32"), "secrets aléatoires");
    assert!(!script.contains("echo \"$(cat"), "aucun secret affiché");
    Ok(())
}

/// P2-T50 : les lignes de `setup-server.sh` qui choisissent le compte d'administration et écrivent la configuration SSH,
/// réellement jouées dans un dossier jetable. Un mauvais compte couperait l'accès au serveur.
#[test]
fn ac_p2_t50_ssh_keeps_the_right_admin() -> TestResult {
    let script = read("setup-server.sh")?;
    let slice = |from: &str, to: &str| -> Result<String, Box<dyn Error>> {
        let start = script.find(from).ok_or(format!("{from} absent"))?;
        let len = script[start..].find(to).ok_or(format!("{to} absent"))?;
        Ok(script[start..start + len].to_owned())
    };
    let choose = slice("known_admin=", "readonly COSIGN_VERSION=")?;
    let write = slice("cat >/etc/ssh/", "sshd -t")?;
    // P2-T50d : un serveur aux noms d'avant est refusé avant toute écriture (ses sauvegardes ne trouveraient plus la base).
    let refused = script.find("[[ ! -d /srv/waqf/staging ]] ||").ok_or("noms d'avant pas refusés")?;
    assert!(refused < script.find("known_admin=").ok_or("known_admin absent")?, "refus en premier");
    let dir = std::env::temp_dir().join(format!("waqf-ssh-{}", std::process::id()));
    let conf = dir.join("etc/ssh/sshd_config.d/00-waqf.conf");
    let run = |known: Option<&str>, asked: Option<&str>| -> Result<Option<String>, Box<dyn Error>> {
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("etc/ssh/sshd_config.d"))?;
        for user in ["debian", "amina"] {
            fs::create_dir_all(dir.join(user).join(".ssh"))?;
            fs::write(dir.join(user).join(".ssh/authorized_keys"), "cle\n")?;
        }
        if let Some(line) = known {
            fs::write(&conf, format!("PermitRootLogin no\n{line}\n"))?;
        }
        let root = dir.display();
        let fake = format!("getent() {{ [ \"$2\" != inconnu ] && echo \"$2:x:1:1::{root}/$2:/bin/bash\"; }}");
        let body =
            format!("set -euo pipefail\n{fake}\n{choose}\n{write}").replace("/etc/ssh/", &format!("{root}/etc/ssh/"));
        let mut command = Command::new("bash");
        command.args(["-c", &body]).env_clear().env("PATH", "/usr/bin:/bin");
        if let Some(name) = asked {
            command.env("WAQF_ADMIN_USER", name);
        }
        let ok = command.output()?.status.success();
        let text = fs::read_to_string(&conf).unwrap_or_default();
        Ok(ok.then(|| text.lines().filter(|l| l.starts_with("AllowUsers")).collect()))
    };
    let allowed = |name: &str| Some(format!("AllowUsers {name} deploy"));
    assert_eq!(run(None, None)?, allowed("debian"), "serveur neuf sans variable");
    assert_eq!(run(Some("AllowUsers debian deploy"), None)?, allowed("debian"), "staging relancé");
    assert_eq!(run(None, Some("amina"))?, allowed("amina"), "compte de la personne qui installe");
    assert_eq!(run(Some("AllowUsers amina deploy"), None)?, allowed("amina"), "relance sans variable : accès gardé");
    for refused in ["root", "deploy", "inconnu", "sanscle", "a b", "*"] {
        assert_eq!(run(None, Some(refused))?, None, "{refused} refusé");
        assert!(!conf.exists(), "{refused} : rien d'écrit");
    }
    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> Result<Self, Box<dyn Error>> {
        let dir = std::env::temp_dir().join(format!("waqf-first-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("bin"))?;
        fs::create_dir_all(dir.join("stack"))?;
        let log = dir.join("calls.log");
        // `cosign` échoue sur la sous-commande nommée par FAKE_COSIGN_FAIL ; `docker` et `deploy.sh` notent leurs appels.
        let tools = [
            ("bin/cosign", "echo \"cosign $*\" >> LOG\n[ \"$1\" != \"${FAKE_COSIGN_FAIL:-}\" ]"),
            ("bin/docker", "echo \"docker digest=${WAQF_APP_DIGEST:-} $*\" >> LOG"),
            ("stack/deploy.sh", "echo \"deploy.sh $* domain=${WAQF_DOMAIN:-} config=${WAQF_CONFIG:-}\" >> LOG"),
        ];
        for (path, body) in tools {
            let script = format!("#!/bin/sh\n{}\n", body.replace("LOG", &format!("'{}'", log.display())));
            fs::write(dir.join(path), script)?;
            fs::set_permissions(dir.join(path), fs::Permissions::from_mode(0o755))?;
        }
        fs::copy(staging().join("first-deploy.sh"), dir.join("stack/first-deploy.sh"))?;
        fs::copy(staging().join("config.toml"), dir.join("stack/config.toml"))?;
        Ok(Self(dir))
    }

    fn run(&self, arg: &str, env: &[(&str, &str)]) -> Result<Output, Box<dyn Error>> {
        let path = format!("{}:/usr/bin:/bin", self.0.join("bin").display());
        Ok(Command::new("bash")
            .arg(self.0.join("stack/first-deploy.sh"))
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
    let local = fs::read_to_string(sandbox.0.join("stack/config.local.toml"))?;
    assert!(has_line(&local, "public_origin = \"https://staging.example.org\""), "public_origin du domaine : {local}");
    let env = fs::read_to_string(sandbox.0.join("stack/waqf.env"))?;
    assert!(has_line(&env, "WAQF_DOMAIN=staging.example.org"), "waqf.env : {env}");
    assert!(!env.contains("WAQF_VOLUMES"), "serveur neuf : volumes au nom de la pile : {env}");
    // P2-T50d : relancé sur un serveur renommé, il garde le nom des volumes (sinon, base vide).
    fs::write(sandbox.0.join("stack/waqf.env"), "WAQF_SEND_SECRET=oui\nWAQF_VOLUMES=waqf-staging\n")?;
    assert!(sandbox.run(DIGEST, &[("WAQF_DOMAIN", "staging.example.org")])?.status.success());
    let kept = fs::read_to_string(sandbox.0.join("stack/waqf.env"))?;
    assert!(has_line(&kept, "WAQF_VOLUMES=waqf-staging"), "volumes gardés : {kept}");
    assert!(
        !env.contains("sha256") && !env.to_lowercase().contains("password"),
        "aucun secret ni digest dans waqf.env"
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

/// P2-T18 : le mot de passe du rôle de lecture est posé depuis son secret, sans jamais passer par un argument de
/// commande (visible dans la liste des processus) ni être affiché ; un secret qui n'a pas la forme attendue est refusé
/// avant toute commande, et le rôle doit exister (migrations jouées).
#[test]
fn ac_p2_t18_read_role_password_set_without_showing_it() -> TestResult {
    let script = read("set-ro-password.sh")?;
    for line in ["set -euo pipefail", "# Ne jamais le lancer avec `bash -x` : la trace afficherait le mot de passe."] {
        assert!(has_line(&script, line), "set-ro-password.sh : {line}");
    }
    assert!(script.contains("SELECT 1 FROM pg_roles WHERE rolname = 'app_ro'"), "rôle vérifié avant le mot de passe");

    // Faux `docker` : note ses arguments et ce qu'il reçoit sur son entrée standard ; `ps` rend un conteneur, la
    // question « le rôle existe-t-il ? » rend 1, et la pose du mot de passe échoue si FAKE_PSQL_FAIL est posé.
    let dir = std::env::temp_dir().join(format!("waqf-ro-password-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("bin"))?;
    fs::create_dir_all(dir.join("secrets"))?;
    let (args, stdin) = (dir.join("args.log"), dir.join("stdin.log"));
    let fake = format!(
        "#!/bin/sh\necho \"docker $*\" >> '{}'\ncase \"$*\" in\n'ps '*) echo cid123;;\n*pg_roles*) echo 1;;\n*) cat >> '{}'; [ -z \"${{FAKE_PSQL_FAIL:-}}\" ];;\nesac\n",
        args.display(),
        stdin.display()
    );
    fs::write(dir.join("bin/docker"), fake)?;
    fs::set_permissions(dir.join("bin/docker"), fs::Permissions::from_mode(0o755))?;
    let run = |secret: &str, fail: bool| -> Result<(bool, String), Box<dyn Error>> {
        let _ = fs::remove_file(&args);
        let _ = fs::remove_file(&stdin);
        fs::write(dir.join("secrets/db_ro_password"), secret)?;
        let mut command = Command::new("bash");
        command.arg(staging().join("set-ro-password.sh")).env_clear();
        command.env("PATH", format!("{}:/usr/bin:/bin", dir.join("bin").display()));
        command.env("WAQF_SECRETS", dir.join("secrets"));
        if fail {
            command.env("FAKE_PSQL_FAIL", "1");
        }
        let out = command.output()?;
        let shown = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        Ok((out.status.success(), shown))
    };
    let secret = "5a".repeat(32);
    let (ok, shown) = run(&secret, false)?;
    let (seen_args, seen_stdin) = (fs::read_to_string(&args)?, fs::read_to_string(&stdin)?);
    assert!(ok, "{shown}");
    assert!(!shown.contains(&secret) && !seen_args.contains(&secret), "ni affiché, ni en argument : {seen_args}");
    assert!(seen_args.contains("exec -i cid123"), "{seen_args}");
    let alter = format!("ALTER ROLE app_ro PASSWORD '{secret}';");
    assert!(seen_stdin.contains(&alter), "posé par l'entrée standard");
    let quiet = "SET log_min_error_statement = 'panic'; SET log_statement = 'none';";
    let order = (seen_stdin.find(quiet), seen_stdin.find(&alter));
    assert!(order.0.is_some() && order.0 < order.1, "journal de PostgreSQL coupé avant la commande : {order:?}");
    // La pose échoue : le script le dit par son code de sortie, sans afficher le secret.
    let (ok, shown) = run(&secret, true)?;
    assert!(!ok && shown.contains("mot de passe non posé") && !shown.contains(&secret), "{shown}");
    // Secret mal formé : refus avant toute commande Docker.
    let (ok, shown) = run("pas-un-secret'; DROP ROLE app_rw; --", false)?;
    let untouched = !args.exists();
    let _ = fs::remove_dir_all(&dir);
    assert!(!ok && shown.contains("mal formé") && untouched, "refus sans Docker : {shown}");
    Ok(())
}

/// P2-T38c : le mot de passe d'une boîte est tapé deux fois sur le serveur, jamais affiché ni passé à une autre commande ; il
/// remplace l'ancien d'un seul coup, lisible par le groupe des secrets seulement. Une saisie refusée ne change rien.
#[test]
fn ac_p2_t38_mailbox_password_set_without_showing_it() -> TestResult {
    let script = read("mailbox-secret.sh")?;
    let warning = "# Ne jamais le lancer avec `bash -x` : la trace afficherait le mot de passe.";
    assert!(has_line(&script, "set -euo pipefail") && has_line(&script, warning));
    let dir = std::env::temp_dir().join(format!("waqf-mailbox-secret-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("bin"))?;
    fs::create_dir_all(dir.join("secrets"))?;
    // Faux `chown` : le groupe des secrets n'existe pas ici ; ses arguments sont notés.
    let log = dir.join("args.log");
    fs::write(dir.join("bin/chown"), format!("#!/bin/sh\necho \"chown $*\" >> '{}'\n", log.display()))?;
    fs::set_permissions(dir.join("bin/chown"), fs::Permissions::from_mode(0o755))?;
    let run = |args: &[&str], typed: &str| -> Result<(bool, String), Box<dyn Error>> {
        let input = dir.join("typed");
        fs::write(&input, typed)?;
        let mut command = Command::new("bash");
        command.arg(staging().join("mailbox-secret.sh")).args(args).env_clear();
        command.env("PATH", format!("{}:/usr/bin:/bin", dir.join("bin").display()));
        let out = command.env("WAQF_SECRETS", dir.join("secrets")).stdin(fs::File::open(&input)?).output()?;
        let shown = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        Ok((out.status.success(), shown))
    };
    let file = dir.join("secrets/mailboxes/mailbox-support");
    for password in ["un \\ mot de $passe", "le suivant"] {
        let (ok, shown) = run(&["mailbox-support"], &format!("{password}\n{password}\n"))?;
        assert!(ok && !shown.contains(password), "{shown}");
        assert_eq!(fs::read_to_string(&file)?, password);
        assert_eq!(fs::metadata(&file)?.permissions().mode() & 0o777, 0o440);
    }
    let folder = dir.join("secrets/mailboxes");
    assert_eq!(fs::metadata(&folder)?.permissions().mode() & 0o777, 0o750);
    let calls = fs::read_to_string(&log)?;
    assert!(!calls.contains("suivant") && calls.lines().all(|l| l.starts_with("chown root:waqf-secrets ")), "{calls}");
    let bad: [(&[&str], &str); 8] = [
        (&["mailbox-support"], "un\nautre\n"),
        (&["mailbox-support"], "\n\n"),
        (&["mailbox-support"], " un\n un\n"),
        (&["mailbox-support"], "un \nun \n"),
        (&["mailbox-support"], "un\n"),
        (&["csrf_key"], "un\nun\n"),
        (&["mailbox-../csrf_key"], "un\nun\n"),
        (&[], "un\nun\n"),
    ];
    for (args, typed) in bad {
        let (ok, shown) = run(args, typed)?;
        assert!(!ok && shown.contains("mailbox-secret.sh : "), "{args:?} {typed:?} : {shown}");
    }
    let left = fs::read_dir(&folder)?.count();
    let kept = fs::read_to_string(&file)?;
    let _ = fs::remove_dir_all(&dir);
    assert_eq!((left, kept.as_str()), (1, "le suivant"), "rien d'autre, rien de changé");
    Ok(())
}

/// Pare-feu du staging (`waqf-firewall.sh`, P2-T22a), essayé avec un `ufw` simulé qui note ses appels. Depuis le
/// 19 déc. 2026, SSH n'est joignable que par WireGuard : relancer `setup-server.sh` (nouvelle version de cosign, filtre
/// de sortie) ne doit jamais rouvrir SSH à Internet ni fermer le port de WireGuard.
struct Firewall(PathBuf);

impl Firewall {
    fn new(name: &str, wg_conf: Option<&str>) -> Result<Self, Box<dyn Error>> {
        let dir = std::env::temp_dir().join(format!("waqf-firewall-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("bin"))?;
        let ufw = format!("#!/bin/sh\necho \"ufw $*\" >> '{}'\n", dir.join("calls.log").display());
        fs::write(dir.join("bin/ufw"), ufw)?;
        fs::set_permissions(dir.join("bin/ufw"), fs::Permissions::from_mode(0o755))?;
        if let Some(conf) = wg_conf {
            fs::write(dir.join("wg0.conf"), conf)?;
        }
        Ok(Self(dir))
    }

    fn run(&self) -> Result<Output, Box<dyn Error>> {
        Ok(Command::new("bash")
            .arg(staging().join("waqf-firewall.sh"))
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.join("bin").display()))
            .env("WAQF_WG_CONF", self.0.join("wg0.conf"))
            .output()?)
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.0.join("calls.log")).unwrap_or_default().lines().map(str::to_owned).collect()
    }
}

impl Drop for Firewall {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const WG_CONF: &str = "[Interface]\nAddress = 192.0.2.1/24\nListenPort = 51820\nPrivateKey = (fictive)\n\n[Peer]\nAllowedIPs = 192.0.2.2/32\n";

#[test]
fn ac_p2_t22a_firewall_keeps_wireguard() -> TestResult {
    let firewall = Firewall::new("wg", Some(WG_CONF))?;
    let out = firewall.run()?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let calls = firewall.calls();
    let allowed: Vec<&str> = calls.iter().filter_map(|c| c.strip_prefix("ufw allow ")).collect();
    assert_eq!(
        allowed,
        ["51820/udp", "in on wg0 to any port 22 proto tcp", "80/tcp", "443/tcp"],
        "WireGuard ouvert, SSH sur wg0 seulement : {calls:?}"
    );
    assert!(calls.contains(&"ufw default deny incoming".to_owned()), "{calls:?}");
    assert_eq!(calls.last().map(String::as_str), Some("ufw --force enable"), "{calls:?}");
    Ok(())
}

#[test]
fn ac_p2_t22a_firewall_without_wireguard_opens_ssh() -> TestResult {
    // Serveur neuf, avant WireGuard : SSH reste joignable (sinon plus aucun accès hors console).
    let firewall = Firewall::new("no-wg", None)?;
    let out = firewall.run()?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let calls = firewall.calls();
    let allowed: Vec<&str> = calls.iter().filter_map(|c| c.strip_prefix("ufw allow ")).collect();
    assert_eq!(allowed, ["22/tcp", "80/tcp", "443/tcp"], "{calls:?}");
    Ok(())
}

#[test]
fn ac_p2_t22a_firewall_refuses_unreadable_wireguard() -> TestResult {
    // Fichier de WireGuard présent mais port illisible : arrêt AVANT toute commande ufw (règles en place gardées).
    for conf in [
        "[Interface]\nAddress = 192.0.2.1/24\n",
        "[Interface]\nListenPort = 70000\n",
        "[Interface]\nListenPort = 51820; 22\n",
    ] {
        let firewall = Firewall::new("bad-wg", Some(conf))?;
        let out = firewall.run()?;
        assert!(!out.status.success(), "accepté : {conf:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("ListenPort"), "message sans la cause : {conf:?}");
        assert!(firewall.calls().is_empty(), "ufw appelé malgré l'erreur : {:?}", firewall.calls());
    }
    Ok(())
}
