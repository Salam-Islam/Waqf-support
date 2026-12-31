//! Chart Helm (P2-T53, `deploy/helm`) : rendu par le vrai `helm` (image épinglée, donc profil nextest `image`), et ses deux
//! scripts essayés avec de faux `kubectl`, `pg_dump`… Le démarrage dans un vrai cluster n'est pas rejoué ici.

use std::error::Error;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

type TestResult = Result<(), Box<dyn Error>>;

const HELM: &str = "alpine/helm:4.3.3@sha256:7a67b35df96f2ebc295072d4748a82853224c8ea70eed5aaddc107482d0589ba";
const DIGEST: &str = "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";

fn deploy() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy")
}

fn read(path: &str) -> Result<String, Box<dyn Error>> {
    Ok(fs::read_to_string(deploy().join(path))?)
}

/// `helm template` avec ces réglages (`clé=valeur`).
fn helm(settings: &[&str]) -> Result<Output, Box<dyn Error>> {
    let chart = deploy().join("helm/waqf").canonicalize()?;
    let mut command = Command::new("docker");
    command.args(["run", "--rm", "--network", "none", "--volume", &format!("{}:/chart:ro", chart.display()), HELM]);
    command.args(["template", "waqf", "/chart", "--kube-version", "1.33.0"]);
    for setting in settings {
        command.args(["--set-json", setting]);
    }
    Ok(command.output()?)
}

const BASE: [&str; 2] = [
    "domain=\"support.example.org\"",
    "image.digest=\"sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd\"",
];

fn render(extra: &[&str]) -> Result<String, Box<dyn Error>> {
    let out = helm(&[&BASE[..], extra].concat())?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    Ok(String::from_utf8(out.stdout)?)
}

/// Un conteneur du pod : ses lignes, de `- name: <nom>` à l'élément suivant de la même liste.
fn container(manifest: &str, name: &str) -> Result<String, Box<dyn Error>> {
    let header = format!("        - name: {name}");
    let mut lines = manifest.lines().skip_while(|l| *l != header);
    let first = lines.next().ok_or(format!("conteneur {name} absent"))?;
    let inside = |l: &&str| l.starts_with("          ");
    Ok(std::iter::once(first).chain(lines.take_while(inside)).collect::<Vec<_>>().join("\n"))
}

/// Les secrets montés dans un conteneur.
fn secrets(container: &str) -> Vec<&str> {
    container.lines().filter_map(|l| l.split_once("mountPath: /run/secrets/")?.1.split_once(',').map(|s| s.0)).collect()
}

#[test]
fn ac_p2_t53_every_container_is_locked_down() -> TestResult {
    let manifest = render(&["mailboxSendSecret=true"])?;
    for (name, user, expected) in [
        ("folders", 65532, vec![]),
        ("postgres", 999, vec!["superuser_password", "migrator_password", "db_password"]),
        ("restore", 999, vec!["superuser_password"]),
        ("backup-before-change", 999, vec!["superuser_password"]),
        ("bootstrap", 65532, vec!["superuser_password"]),
        ("migrate", 65532, vec!["migrator_password"]),
        ("read-only-role", 999, vec!["superuser_password", "db_ro_password"]),
        (
            "app",
            65532,
            vec![
                "csrf_key",
                "db_password",
                "db_ro_password",
                "ip_hash_key",
                "reply_key",
                "mailbox-support",
                "mailbox-send",
            ],
        ),
        ("caddy", 65532, vec![]),
        ("backup", 999, vec!["superuser_password"]),
        ("render", 65532, vec![]),
    ] {
        let body = container(&manifest, name)?;
        assert_eq!(secrets(&body), expected, "{name} ne voit que ses secrets");
        for line in [
            &format!("runAsUser: {user}"),
            "allowPrivilegeEscalation: false",
            "readOnlyRootFilesystem: true",
            "capabilities: { drop: [ALL] }",
        ] {
            assert!(body.lines().any(|l| l.trim() == line), "{name} : {line}");
        }
        assert!(body.contains("@sha256:") && body.contains("memory:"), "{name} : image épinglée et mémoire bornée");
    }
    // Aucun conteneur oublié par la liste ci-dessus.
    assert_eq!(manifest.matches("readOnlyRootFilesystem: true").count(), 11);
    assert_eq!(manifest.lines().filter(|l| l.trim_start().starts_with("image: ")).count(), 11);
    let render = container(&manifest, "render")?;
    assert!(!render.contains("waqf-pg") && !render.contains("name: files"), "render : ni base ni emails");
    for line in
        ["runAsNonRoot: true", "automountServiceAccountToken: false", "seccompProfile: { type: RuntimeDefault }"]
    {
        assert!(manifest.contains(line), "{line}");
    }
    Ok(())
}

