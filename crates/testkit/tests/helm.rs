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
    let manifest = render(&["updates.check=false"])?;
    for (name, user, expected) in [
        ("folders", 65532, vec![]),
        ("postgres", 999, vec!["superuser_password", "migrator_password", "db_password"]),
        ("restore", 999, vec!["superuser_password"]),
        ("files", 65532, vec![]),
        ("mailboxes", 65532, vec![]),
        ("backup-before-change", 999, vec!["superuser_password"]),
        ("bootstrap", 65532, vec!["superuser_password"]),
        ("migrate", 65532, vec!["migrator_password"]),
        ("read-only-role", 999, vec!["superuser_password", "db_ro_password"]),
        ("app", 65532, vec!["csrf_key", "db_password", "db_ro_password", "ip_hash_key", "reply_key", "mailboxes"]),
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
    assert_eq!(manifest.matches("readOnlyRootFilesystem: true").count(), 13);
    assert_eq!(manifest.lines().filter(|l| l.trim_start().starts_with("image: ")).count(), 13);
    let files = container(&manifest, "files")?;
    assert!(!files.contains("waqf-pg") && !files.contains("name: backups"), "files : ni base ni sauvegardes");
    let mounts = |body: &str| -> Vec<String> {
        body.lines()
            .filter_map(|l| l.trim().strip_prefix("- { name: ")?.split_once(", mount").map(|m| m.0.to_owned()))
            .collect()
    };
    assert_eq!(mounts(&container(&manifest, "mailboxes")?), ["mailbox-secret", "mailboxes", "config"]);
    assert_eq!(manifest.matches("{ name: mailbox-secret, mountPath").count(), 1, "lu par ce seul conteneur");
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
    let policy = manifest
        .split("---")
        .find(|d| d.contains("kind: NetworkPolicy") && !d.contains("waqf-updates"))
        .ok_or("règle réseau absente")?;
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
        "updates.source=\"https://example.org/a/b\"",
        "updates.check=\"non\"",
        "offsite.url=\"http://s3.example.org/copie\"",
        "offsite.url=\"https://s3.example.org/copie\"",
        "offsite.recipient=\"AGE-SECRET-KEY-1\"",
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
        // La copie hors du cluster se fait, sur une machine, avec les outils de Debian.
        if image.starts_with("buildpack-deps:") {
            continue;
        }
        assert!(compose.contains(&format!("image: {image}\n")), "image différente de compose.yaml : {image}");
    }
    for (here, there) in [
        ("pg_hba.conf", "stack/pg_hba.conf"),
        ("10-waqf.sql", "stack/initdb/10-waqf.sql"),
        ("offsite.sh", "stack/offsite.sh"),
    ] {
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
    let moved =
        |l: &&&str| ["listen", "public_origin", "blob_dir", "cluster", "updates_file"].iter().any(|k| l.starts_with(k));
    let stack_config = read("stack/config.toml")?;
    let (mut ours, mut theirs) = (keys(config), keys(&stack_config));
    assert_eq!(ours.iter().filter(moved).count(), 5);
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
    ("pg_dumpall", "[ -n \"${ROLES_EMPTY:-}\" ] || echo 'CREATE ROLE app_rw;'; [ -z \"${ROLES_FAIL:-}\" ]"),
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
    // De quoi effacer : 15 nuits de plus et une sauvegarde d'avant un changement, toutes plus vieilles que l'âge annoncé.
    for day in 10..25 {
        sandbox.old(&format!("waqf-202001{day}T030000Z"))?;
    }
    sandbox.old("avant-changement-20200101T000000Z")?;
    let all = || -> Result<_, Box<dyn Error>> { Ok((sandbox.dumps("waqf-")?, sandbox.dumps("avant-")?)) };
    let before = all()?;
    for failure in ["DUMP_FAIL", "RESTORE_FAIL", "ROLES_FAIL", "ROLES_EMPTY"] {
        for kind in ["now", "before-change", "before-restore"] {
            let env = [(failure, "1"), ("DAYS", "30"), ("WAQF_IMAGE", "nouvelle")];
            assert!(!sandbox.backup(&[kind], &env)?.status.success(), "{failure} {kind}");
            assert_eq!(all()?, before, "{failure} {kind} : rien d'ajouté, rien d'effacé");
        }
    }
    assert!(sandbox.backup(&["now"], &[("DAYS", "30")])?.status.success());
    assert!(sandbox.dumps("")?.iter().all(|name| !name.contains("-2020")), "réussie, elle efface les trop vieilles");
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
    // Une sauvegarde d'avant un changement, toute fraîche, ne remplace pas celle de la nuit.
    early.old("avant-changement-20200102T030000Z")?;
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
    let mut random: Vec<&str> = data.values().filter_map(|v| v.as_str()).collect();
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
        (&["support", "--mailbox", "reply_key"], &[]),
        (&["support", "--mailbox", "mailbox-a/b"], &[]),
        (&["support", "--mailbox", "mailbox-a"], &[("DOWN", "1")]),
    ] {
        assert!(!sandbox.run("create-secrets.sh", args, env, "")?.status.success(), "{args:?} {env:?}");
        assert!(!sandbox.0.join("sent").exists(), "{args:?} {env:?}");
    }
    Ok(())
}