#[test]
fn ac_p2_t53_only_the_checked_door_is_open() -> TestResult {
    let manifest = render(&[])?;
    // L'application n'écoute que dans le pod ; Caddy écrit l'IP du visiteur, lue de droite à gauche.
    assert!(manifest.contains("listen = \"127.0.0.1:8080\"") && manifest.contains("client_ip = \"proxy\""));
    for line in [
        "trusted_proxies_strict",
        "header_up X-Waqf-Client-Ip {client_ip}",
        "respond /readyz 404",
        "respond /tasksz 404",
    ] {
        assert!(manifest.lines().any(|l| l.trim() == line), "{line}");
    }
    assert!(manifest.contains("ports: [{ port: http, protocol: TCP }]"), "seul port ouvert au cluster");
    let policy = manifest.split("---").find(|d| d.contains("kind: NetworkPolicy")).ok_or("règle réseau absente")?;
    assert!(policy.contains("policyTypes: [Ingress, Egress]"));
    let open: Vec<&str> =
        policy.split("egress:").nth(1).unwrap_or("").lines().filter(|l| l.contains("port:")).map(str::trim).collect();
    assert_eq!(
        open,
        [
            "- { port: 465, protocol: TCP }",
            "- { port: 587, protocol: TCP }",
            "- { port: 993, protocol: TCP }",
            "- { port: 53, protocol: UDP }",
            "- { port: 53, protocol: TCP }"
        ],
        "mêmes sorties que waqf-egress.sh"
    );
    Ok(())
}

#[test]
fn ac_p2_t53_previews_can_be_turned_off() -> TestResult {
    let manifest = render(&["imagePreviews=false"])?;
    assert!(container(&manifest, "render").is_err() && !manifest.contains("render_dir"));
    Ok(())
}