#[test]
fn ac_p2_t53_mailbox_password_read_without_echo() -> TestResult {
    let sandbox = Sandbox::new("mailbox", &[("kubectl", KUBECTL)])?;
    let args = ["support", "--mailbox", "mailbox-ventes.fr"];
    let found = [("FOUND", "secret/waqf-secrets-mailboxes")];
    for typed in ["", "\n\n", "un\n", "un\ndeux\n", " un\n un\n", "un \nun \n"] {
        assert!(!sandbox.run("create-secrets.sh", &args, &found, typed)?.status.success(), "refusé : {typed:?}");
        assert!(!sandbox.0.join("sent").exists(), "{typed:?}");
    }
    // La première boîte crée le Secret ; les suivantes s'y ajoutent, sans toucher aux autres mots de passe.
    let new = "{\"apiVersion\":\"v1\",\"kind\":\"Secret\",\"metadata\":{\"name\":\"waqf-secrets-mailboxes\"},\
               \"data\":{\"mailbox-ventes.fr\":\"cCJhIHNcbg==\"}}\n";
    for (env, verb, expected) in [
        (&[][..], "create -f -", new),
        (
            &found,
            "patch secret waqf-secrets-mailboxes --type merge",
            "{\"data\":{\"mailbox-ventes.fr\":\"cCJhIHNcbg==\"}}\n",
        ),
    ] {
        // base64 de `p"a s\n` : barre et lettre, pas un retour à la ligne.
        let out = sandbox.run("create-secrets.sh", &args, env, "p\"a s\\n\np\"a s\\n\n")?;
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(fs::read_to_string(sandbox.0.join("sent"))?, expected);
        assert!(sandbox.log().contains(verb), "{}", sandbox.log());
        let shown = format!("{}{:?}", sandbox.log(), out);
        assert!(!shown.contains("cCJh") && !shown.contains("a s"), "{shown}");
    }
    Ok(())
}