#[test]
fn ac_p2_t53_doubtful_settings_refused() -> TestResult {
    for bad in [
        "domain=\"\"",
        "domain=\"https://support.example.org\"",
        "domain=\"a.org\\\"\\nx = 1\"",
        "image.digest=\"\"",
        "image.digest=\"latest\"",
        "trustedProxies=[]",
        "trustedProxies=[\"0.0.0.0/0 {$X}\"]",
        "conversationPrefix=\"ws\"",
        "postgres.image=\"postgres:18\"",
        "backupHour=24",
        "domaine=\"faute.de.frappe\"",
        "aiRelay.hosts=[\"api.example.org:80\"]",
        "aiRelay.hosts=[\"10.0.0.5\"]",
        "aiRelay.hosts=[\"--option\"]",
    ] {
        let out = helm(&[&BASE[..], &[bad]].concat())?;
        assert!(!out.status.success(), "accepté : {bad}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("specifications of the schema"), "{bad}");
    }
    Ok(())
}

/// P6-T11c3 : le relais est un pod à part, éteint d'office. Lui seul sort en HTTPS, jamais vers le cluster ; l'application ne gagne que
/// le droit de le joindre, et elle seule le peut.
#[test]
fn ac_p6_t11_relay_in_its_own_pod_only_when_asked() -> TestResult {
    let off = render(&[])?;
    assert!(!off.contains("3128") && !off.contains("waqf-relay") && !off.contains("ai_relay"));

    let extra = "extraConfig=\"[ai]\\nmodel = 1\"";
    let manifest = render(&["aiRelay.enabled=true", "aiRelay.hosts=[\"api.example.org\"]", extra])?;
    let documents: Vec<&str> = manifest.split("\n---\n").collect();
    let find = |kind: &str, name: &str| -> Result<&str, Box<dyn Error>> {
        let wanted = (format!("kind: {kind}\n"), format!("  name: {name}\n"));
        let mut found = documents.iter().filter(|d| d.contains(&wanted.0) && d.contains(&wanted.1));
        Ok(*found.next().ok_or(format!("{kind} {name} absent"))?)
    };
    let pod = find("Deployment", "waqf-relay")?;
    let relay = container(pod, "relay")?;
    for line in [
        "command: [/usr/local/bin/relay]",
        "args: [\"0.0.0.0:3128\",\"api.example.org\"]",
        "runAsUser: 65532",
        "allowPrivilegeEscalation: false",
        "readOnlyRootFilesystem: true",
        "capabilities: { drop: [ALL] }",
    ] {
        assert!(relay.lines().any(|l| l.trim() == line), "{line} : {relay}");
    }
    assert!(relay.contains(DIGEST) && relay.contains("memory: 128Mi"));
    assert!(pod.contains("automountServiceAccountToken: false") && pod.contains("runAsNonRoot: true"));
    assert!(
        !pod.contains("volumeMounts:") && !pod.contains("volumes:") && !pod.contains("env"),
        "ni disque ni secret : {pod}"
    );
    assert!(container(find("StatefulSet", "waqf")?, "relay").is_err(), "jamais dans le pod de l'application");

    // Le Service et la règle réseau de l'application ne prennent pas le pod du relais, et l'inverse.
    let name = |text: &str| text.contains("app.kubernetes.io/name: waqf-relay");
    assert!(!name(find("Service", "waqf")?) && name(find("Service", "waqf-relay")?));
    let spec = |kind: &str| find("NetworkPolicy", kind).map(|d| d.split("\nspec:\n").nth(1).unwrap_or("").to_owned());
    let (app, own) = (spec("waqf")?, spec("waqf-relay")?);
    let (app_in, app_out) = app.split_once("  egress:").ok_or("sortie")?;
    assert!(!app_in.contains("relay") && name(app_out) && app_out.matches("3128").count() == 1, "{app}");
    assert!(!app_out.contains("443"), "l'application ne sort pas en HTTPS");
    let (own_in, own_out) = own.split_once("  egress:").ok_or("sortie")?;
    let from = own_in.split_once("from:").ok_or("entrée libre")?.1;
    assert!(from.contains("name: waqf\n") && !name(from), "l'application seule : {own}");
    let ports: Vec<&str> = own_out.lines().filter(|l| l.contains("port: ")).map(str::trim).collect();
    assert_eq!(
        ports,
        ["- { port: 53, protocol: UDP }", "- { port: 53, protocol: TCP }", "- ports: [{ port: 443, protocol: TCP }]"]
    );
    assert!(own_out.contains("except: [10.0.0.0/8, 100.64.0.0/10, 169.254.0.0/16, 168.63.129.16/32, 172.16.0.0/12, 192.168.0.0/16, 198.18.0.0/15]"));

    // La clé de l'application, avant toute table ajoutée par `extraConfig`.
    let at = |text: &str| manifest.find(text).ok_or(format!("{text} absent"));
    assert!(at("    ai_relay = \"http://waqf-relay:3128\"\n")? < at("    [ai]\n")?);
    Ok(())
}

/// Clés et valeurs de `config.toml`, sans commentaire.
fn keys(text: &str) -> Vec<&str> {
    text.lines().map(str::trim).filter(|l| !l.starts_with('#') && l.contains(" = ")).collect()
}

#[test]
fn ac_p2_t53_chart_follows_the_stack() -> TestResult {
    let manifest = render(&[])?;
    let compose = read("stack/compose.yaml")?;
    // Images : celles de compose.yaml, à l'octet près.
    for image in read("helm/waqf/values.yaml")?.lines().filter_map(|l| l.trim().strip_prefix("image: ")) {
        assert!(compose.contains(&format!("image: {image}\n")), "image différente de compose.yaml : {image}");
    }
    for (here, there) in [("pg_hba.conf", "stack/pg_hba.conf"), ("10-waqf.sql", "stack/initdb/10-waqf.sql")] {
        assert_eq!(read(&format!("helm/waqf/files/{here}"))?, read(there)?, "{here} : recopier {there}");
    }
    // PostgreSQL : mêmes options de démarrage et de création.
    let postgres = container(&manifest, "postgres")?;
    let stack =
        compose.split("\n  postgres:\n").nth(1).and_then(|s| s.split("\n    environment:").next()).ok_or("compose")?;
    let options = |text: &str| -> Vec<String> {
        text.lines()
            .filter_map(|l| l.trim().strip_prefix("- "))
            .filter(|l| l.contains('='))
            .map(str::to_owned)
            .collect()
    };
    let expected = options(stack);
    assert!(expected.len() >= 5);
    assert_eq!(options(postgres.split("env:").next().unwrap_or("")), expected);
    let initdb = compose.lines().find_map(|l| l.trim().strip_prefix("POSTGRES_INITDB_ARGS: ")).ok_or("initdb")?;
    assert!(postgres.contains(initdb));
    // config.toml : mêmes réglages, sauf ce qui change dans un pod.
    let config =
        manifest.split("config.toml: |").nth(1).and_then(|s| s.split("Caddyfile: |").next()).ok_or("config")?;
    let moved = |l: &&&str| ["listen", "public_origin", "blob_dir"].iter().any(|k| l.starts_with(k));
    let stack_config = read("stack/config.toml")?;
    let (mut ours, mut theirs) = (keys(config), keys(&stack_config));
    assert_eq!(ours.iter().filter(moved).count(), 3);
    ours.retain(|l| !moved(&l));
    theirs.retain(|l| !moved(&l));
    assert_eq!(ours, theirs);
    // Caddyfile : mêmes en-têtes de secours, même journal sans donnée personnelle.
    let (ours, theirs) = (read("helm/waqf/files/Caddyfile")?, read("stack/Caddyfile")?);
    for line in theirs.lines().map(str::trim).filter(|l| l.starts_with('?') || l.starts_with("request>")) {
        assert!(ours.lines().any(|l| l.trim() == line), "Caddyfile du chart : {line}");
    }
    Ok(())
}

#[test]
fn ac_p2_t53_upgrade_order_and_data_kept() -> TestResult {
    let manifest = render(&[])?;
    let place = |name: &str| manifest.find(&format!("        - name: {name}\n")).ok_or(format!("{name} absent"));
    let order = [
        "folders",
        "postgres",
        "backup",
        "restore",
        "backup-before-change",
        "bootstrap",
        "migrate",
        "read-only-role",
        "app",
    ];
    let places = order.iter().map(|n| place(n)).collect::<Result<Vec<_>, _>>()?;
    assert!(places.is_sorted(), "sauvegarde avant les migrations, application après");
    // Sans cette ligne, la sauvegarde ne finirait jamais de démarrer et bloquerait la suite.
    assert!(container(&manifest, "backup")?.contains("restartPolicy: Always"));
    assert!(container(&manifest, "backup-before-change")?.contains(DIGEST), "une sauvegarde par changement d'image");
    assert_eq!(manifest.matches("helm.sh/resource-policy: keep").count(), 3, "les disques survivent à helm uninstall");
    assert!(manifest.contains("podManagementPolicy: Parallel"), "retour arrière possible depuis un pod en panne");
    assert!(manifest.contains("terminationGracePeriodSeconds: 300"));
    Ok(())
}

/// Dossier jetable, avec de faux programmes placés devant les vrais.
struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str, tools: &[(&str, &str)]) -> Result<Self, Box<dyn Error>> {
        let dir = std::env::temp_dir().join(format!("waqf-helm-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("bin"))?;
        fs::write(dir.join("secret"), "x")?;
        for (tool, body) in tools {
            let path = dir.join("bin").join(tool);
            fs::write(&path, format!("#!/bin/bash\n{body}\n"))?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        }
        Ok(Self(dir))
    }

    fn run(&self, script: &str, args: &[&str], env: &[(&str, &str)], input: &str) -> Result<Output, Box<dyn Error>> {
        let mut child = Command::new("bash")
            .arg(deploy().join("helm").join(script))
            .args(args)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.join("bin").display()))
            .env("BOX", &self.0)
            .env("WAQF_BACKUPS", self.0.join("backups"))
            .env("WAQF_SUPERUSER_SECRET", self.0.join("secret"))
            .env("WAQF_IMAGE", "image-1")
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        // Un script qui s'arrête sans lire son entrée ferme le tuyau : sans importance.
        let _ = child.stdin.take().ok_or("entrée")?.write_all(input.as_bytes());
        Ok(child.wait_with_output()?)
    }

    fn backup(&self, args: &[&str], env: &[(&str, &str)]) -> Result<Output, Box<dyn Error>> {
        self.run("waqf/files/backup.sh", args, env, "")
    }

    /// Une sauvegarde déjà là, avec ses rôles.
    fn old(&self, name: &str) -> TestResult {
        fs::create_dir_all(self.0.join("backups"))?;
        fs::write(self.0.join("backups").join(format!("{name}.dump")), "PGDMP")?;
        Ok(fs::write(self.0.join("backups").join(format!("{name}.roles.sql")), "roles")?)
    }

    fn dumps(&self, prefix: &str) -> Result<Vec<String>, Box<dyn Error>> {
        let mut names = Vec::new();
        for entry in fs::read_dir(self.0.join("backups"))? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            if name.starts_with(prefix) && name.ends_with(".dump") {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }

    fn log(&self) -> String {
        fs::read_to_string(self.0.join("log")).unwrap_or_default()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const POSTGRES: [(&str, &str); 4] = [
    ("pg_dump", "[ -z \"${DUMP_FAIL:-}\" ] || exit 1; echo PGDMP"),
    ("pg_dumpall", "echo 'CREATE ROLE app_rw;'"),
    ("pg_restore", "[ -z \"${RESTORE_FAIL:-}\" ] && grep -q PGDMP \"$2\""),
    (
        "psql",
        "[ -z \"${PSQL_FAIL:-}\" ] || exit 1; case \"$*\" in *to_regclass*) echo \"${MIGRATED:-t}\" ;; *) echo \"${DAYS:-}\" ;; esac",
    ),
];

#[test]
fn ac_p2_t53_backup_kept_only_when_readable() -> TestResult {
    let sandbox = Sandbox::new("readable", &POSTGRES)?;
    assert!(sandbox.backup(&["now"], &[])?.status.success());
    let kept = sandbox.dumps("")?;
    assert_eq!(kept.len(), 1);
    let file = sandbox.0.join("backups").join(kept.first().ok_or("absente")?);
    assert_eq!(fs::metadata(&file)?.permissions().mode() & 0o777, 0o600);
    assert!(file.with_extension("roles.sql").exists());
    for failure in ["DUMP_FAIL", "RESTORE_FAIL"] {
        assert!(!sandbox.backup(&["now"], &[(failure, "1")])?.status.success(), "{failure}");
        assert_eq!(sandbox.dumps("waqf-")?, kept, "{failure} : rien d'ajouté, rien d'effacé");
    }
    assert!(!sandbox.backup(&["autre"], &[])?.status.success());
    Ok(())
}

#[test]
fn ac_p2_t53_backup_rotation_and_announced_age() -> TestResult {
    let sandbox = Sandbox::new("rotation", &POSTGRES)?;
    // Copies faites à la main : ni comptées, ni effacées, et jamais prises pour la dernière (relecture du 30 déc.).
    for day in 10..26 {
        sandbox.old(&format!("waqf-202001{day}T030000Z"))?;
    }
    sandbox.old("avant-changement-20200101T000000Z")?;
    sandbox.old("waqf-copie-a-la-main")?;
    // Sans âge annoncé : 14 de nuit gardées, celles d'avant un changement intactes.
    assert!(sandbox.backup(&["now"], &[])?.status.success());
    assert_eq!(sandbox.dumps("waqf-2")?.len(), 14);
    assert!(!sandbox.0.join("backups/waqf-20200110T030000Z.roles.sql").exists(), "les rôles partent avec l'export");
    assert_eq!(sandbox.dumps("avant-")?.len(), 1);
    // Âge illisible ou hors bornes : rien ne part.
    for env in [("PSQL_FAIL", "1"), ("DAYS", "99999")] {
        assert!(sandbox.backup(&["now"], &[env])?.status.success());
        assert_eq!(sandbox.dumps("avant-")?.len(), 1, "{env:?}");
    }
    // Une restauration ne chasse aucune nuit : sa sauvegarde est comptée à part.
    assert!(sandbox.backup(&["before-restore"], &[])?.status.success());
    assert_eq!((sandbox.dumps("avant-restauration-")?.len(), sandbox.dumps("waqf-2")?.len()), (1, 14));
    // Âge annoncé : tout ce qui le dépasse part, sauf la copie renommée à la main.
    assert!(sandbox.backup(&["now"], &[("DAYS", "30")])?.status.success());
    assert!(sandbox.dumps("avant-c")?.is_empty() && sandbox.dumps("waqf-2020")?.is_empty());
    assert_eq!(sandbox.dumps("waqf-copie")?.len(), 1);
    Ok(())
}

#[test]
fn ac_p2_t53_backup_once_before_each_new_image() -> TestResult {
    let sandbox = Sandbox::new("change", &POSTGRES)?;
    let count = |expected: usize, env: &[(&str, &str)]| -> TestResult {
        assert!(sandbox.backup(&["before-change"], env)?.status.success(), "{env:?}");
        assert_eq!(sandbox.dumps("avant-changement-")?.len(), expected, "{env:?}");
        Ok(())
    };
    // Base neuve : rien à sauvegarder. Même image relancée en boucle : une seule sauvegarde, faite au changement.
    count(0, &[("MIGRATED", "f")])?;
    count(1, &[])?;
    count(1, &[])?;
    std::thread::sleep(std::time::Duration::from_millis(1100));
    count(2, &[("WAQF_IMAGE", "image-2")])?;
    count(2, &[("WAQF_IMAGE", "image-2")])?;
    // Sans sauvegarde réussie, le démarrage s'arrête avant les migrations, et la fois suivante réessaie.
    for failure in ["DUMP_FAIL", "PSQL_FAIL"] {
        let env = [("WAQF_IMAGE", "image-3"), (failure, "1")];
        assert!(!sandbox.backup(&["before-change"], &env)?.status.success(), "{failure}");
    }
    std::thread::sleep(std::time::Duration::from_millis(1100));
    count(3, &[("WAQF_IMAGE", "image-3")])
}

/// Relecture du 30 déc. : un disque de base perdu ou mal nommé donne une base vide, même sans changement d'image.
#[test]
fn ac_p2_t53_empty_database_beside_backups_refused() -> TestResult {
    let sandbox = Sandbox::new("empty", &POSTGRES)?;
    assert!(sandbox.backup(&["before-change"], &[])?.status.success());
    let out = sandbox.backup(&["before-change"], &[("MIGRATED", "f")])?;
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("base vide"));
    let accepted = sandbox.backup(&["before-change"], &[("MIGRATED", "f"), ("WAQF_ACCEPT_EMPTY", "true")])?;
    assert!(accepted.status.success());
    Ok(())
}

#[test]
fn ac_p2_t53_release_name_checked() -> TestResult {
    let chart = deploy().join("helm/waqf").canonicalize()?;
    for (name, accepted) in [("support-2", true), ("123", false), ("a.b", false)] {
        let mut command = Command::new("docker");
        command.args(["run", "--rm", "--network", "none", "--volume", &format!("{}:/chart:ro", chart.display()), HELM]);
        command.args(["template", name, "/chart", "--set-json", BASE.join(",").as_str()]);
        let out = command.output()?;
        assert_eq!(out.status.success(), accepted, "{name} : {}", String::from_utf8_lossy(&out.stderr));
    }
    Ok(())
}

#[test]
fn ac_p2_t53_daily_backup_retries_without_stopping() -> TestResult {
    // L'application écoute : ses migrations sont finies.
    let app = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = app.local_addr()?.port().to_string();
    let up = ("WAQF_APP_PORT", port.as_str());
    // `sleep` s'arrête au troisième tour : la boucle, elle, ne s'arrête jamais d'elle-même.
    let sleep = "echo tour >> \"$BOX/log\"; [ \"$(wc -l < \"$BOX/log\")\" -lt 3 ] || kill -TERM $PPID";
    let tools: Vec<_> = POSTGRES.iter().copied().chain([("sleep", sleep)]).collect();
    // Exercice déjà réussi : seul le rythme des sauvegardes est regardé ici.
    let sandbox = |name: &str| -> Result<Sandbox, Box<dyn Error>> {
        let sandbox = Sandbox::new(name, &tools)?;
        fs::create_dir_all(sandbox.0.join("backups"))?;
        fs::write(sandbox.0.join("backups/restore-check.last"), "OK \n")?;
        Ok(sandbox)
    };
    let failing = sandbox("retry")?;
    let out = failing.backup(&["watch"], &[("DUMP_FAIL", "1"), ("WAQF_BACKUP_HOUR", "0"), up])?;
    assert!(out.status.success(), "SIGTERM arrête proprement");
    assert_eq!(String::from_utf8_lossy(&out.stderr).matches("ECHEC").count(), 3);
    let healthy = sandbox("daily")?;
    healthy.old("waqf-20200101T030000Z")?;
    healthy.old("waqf-copie-a-la-main")?;
    assert!(healthy.backup(&["watch"], &[("WAQF_BACKUP_HOUR", "0"), up])?.status.success());
    assert_eq!(healthy.dumps("waqf-2")?.len(), 2, "une seule par jour, même avec une copie à la main");
    let early = sandbox("early")?;
    early.old("waqf-20200101T030000Z")?;
    assert!(early.backup(&["watch"], &[("WAQF_BACKUP_HOUR", "24"), up])?.status.success());
    assert_eq!(early.dumps("waqf-")?.len(), 1, "pas avant l'heure");
    // Migrations en cours, ou base neuve : l'application n'écoute pas encore, rien n'est exporté.
    let starting = sandbox("starting")?;
    assert!(starting.backup(&["watch"], &[("WAQF_BACKUP_HOUR", "0"), ("WAQF_APP_PORT", "1")])?.status.success());
    assert!(starting.dumps("")?.is_empty(), "pas pendant les migrations");
    assert!(healthy.backup(&["check"], &[])?.status.success());
    Command::new("find")
        .arg(early.0.join("backups"))
        .args(["-name", "*.dump", "-exec", "touch", "-d", "2 days ago", "{}", "+"])
        .status()?;
    assert!(!early.backup(&["check"], &[])?.status.success(), "sauvegarde trop vieille signalée");
    Ok(())
}

/// Exercice de restauration (P2-T53b) : une fois par semaine, et le lendemain d'un échec.
#[test]
fn ac_p2_t53_restore_drill_runs_every_week() -> TestResult {
    let app = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = app.local_addr()?.port().to_string();
    let sleep = "kill -TERM $PPID";
    // Le faux `pg_restore` refuse toute restauration : l'exercice se voit à son résultat.
    let tools: Vec<_> = POSTGRES.iter().copied().chain([("sleep", sleep)]).collect();
    for (last, age, runs) in [
        (None, "now", true),
        (Some("OK 2027-01-03"), "6 days ago", false),
        (Some("OK 2027-01-03"), "8 days ago", true),
        (Some("ECHEC 2027-01-03"), "6 hours ago", false),
        (Some("ECHEC 2027-01-03"), "2 days ago", true),
    ] {
        let sandbox = Sandbox::new("drill", &tools)?;
        sandbox.old("waqf-20200101T030000Z")?;
        let file = sandbox.0.join("backups/restore-check.last");
        if let Some(last) = last {
            fs::write(&file, last)?;
            assert!(Command::new("touch").args(["-d", age]).arg(&file).status()?.success());
        }
        let out = sandbox.backup(&["watch"], &[("WAQF_BACKUP_HOUR", "24"), ("WAQF_APP_PORT", port.as_str())])?;
        assert!(out.status.success(), "un exercice raté n'arrête pas les sauvegardes");
        let ran = String::from_utf8_lossy(&out.stderr).contains("ECHEC de l'exercice");
        assert_eq!(ran, runs, "{last:?} {age}");
        assert!(!runs || fs::read_to_string(&file)?.starts_with("ECHEC 20"), "{last:?} {age}");
    }
    Ok(())
}

const KUBECTL: &str = "echo \"$*\" >> \"$BOX/log\"; case \"$*\" in *' get '*) [ -z \"${DOWN:-}\" ] || exit 1; printf '%s' \"${FOUND:-}\" ;; \
                       *) cat > \"$BOX/sent\" ;; esac";

#[test]
fn ac_p2_t53_secrets_created_once_and_never_shown() -> TestResult {
    let sandbox = Sandbox::new("secrets", &[("kubectl", KUBECTL)])?;
    let out = sandbox.run("create-secrets.sh", &["support"], &[], "")?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let sent: serde_json::Value = serde_json::from_str(&fs::read_to_string(sandbox.0.join("sent"))?)?;
    let data = sent.get("stringData").and_then(|d| d.as_object()).ok_or("stringData")?;
    assert_eq!(data.get("mailbox-support"), Some(&serde_json::json!("")));
    let mut random: Vec<&str> =
        data.iter().filter(|(k, _)| *k != "mailbox-support").filter_map(|(_, v)| v.as_str()).collect();
    let shown =
        format!("{}{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr), sandbox.log());
    assert!(random.iter().all(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()) && !shown.contains(v)));
    random.sort_unstable();
    random.dedup();
    assert_eq!(random.len(), 7, "sept secrets différents");
    // Déjà là, cluster injoignable, usage faux : rien n'est écrit.
    fs::remove_file(sandbox.0.join("sent"))?;
    for (args, env) in [
        (&["support"][..], &[("FOUND", "secret/waqf-secrets")][..]),
        (&["support"], &[("DOWN", "1")]),
        (&["--help"], &[]),
        (&["support", "--mailbox"], &[]),
    ] {
        assert!(!sandbox.run("create-secrets.sh", args, env, "")?.status.success(), "{args:?} {env:?}");
        assert!(!sandbox.0.join("sent").exists(), "{args:?} {env:?}");
    }
    Ok(())
}

#[test]
fn ac_p2_t53_mailbox_password_read_without_echo() -> TestResult {
    let sandbox = Sandbox::new("mailbox", &[("kubectl", KUBECTL)])?;
    let found = [("FOUND", "secret/waqf-secrets")];
    assert!(
        !sandbox.run("create-secrets.sh", &["support", "--mailbox"], &found, "\n")?.status.success(),
        "vide refusé"
    );
    let out = sandbox.run("create-secrets.sh", &["support", "--mailbox"], &found, " p\"a s\\n \n")?;
    assert!(out.status.success());
    // base64 de ` p"a s\n ` : espaces du bord gardés ; barre et lettre, pas un retour à la ligne.
    assert_eq!(fs::read_to_string(sandbox.0.join("sent"))?, "{\"data\":{\"mailbox-support\":\"IHAiYSBzXG4g\"}}");
    assert!(!sandbox.log().contains("IHAi") && !String::from_utf8_lossy(&out.stderr).contains("a s"));
    Ok(())
}