/// P2-T53d : ce que Kubernetes range dans un Secret monté en dossier (liens symboliques, remplacés d'un coup) arrive à l'application en
/// vrais fichiers, qu'elle accepte ; un mot de passe changé ou retiré suit, sans redémarrer.
#[test]
fn ac_p2_t53_mailbox_passwords_follow_the_secret() -> TestResult {
    let sandbox = Sandbox::new("boites", &[])?;
    let (from, to) = (sandbox.0.join("from"), sandbox.0.join("run/mailboxes"));
    fs::create_dir_all(&from)?;
    fs::create_dir_all(&to)?;
    // Comme kubelet : un dossier daté, `..data` vers lui, et un lien par nom ; l'ancien dossier disparaît après l'échange.
    let version = std::cell::Cell::new(0);
    let publish = |keys: &[(&str, &str)]| -> TestResult {
        let (old, new) = (format!("..{}", version.get()), format!("..{}", version.get() + 1));
        version.set(version.get() + 1);
        fs::create_dir(from.join(&new))?;
        for (key, value) in keys {
            fs::write(from.join(&new).join(key), value)?;
            let _ = std::os::unix::fs::symlink(format!("..data/{key}"), from.join(key));
        }
        std::os::unix::fs::symlink(&new, from.join("..data_tmp"))?;
        fs::rename(from.join("..data_tmp"), from.join("..data"))?;
        let _ = fs::remove_dir_all(from.join(old));
        Ok(())
    };
    let mut child = Command::new("bash")
        .arg(deploy().join("helm/waqf/files/mailboxes.sh"))
        .envs([("WAQF_FROM", &from), ("WAQF_TO", &to)])
        .env("WAQF_WATCH_SECONDS", "0.1")
        .stderr(Stdio::piped())
        .spawn()?;
    let read = |name: &str| -> Option<String> {
        // Les contrôles de l'application (`mail::secret`) : ni lien, ni fichier ouvert à tous.
        let meta = fs::symlink_metadata(to.join(name)).ok()?;
        assert!(meta.is_file() && meta.permissions().mode() & 0o7 == 0, "{name} : {meta:?}");
        fs::read_to_string(to.join(name)).ok()
    };
    let until = |what: &str, done: &dyn Fn() -> bool| -> TestResult {
        for _ in 0..100 {
            if done() {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        Err(format!("jamais vu : {what}").into())
    };
    // Aucun mot de passe : l'application démarre quand même.
    until("prêt", &|| to.join(".ready").exists())?;
    publish(&[
        ("mailbox-support", "un"),
        ("mailbox-ventes.fr", "deux"),
        ("avant.mailbox-support", "x"),
        ("reply_key", "y"),
    ])?;
    until("deux boîtes", &|| {
        read("mailbox-support").is_some() && read("mailbox-ventes.fr").as_deref() == Some("deux")
    })?;
    assert_eq!(fs::read_dir(&to)?.count(), 3, "rien d'autre que les deux boîtes et `.ready`");
    assert_eq!(fs::metadata(to.join("mailbox-support"))?.permissions().mode() & 0o777, 0o600);
    publish(&[("mailbox-support", "trois")])?;
    until("changé et retiré", &|| {
        read("mailbox-support").as_deref() == Some("trois") && !to.join("mailbox-ventes.fr").exists()
    })?;
    assert!(child.try_wait()?.is_none(), "toujours en marche");
    child.kill()?;
    child.wait()?;
    Ok(())
}

const OFFSITE: [&str; 3] = [
    "offsite.url=\"https://s3.example.org:9000/copie\"",
    "offsite.region=\"nl-ams\"",
    "offsite.recipient=\"age1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq\"",
];

/// Copie hors du cluster (P2-T53b2) : éteinte au départ ; allumée, un pod à part sort vers le Web, jamais celui de l'application.
#[test]
fn ac_p2_t53_offsite_runs_apart_from_the_application() -> TestResult {
    let off = render(&["updates.check=false"])?;
    assert!(!off.contains("kind: CronJob") && container(&off, "backup")?.contains("WAQF_OFFSITE, value: \"false\""));
    let on = render(&[&OFFSITE[..], &["updates.check=false"]].concat())?;
    let documents = |kind: &str| -> Vec<&str> {
        on.split("\n---\n").filter(|d| d.lines().any(|l| l == format!("kind: {kind}"))).collect()
    };
    let ports = |policy: &str| -> Vec<String> {
        policy
            .lines()
            .filter_map(|l| l.trim().strip_prefix("- { port: ")?.split_once(',').map(|p| p.0.to_owned()))
            .collect()
    };
    let policies = documents("NetworkPolicy");
    let (apart, main): (Vec<&str>, Vec<&str>) =
        policies.into_iter().partition(|p| p.contains("kubernetes.io/name: waqf-offsite"));
    assert_eq!(main.iter().flat_map(|p| ports(p)).collect::<Vec<_>>(), ["465", "587", "993", "53", "53"]);
    assert_eq!(apart.iter().flat_map(|p| ports(p)).collect::<Vec<_>>(), ["443", "9000", "53", "53"]);
    assert!(!apart.concat().contains("ingress:"), "rien n'entre");
    let job = documents("CronJob").concat();
    for line in [
        "schedule: \"17 3 * * *\"",
        "concurrencyPolicy: Forbid",
        "automountServiceAccountToken: false",
        "runAsNonRoot: true",
        "runAsUser: 65532",
        "allowPrivilegeEscalation: false",
        "readOnlyRootFilesystem: true",
        "capabilities: { drop: [ALL] }",
        "seccompProfile: { type: RuntimeDefault }",
        "- topologyKey: kubernetes.io/hostname",
        "- { name: backups, mountPath: /backups, readOnly: true }",
        "- { name: files, mountPath: /files, readOnly: true }",
    ] {
        assert!(job.lines().any(|l| l.trim() == line), "{line}");
    }
    assert_eq!(secrets(&job), ["access_key", "secret_key"]);
    assert!(job.contains("@sha256:") && !job.contains("waqf-pg"), "image épinglée, aucun accès à la base");
    // L'application repart de préférence près d'une copie en cours, sans perdre l'affinité réglée.
    let zone =
        "affinity={\"nodeAffinity\":{\"requiredDuringSchedulingIgnoredDuringExecution\":{\"nodeSelectorTerms\":[]}}}";
    let near = render(&[&OFFSITE[..], &[zone]].concat())?;
    let pod = near.split("kind: StatefulSet").nth(1).and_then(|s| s.split("initContainers:").next()).ok_or("pod")?;
    assert!(
        pod.contains("weight: 100")
            && pod.contains("kubernetes.io/name: waqf-offsite")
            && pod.contains("nodeAffinity:")
    );
    // Le Service et la règle du pod de l'application ne doivent pas prendre celui-ci.
    assert_eq!(job.matches("kubernetes.io/name: waqf\n").count(), 1, "voisin de l'application, sans porter son nom");
    assert!(container(&on, "backup")?.contains("WAQF_OFFSITE, value: \"true\""));
    let kept = |name: &str| -> Result<String, Box<dyn Error>> {
        Ok(read(name)?.split("readonly KEPT=\"").nth(1).and_then(|s| s.split('"').next()).ok_or("KEPT")?.to_owned())
    };
    assert_eq!(kept("helm/waqf/files/backup.sh")?, kept("stack/offsite.sh")?, "même règle des fichiers gardés");
    let erased = |name: &str| {
        read(name)?.lines().find(|l| l.starts_with("readonly ERASED=")).map(str::to_owned).ok_or("ERASED".into())
    };
    let erased: [Result<String, Box<dyn Error>>; 2] = ["helm/waqf/files/backup.sh", "stack/offsite.sh"].map(erased);
    let [cluster, server] = erased;
    assert_eq!(cluster?, server?, "même règle des personnes effacées");
    Ok(())
}

/// Recherche des versions (P2-T53e) : un pod à part, qui ne voit qu'un dossier vide au départ ; celui de l'application ne sort pas plus.
#[test]
fn ac_p2_t53_updates_looked_for_apart_from_the_application() -> TestResult {
    let off = render(&["updates.check=false"])?;
    assert!(!off.contains("kind: CronJob") && !off.contains("updates_file") && !off.contains("name: waqf-updates"));
    let on = render(&[])?;
    let of = |kind: &str, name: &str| -> Result<String, Box<dyn Error>> {
        let found = on
            .split("\n---\n")
            .find(|d| d.contains(&format!("kind: {kind}\n")) && d.contains(&format!("\n  name: {name}\n")));
        Ok(found.ok_or(format!("{kind} {name} absent"))?.to_owned())
    };
    let job = of("CronJob", "waqf-updates")?;
    for line in [
        "schedule: \"41 3 * * *\"",
        "concurrencyPolicy: Forbid",
        "automountServiceAccountToken: false",
        "runAsNonRoot: true",
        "runAsUser: 65532",
        "allowPrivilegeEscalation: false",
        "readOnlyRootFilesystem: true",
        "capabilities: { drop: [ALL] }",
        "seccompProfile: { type: RuntimeDefault }",
        "- topologyKey: kubernetes.io/hostname",
        "- { name: files, mountPath: /updates, subPath: updates }",
        "- { name: SOURCE, value: \"salam-islam/waqf-support\" }",
    ] {
        assert!(job.lines().any(|l| l.trim() == line), "{line}");
    }
    assert!(!job.contains("secretName") && !job.contains("waqf-pg") && !job.contains("backups"), "{job}");
    assert_eq!(job.matches("claimName").count(), 1);
    assert!(job.contains("@sha256:") && job.matches("kubernetes.io/name: waqf\n").count() == 1, "sans porter son nom");
    let policy = of("NetworkPolicy", "waqf-updates")?;
    let open: Vec<&str> = policy.lines().map(str::trim).filter(|l| l.contains("port:")).collect();
    assert_eq!(
        open,
        ["- { port: 443, protocol: TCP }", "- { port: 53, protocol: UDP }", "- { port: 53, protocol: TCP }"]
    );
    assert!(policy.contains("policyTypes: [Ingress, Egress]") && !policy.contains("ingress:"), "rien n'entre");
    // Écrit là où l'application le relit.
    assert!(on.contains("updates_file = \"/var/lib/waqf/files/updates/versions\""));
    assert!(container(&on, "app")?.contains("mountPath: /var/lib/waqf/files }"));
    assert!(on.contains("cluster = { namespace = \"default\", secret = \"waqf-secrets\" }"));
    // Copie de l'organisation, et image prise dans un autre registre.
    let own = render(&["image.repository=\"ghcr.io/autre-asso/support\""])?;
    let both = |text: &str| {
        text.contains("{ name: SOURCE, value: \"autre-asso/support\" }")
            && text.contains("{ name: WAQF_SOURCE, value: \"ghcr.io/autre-asso/support\" }")
    };
    assert!(both(&own), "l'application et la vérification");
    // Le même nom sur GitHub peut être à n'importe qui : jamais deviné.
    for mirror in ["registre.example.org/outils/support", "outils/support"] {
        let mirror = format!("image.repository=\"{mirror}\"");
        let refused = helm(&[&BASE[..], &[mirror.as_str()]].concat())?;
        assert!(!refused.status.success() && String::from_utf8_lossy(&refused.stderr).contains("updates.source"));
        assert!(both(&render(&[&mirror, "updates.source=\"autre-asso/support\""])?));
        assert!(
            !render(&[&mirror, "updates.check=false"])?.contains("WAQF_SOURCE"),
            "personne ne cherche : rien à dire"
        );
    }
    // Mêmes titres de version que sur une machine.
    let title = |text: &str| text.lines().find(|l| l.starts_with("readonly TITLE=")).map(str::to_owned);
    assert_eq!(title(&read("helm/waqf/files/updates.sh")?), title(&read("stack/update.sh")?));
    Ok(())
}

/// GitHub, vu par `curl` : la liste de `main`, et les étiquettes publiées (`$TAGS`).
const GITHUB: &str = r#"
echo "$*" >> "$BOX/log"
url=${!#}
while (($# > 1)); do [[ $1 != --output ]] || to=$2; shift; done
case $url in
https://raw.githubusercontent.com/autre-asso/support/main/docs/VERSIONS.md) [[ -z "${DOWN:-}" ]] || exit 22; cat "$BOX/list" > "$to" ;;
https://raw.githubusercontent.com/autre-asso/support/v*/docs/VERSIONS.md)
  tag=${url#*support/v}; tag=${tag%%/*}
  if [[ " $TAGS " == *" $tag "* ]]; then echo -n 200; else echo -n "${ELSE:-404}"; fi ;;
*) exit 9 ;;
esac"#;

#[test]
fn ac_p2_t53_updates_list_left_for_the_application() -> TestResult {
    let sandbox = Sandbox::new("versions", &[("curl", GITHUB)])?;
    let list =
        "# Versions\n\n## 0.9.0 (x)\n- **Sécurité** : non.\n\n## 0.11.0 (x)\n\n## 0.10.0 (x)\n- **Sécurité** : oui.\n";
    fs::write(sandbox.0.join("list"), list)?;
    let out = sandbox.0.join("out");
    let folder = out.display().to_string();
    let run = |env: &[(&str, &str)]| {
        let base = [("SOURCE", "autre-asso/support"), ("OUT", folder.as_str())];
        sandbox.run("waqf/files/updates.sh", &[], &[&base[..], env].concat(), "")
    };
    let refused = run(&[("TAGS", "0.10.0")])?;
    assert!(String::from_utf8_lossy(&refused.stderr).contains("pas encore démarré"), "{refused:?}");
    fs::create_dir(&out)?;
    // La plus récente publiée, même si la liste n'est pas dans l'ordre.
    let done = run(&[("TAGS", "0.9.0 0.10.0")])?;
    assert!(done.status.success(), "{done:?}");
    assert_eq!(fs::read_to_string(out.join("versions"))?, format!("publiee 0.10.0\n{list}"));
    assert_eq!(fs::read_dir(&out)?.count(), 1, "aucun reste");
    // Panne : la dernière liste reste en place, et l'échec se voit.
    for env in [[("TAGS", "0.10.0"), ("DOWN", "1")], [("TAGS", ""), ("ELSE", "404")], [("TAGS", ""), ("ELSE", "500")]] {
        assert!(!run(&env)?.status.success(), "{env:?}");
        assert!(fs::read_to_string(out.join("versions"))?.starts_with("publiee 0.10.0\n"), "{env:?}");
    }
    fs::write(sandbox.0.join("list"), "rien\n")?;
    assert!(!run(&[("TAGS", "0.10.0")])?.status.success());
    assert!(sandbox.log().lines().all(|l| l.contains("--proto =https --proto-redir =https")), "{}", sandbox.log());
    Ok(())
}

/// Un stockage S3 et le site de l'outil de chiffrement : `age` arrive par le réseau, comme en vrai.
const CURL: &str = r#"
echo "curl $*" >> "$BOX/log"
[[ " $* " != *' --config - '* ]] || cat >> "$BOX/stdin"
url=${!#}
while (($# > 1)); do
  case $1 in
  --request) echo -n "${PROBE_CODE:-403}"; exit 0 ;;
  --upload-file) from=$2 ;;
  --dump-header) headers=$2 ;;
  --output) to=$2 ;;
  esac
  shift
done
if [[ $url == */age.tgz ]]; then cp "$BOX/age.tgz" "$to"; exit; fi
to="$BOX/far/${url#https://s3.example.org/copie/}"
mkdir -p "${to%/*}"
cp "$from" "$to"
printf 'x-amz-version-id: v1\r\n' > "$headers""#;
const AGE: &str = "#!/bin/bash\n{ echo age-encryption.org/v1; cat; } > \"$5\"\n";

/// La sauvegarde (`backup.sh watch`) et la copie (`offsite-job.sh`) ne se parlent que par le disque des sauvegardes.
#[test]
fn ac_p2_t53_offsite_copy_leaves_without_the_database() -> TestResult {
    let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"; // empreinte de « abc »
    let psql = "case \"$*\" in *' -c'*|*Xc*) echo t ;; *) [ -z \"${PSQL_FAIL:-}\" ] || exit 1; cat > \"$BOX/asked\"; echo 'days 90'; \
                cat \"$BOX/kept\"; echo fin ;; esac";
    let sandbox = Sandbox::new("offsite", &[("curl", CURL), ("psql", psql)])?;
    let root = &sandbox.0;
    // L'archive de l'outil, telle que publiée.
    fs::create_dir_all(root.join("age"))?;
    fs::write(root.join("age/age"), AGE)?;
    fs::set_permissions(root.join("age/age"), fs::Permissions::from_mode(0o755))?;
    assert!(Command::new("tar").current_dir(root).args(["czf", "age.tgz", "age/age"]).status()?.success());
    let sum = Command::new("sha256sum").arg(root.join("age.tgz")).output()?.stdout;
    let sum = String::from_utf8(sum)?.split(' ').next().ok_or("empreinte")?.to_owned();
    let night = Command::new("date").args(["-u", "+waqf-%Y%m%dT%H%M%SZ"]).output()?.stdout;
    let night = String::from_utf8(night)?.trim().to_owned();
    sandbox.old(&night)?;
    let erased = "contact 0190a8f0-0000-7000-8000-0000000000c1";
    fs::write(root.join("kept"), format!("file {sha}\n{erased}\n"))?;
    let blob = root.join("blobs/sha256/ba/78");
    fs::create_dir_all(&blob)?;
    fs::write(blob.join(sha), "abc")?;
    fs::create_dir_all(root.join("etc"))?;
    fs::create_dir_all(root.join("tmp"))?;
    fs::create_dir_all(root.join("keys"))?;
    fs::write(root.join("keys/access_key"), "CLE")?;
    fs::write(root.join("keys/secret_key"), "tres-secret")?;
    fs::copy(deploy().join("helm/waqf/files/offsite-job.sh"), root.join("etc/offsite-job.sh"))?;
    fs::copy(deploy().join("helm/waqf/files/offsite.sh"), root.join("etc/offsite.sh"))?;
    let path = |name: &str| root.join(name).display().to_string();
    let (offsite, keys, list) = (path("tmp/offsite.env"), path("keys"), path("backups/kept.list"));
    let blobs = path("blobs");
    let copy = |extra: &[(&str, &str)]| {
        let recipient = format!("age1{}", "q".repeat(58));
        let mut env = vec![
            ("URL", "https://s3.example.org/copie"),
            ("REGION", "nl-ams"),
            ("RECIPIENT", recipient.as_str()),
            ("AGE_URL", "https://github.example/age.tgz"),
            ("AGE_SHA256", sum.as_str()),
            ("WAQF_OFFSITE", offsite.as_str()),
            ("WAQF_KEYS", keys.as_str()),
            ("WAQF_KEPT_LIST", list.as_str()),
            ("WAQF_BLOBS", blobs.as_str()),
            ("WAQF_LIST_WAIT_SECONDS", "20"),
        ];
        env.extend(extra);
        sandbox.run(&path("etc/offsite-job.sh"), &[], &env, "")
    };
    let said = |out: &Output| String::from_utf8_lossy(&[&out.stdout[..], &out.stderr[..]].concat()).into_owned();
    // Application jamais démarrée avec ce réglage.
    let out = copy(&[])?;
    assert!(!out.status.success() && said(&out).contains("pas encore démarré"), "{}", said(&out));

    let mut watch = Command::new("bash")
        .arg(deploy().join("helm/waqf/files/backup.sh"))
        .arg("watch")
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", root.join("bin").display()))
        .env("BOX", root)
        .env("WAQF_BACKUPS", root.join("backups"))
        .env("WAQF_SUPERUSER_SECRET", root.join("secret"))
        .env("WAQF_BACKUP_HOUR", "24")
        .env("WAQF_APP_PORT", "1")
        .env("WAQF_OFFSITE", "true")
        .spawn()?;
    for _ in 0..50 {
        if root.join("backups/offsite").exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let results = (|| -> Result<[Output; 5], Box<dyn Error>> {
        let forged = copy(&[("AGE_SHA256", &"0".repeat(64))])?;
        let greedy = copy(&[("PROBE_CODE", "204")])?;
        // La base nomme une personne effacée, la liste a disparu.
        let forgetful = copy(&[])?;
        fs::write(root.join("blobs/erasures.list"), format!("{erased} signature\n"))?;
        Ok([forged, greedy, forgetful, copy(&[])?, copy(&[])?])
    })();
    let stopped = Command::new("kill").arg(watch.id().to_string()).status()?.success() && watch.wait()?.success();
    let [forged, greedy, forgetful, first, second] = results?;
    assert!(stopped, "arrêt propre pendant l'attente");
    assert!(!forged.status.success() && said(&forged).contains("n'a pas l'empreinte attendue"), "{}", said(&forged));
    assert!(!greedy.status.success() && said(&greedy).contains("trop de droits"), "{}", said(&greedy));
    assert!(
        !forgetful.status.success() && said(&forgetful).contains("1 personne(s) effacée(s)"),
        "{}",
        said(&forgetful)
    );
    assert!(first.status.success(), "{}", said(&first));
    assert!(second.status.success() && said(&second).contains("0 fichier(s) en 0 paquet(s)"), "{}", said(&second));
    assert!(root.join(format!("far/db/{night}.dump.age")).is_file() && root.join("far/files").is_dir());
    let inventory = fs::read_dir(root.join("far/inventory"))?.next().ok_or("inventaire")??.path();
    let inventory = fs::read_to_string(inventory)?;
    assert!(inventory.contains(&format!("dump {night}.dump\nfile {sha}\nerased {erased} signature\n")), "{inventory}");
    let log = sandbox.log();
    assert_eq!(log.matches("--request GET").count(), 2, "clé essayée jusqu'à la réussite, puis plus");
    // Le téléchargement refusé n'est jamais gardé ; le bon sert ensuite sans réseau.
    assert_eq!(log.matches("github.example/age.tgz").count(), 2, "{log}");
    assert!(!log.contains("tres-secret") && !said(&first).contains("tres-secret"));
    assert!(fs::read_to_string(root.join("asked"))?.contains("UNION SELECT raw_sha256"));
    let mode = |name: &str| -> Result<u32, Box<dyn Error>> {
        Ok(fs::metadata(root.join("backups").join(name))?.permissions().mode() & 0o777)
    };
    assert_eq!((mode("")?, mode("offsite")?), (0o750, 0o770));
    assert_eq!(
        (mode(&format!("{night}.dump"))?, mode("kept.list")?),
        (0o640, 0o640),
        "lisibles par le groupe, sans plus"
    );

    // Contrôle : copie réglée, elle compte ; trop vieille ou jamais faite, elle échoue.
    let on = [("WAQF_OFFSITE", "true")];
    assert!(sandbox.backup(&["check"], &on)?.status.success());
    let last = root.join("backups/offsite/last-ok");
    assert!(Command::new("touch").args(["-d", "2 days ago"]).arg(&last).status()?.success());
    assert!(!sandbox.backup(&["check"], &on)?.status.success() && sandbox.backup(&["check"], &[])?.status.success());
    // Conteneur `backup` arrêté : la copie le dit au lieu d'attendre toujours.
    let out = copy(&[("WAQF_LIST_WAIT_SECONDS", "2")])?;
    assert!(!out.status.success() && said(&out).contains("ne répond pas"), "{}", said(&out));
    Ok(())
}

#[test]
fn ac_p2_t53_offsite_key_kept_apart_and_never_shown() -> TestResult {
    let sandbox = Sandbox::new("offsite-key", &[("kubectl", KUBECTL)])?;
    let run =
        |env: &[(&str, &str)], input: &str| sandbox.run("create-secrets.sh", &["support", "--offsite"], env, input);
    for bad in ["\n", "CLE\n\n", "CLE\nun\"deux\n"] {
        assert!(!run(&[], bad)?.status.success() && !sandbox.0.join("sent").exists(), "{bad:?}");
    }
    for (env, expected) in [
        (&[][..], "{\"apiVersion\":\"v1\",\"kind\":\"Secret\",\"metadata\":{\"name\":\"waqf-offsite\"},"),
        (&[("FOUND", "secret/waqf-offsite")], "{"),
    ] {
        let out = run(env, "CLE\nse/cr+et=\n")?;
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let sent = fs::read_to_string(sandbox.0.join("sent"))?;
        assert_eq!(
            sent.trim_end(),
            format!("{expected}\"stringData\":{{\"access_key\":\"CLE\",\"secret_key\":\"se/cr+et=\"}}}}")
        );
        assert!(!sandbox.log().contains("se/cr") && !String::from_utf8_lossy(&out.stderr).contains("se/cr"));
    }
    Ok(())
}

/// Sauvegarde du jour pas encore faite, ou dossier créé par Kubernetes : la copie attend, les sauvegardes continuent.
#[test]
fn ac_p2_t53_offsite_never_gets_in_the_way_of_backups() -> TestResult {
    // `sleep` s'arrête au premier tour ; PostgreSQL répond, l'application n'écoute pas.
    let tools: Vec<_> = POSTGRES.iter().copied().chain([("sleep", "kill -TERM $PPID")]).collect();
    let on = |hour: &'static str| [("WAQF_OFFSITE", "true"), ("WAQF_APP_PORT", "1"), ("WAQF_BACKUP_HOUR", hour)];
    let sandbox = Sandbox::new("offsite-wait", &tools)?;
    sandbox.old("waqf-20200101T030000Z")?;
    let backups = sandbox.0.join("backups");
    fs::create_dir_all(backups.join("offsite"))?;
    fs::write(backups.join("offsite/ask"), "")?;
    assert!(sandbox.backup(&["watch"], &on("0"))?.status.success());
    assert!(!backups.join("kept.list").exists(), "la sauvegarde du jour manque encore");
    let restoring = [&on("24")[..], &[("DAYS", "waqf-restauration essai waqf-20200101T030000Z.dump 1")]].concat();
    assert!(sandbox.backup(&["watch"], &restoring)?.status.success());
    assert!(!backups.join("kept.list").exists(), "restauration pas confirmée");
    assert!(sandbox.backup(&["watch"], &on("24"))?.status.success());
    assert!(fs::read_to_string(backups.join("kept.list"))?.starts_with("dump waqf-20200101T030000Z.dump\n"));
    // Un dossier impossible à préparer (ici, un fichier à sa place) se dit et n'arrête rien.
    fs::remove_dir_all(backups.join("offsite"))?;
    fs::write(backups.join("offsite"), "")?;
    let out = sandbox.backup(&["now"], &on("0"))?;
    assert!(out.status.success() && String::from_utf8_lossy(&out.stderr).contains("impossible à préparer"));
    assert_eq!(sandbox.dumps("waqf-2")?.len(), 2);
    Ok(())
}

#[test]
fn ac_p2_t53_offsite_name_fits_a_cronjob() -> TestResult {
    let chart = deploy().join("helm/waqf").canonicalize()?;
    let name = "a".repeat(53);
    let mut command = Command::new("docker");
    command.args(["run", "--rm", "--network", "none", "--volume", &format!("{}:/chart:ro", chart.display()), HELM]);
    command.args(["template", &name, "/chart", "--kube-version", "1.33.0"]);
    for setting in BASE.iter().chain(&OFFSITE) {
        command.args(["--set-json", setting]);
    }
    let out = String::from_utf8(command.output()?.stdout)?;
    let names: Vec<&str> = out
        .split("kind: CronJob")
        .skip(1)
        .filter_map(|job| job.lines().find_map(|l| l.strip_prefix("  name: ")))
        .collect();
    assert_eq!(names.len(), 2);
    for (name, end) in names.iter().zip(["-offsite", "-updates"]) {
        assert!(name.len() <= 52 && name.ends_with(end), "{name}");
    }
    Ok(())
}
