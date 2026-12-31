//! Image Docker de production (P0-T9a1). Ces tests exigent Docker et l'image déjà construite : ils ne tournent pas
//! avec `just test` (profil nextest par défaut) mais avec `just image` et le job CI `image` (profil nextest `image`).
//! L'image testée est `$WAQF_IMAGE`, sinon `waqf-app:test`. Le test de la pile de staging (P0-T9b2) exige aussi
//! `docker compose` et `curl`, et tire les images de Caddy et de PostgreSQL.

use std::error::Error;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::Command;
use std::thread::sleep;
use std::time::Duration;

use domain::limits::MIB;

type TestResult = Result<(), Box<dyn Error>>;

/// Taille maximale de l'image sur disque, décompressée (`docker image inspect`, champ `Size`), critère de P0-T9a.
const IMAGE_MAX_BYTES: usize = 100 * MIB;
/// Attente maximale du démarrage : 50 essais espacés de 200 ms.
const HEALTH_ATTEMPTS: u32 = 50;
/// Services de `deploy/stack/compose.yaml` qui exécutent l'image de l'application.
const APP_SERVICES_OVERRIDE: [&str; 4] = ["app", "migrate", "bootstrap", "render"];

fn image() -> String {
    std::env::var("WAQF_IMAGE").unwrap_or_else(|_| "waqf-app:test".to_owned())
}

/// Lance `docker` et renvoie sa sortie standard, ou une erreur avec sa sortie d'erreur.
fn docker(args: &[&str]) -> Result<String, Box<dyn Error>> {
    let out = Command::new("docker").args(args).output()?;
    if !out.status.success() {
        return Err(format!("docker {args:?} : {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

/// Conteneur supprimé à la fin du test, même en cas d'échec.
struct Container(String);

impl Drop for Container {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "--force", &self.0]).output();
    }
}

/// Dossier de test supprimé à la fin, même en cas d'échec.
struct DirGuard(std::path::PathBuf);

impl Drop for DirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Réponse brute de `GET /healthz`, ou `None` si le serveur ne répond pas encore.
fn get_healthz(addr: SocketAddr) -> Option<String> {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(1)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    stream.write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").ok()?;
    let mut response = String::new();
    stream.read_to_string(&mut response).ok()?;
    Some(response)
}

#[test]
fn ac_p0_t9a_image_runs_as_non_root() -> TestResult {
    let image = image();
    let user = docker(&["image", "inspect", "--format", "{{.Config.User}}", &image])?;
    let uid: u32 =
        user.split(':').next().unwrap_or("").parse().map_err(|_| format!("USER non numérique : {user:?}"))?;
    assert_ne!(uid, 0, "l'image déclare l'utilisateur root");

    // Lancé comme en production (OPERATIONS §2) : système de fichiers en lecture seule, aucune capacité Linux.
    let dir = std::env::temp_dir().join(format!("waqf-image-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    std::fs::write(
        dir.join("config.toml"),
        // Base absente (socket inexistant) : le service démarre quand même, `/readyz` répond 503.
        "listen = \"0.0.0.0:8080\"\npublic_origin = \"http://localhost:8080\"\nclient_ip = \"peer\"\nlog_level = \"info\"\n\
         conversation_prefix = \"WS\"\ndatabase_url = \"postgres:///waqf?host=/run/postgresql&user=app_rw\"\n",
    )?;
    let volume = format!("{}:/etc/waqf:ro", dir.display());
    let csrf = format!("WAQF_CSRF_KEY={}", "ab".repeat(32));
    let ip_hash = format!("WAQF_IP_HASH_KEY={}", "ef".repeat(32));
    let flags = "run --detach --read-only --cap-drop ALL --security-opt no-new-privileges --publish 127.0.0.1::8080";
    let mut args: Vec<&str> = flags.split_whitespace().collect();
    args.extend(["--volume", &volume, "--env", &csrf, "--env", &ip_hash, &image]);
    let id = docker(&args)?;
    let container = Container(id);

    let port = docker(&["port", &container.0, "8080/tcp"])?;
    let addr: SocketAddr = port.lines().next().unwrap_or("").parse()?;
    let mut healthy = false;
    for _ in 0..HEALTH_ATTEMPTS {
        if get_healthz(addr).is_some_and(|r| r.starts_with("HTTP/1.1 200")) {
            healthy = true;
            break;
        }
        sleep(Duration::from_millis(200));
    }
    let logs = || docker(&["logs", &container.0]).unwrap_or_default();
    assert!(healthy, "/healthz ne répond pas 200 ; journaux :\n{}", logs());

    // Utilisateur réel de chaque processus du conteneur, vu depuis l'hôte.
    let top = docker(&["top", &container.0, "-o", "pid,uid,comm"])?;
    let uids: Vec<&str> = top.lines().skip(1).filter_map(|l| l.split_whitespace().nth(1)).collect();
    assert!(!uids.is_empty(), "aucun processus : {top}");
    assert!(uids.iter().all(|u| *u != "0"), "un processus tourne en root : {top}");
    drop(container);
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

/// P2-T51 : l'image porte le numéro donné à sa construction ; vide ici, où aucun n'est donné.
#[test]
fn ac_p2_t51_image_carries_its_version() -> TestResult {
    let env = docker(&["image", "inspect", "--format", "{{json .Config.Env}}", &image()])?;
    assert!(env.contains("\"WAQF_VERSION=\""), "{env}");
    Ok(())
}

#[test]
fn ac_p0_t9a_image_under_100mib() -> TestResult {
    let size: usize = docker(&["image", "inspect", "--format", "{{.Size}}", &image()])?.parse()?;
    assert!(size > 0 && size < IMAGE_MAX_BYTES, "image de {} Mio, plafond {} Mio", size / MIB, IMAGE_MAX_BYTES / MIB);
    Ok(())
}

/// Pile de staging lancée par le test, arrêtée et effacée (volumes compris) à la fin, même en cas d'échec.
struct Stack {
    project: String,
    files: Vec<String>,
    env: Vec<(String, String)>,
}

impl Stack {
    fn compose(&self, args: &[&str]) -> std::io::Result<std::process::Output> {
        let mut command = Command::new("docker");
        command.args(["compose", "--project-name", &self.project]);
        for file in &self.files {
            command.args(["--file", file]);
        }
        command.envs(self.env.iter().map(|(k, v)| (k, v))).args(args).output()
    }

    /// Sortie standard d'une commande `docker compose` qui doit réussir.
    fn ok(&self, args: &[&str]) -> Result<String, Box<dyn Error>> {
        let out = self.compose(args)?;
        if !out.status.success() {
            return Err(format!("docker compose {args:?} : {}", String::from_utf8_lossy(&out.stderr)).into());
        }
        Ok(String::from_utf8(out.stdout)?.trim().to_owned())
    }
}

impl Drop for Stack {
    fn drop(&mut self) {
        let _ = self.compose(&["down", "--volumes", "--timeout", "5"]);
    }
}

fn free_port() -> Result<u16, Box<dyn Error>> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

/// Image de PostgreSQL de la pile : elle a un shell, contrairement à celle de l'application.
fn postgres_image() -> Result<&'static str, Box<dyn Error>> {
    let compose = include_str!("../../../deploy/stack/compose.yaml");
    let mut images = compose.lines().filter_map(|line| line.trim().strip_prefix("image: "));
    Ok(images.find(|image| image.starts_with("postgres:")).ok_or("image de PostgreSQL")?)
}

/// Mêmes droits que sur le serveur (`setup-server.sh` : `root:10999`, 0440) : l'application refuse un secret que d'autres
/// peuvent lire. Par un conteneur, car le test n'est pas root ; l'image est celle de PostgreSQL, déjà utile à la pile.
fn lock_secrets(secrets: &std::path::Path) -> TestResult {
    let postgres = postgres_image()?;
    let mount = format!("{}:/secrets", secrets.display());
    let lock = "chown 0:10999 /secrets/* && chmod 0440 /secrets/*";
    docker(&["run", "--rm", "--volume", &mount, "--entrypoint", "sh", postgres, "-c", lock])?;
    Ok(())
}

/// La pile de `deploy/stack/compose.yaml` avec l'image testée, des secrets jetables et des ports libres ; rend aussi
/// son dossier de travail et son port HTTPS. Le dossier vient en premier, donc est supprimé en dernier : l'arrêt de la pile lit
/// encore ses fichiers.
fn staging_stack() -> Result<(DirGuard, Stack, u16), Box<dyn Error>> {
    let dir = std::env::temp_dir().join(format!("waqf-{}", std::process::id()));
    let secrets = dir.join("secrets");
    std::fs::create_dir_all(&secrets)?;
    for (name, value) in [
        ("csrf_key", "cd".repeat(32)),
        ("ip_hash_key", "ef".repeat(32)),
        ("db_password", format!("app-{}", std::process::id())),
        ("migrator_password", format!("migrator-{}", std::process::id())),
        ("superuser_password", format!("superuser-{}", std::process::id())),
        // Rôle de lecture seule (P2-T54j) : 64 chiffres hexadécimaux, comme setup-server.sh les tire.
        ("db_ro_password", "5a".repeat(32)),
        // Courrier (P0-T9c4) : les deux fichiers doivent exister pour que compose démarre `app` ; aucune boîte ne les désigne ici.
        ("reply_key", "12".repeat(32)),
        ("mailbox-support", String::new()),
    ] {
        std::fs::write(secrets.join(name), format!("{value}\n"))?;
    }
    lock_secrets(&secrets)?;
    // Mots de passe des boîtes (P2-T38c) : créé ici, sinon Docker le crée en root et le test ne peut plus l'effacer.
    std::fs::create_dir(secrets.join("mailboxes"))?;
    // L'image locale n'a pas de digest de registre : elle remplace celle de GHCR pour ce test seulement.
    let image = image();
    let services = APP_SERVICES_OVERRIDE.iter().map(|s| format!("  {s}:\n    image: {image}\n")).collect::<String>();
    // Le brut des emails : en production un dossier de l'hôte à l'utilisateur 65532 ; ici un volume en mémoire aux
    // mêmes droits (le test ne peut pas changer le propriétaire d'un dossier de l'hôte).
    let blobs = "volumes:\n  blobs_test:\n    driver_opts:\n      type: tmpfs\n      device: tmpfs\n      o: uid=65532,gid=65532,mode=0700\n";
    // Le pont `waqf-mail` a un nom fixe, unique sur une machine : deux tests lancent chacun leur pile en même temps.
    let bridge = format!(
        "networks:\n  mail:\n    driver_opts:\n      com.docker.network.bridge.name: waqf-{}\n",
        std::process::id()
    );
    std::fs::write(dir.join("override.yaml"), format!("services:\n{services}{blobs}{bridge}"))?;
    let compose = concat!(env!("CARGO_MANIFEST_DIR"), "/../../deploy/stack/compose.yaml");
    let https = free_port()?;
    let stack = Stack {
        project: format!("waqf-{}", std::process::id()),
        files: vec![compose.to_owned(), dir.join("override.yaml").display().to_string()],
        env: vec![
            ("WAQF_APP_DIGEST".into(), format!("sha256:{}", "0".repeat(64))),
            ("WAQF_SECRETS".into(), secrets.display().to_string()),
            ("WAQF_DOMAIN".into(), "localhost".into()),
            ("WAQF_BLOBS".into(), "blobs_test".into()),
            // Volumes durables propres à ce test : leur nom ne suit pas celui du projet (P2-T50d).
            ("WAQF_VOLUMES".into(), format!("waqf-{}", std::process::id())),
            ("WAQF_HTTP_PORT".into(), free_port()?.to_string()),
            ("WAQF_HTTPS_PORT".into(), https.to_string()),
        ],
    };
    Ok((DirGuard(dir), stack, https))
}

/// Les vrais `backup.sh` et `restore-check.sh`, sur le vrai PostgreSQL de staging (audit du 22 déc. 2026, T10) : leurs
/// tests rapides (`backup.rs`, `restore_check.rs`) remplacent `docker` par un faux, donc n'exécutent aucune requête.
/// Seule différence avec le serveur : le `docker` du PATH vise la pile du test au lieu de `waqf`.
/// Exercice de restauration (P2-T7a) : la sauvegarde rejouée sur une base vide rend les comptes, la chaîne d'audit et de
/// quoi retrouver chaque pièce jointe ; chaque perte provoquée ensuite est vue, une purge normale ne l'est pas.
#[test]
fn ac_p2_t7_restore_drill_passes() -> TestResult {
    let (dir, stack, _) = staging_stack()?;
    let (bin, backups) = (dir.0.join("bin"), dir.0.join("backups"));
    std::fs::create_dir_all(&bin)?;
    let docker_path = Command::new("sh").args(["-c", "command -v docker"]).output()?.stdout;
    let label = "label=com.docker.compose.project=";
    let wrapper = format!(
        "#!/bin/bash\nexec {} \"${{@/#{label}waqf/{label}{}}}\"\n",
        String::from_utf8(docker_path)?.trim(),
        stack.project
    );
    std::fs::write(bin.join("docker"), wrapper)?;
    std::fs::set_permissions(bin.join("docker"), std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    let path = format!("{}:{}", bin.display(), std::env::var("PATH")?);
    let script = |name: &str| -> Result<(bool, String), Box<dyn Error>> {
        let file = format!("{}/../../deploy/stack/{name}", env!("CARGO_MANIFEST_DIR"));
        let out = Command::new("bash")
            .arg(file)
            .env("PATH", &path)
            .env("WAQF_BACKUPS", &backups)
            .env("WAQF_RECHECK_SECONDS", "1")
            .output()?;
        Ok((out.status.success(), String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned()))
    };
    let sql = |statement: &str| {
        let psql = "PGPASSWORD=$(cat /run/secrets/superuser_password) exec psql -h /run/waqf-pg -U postgres -d waqf -XqAt -v ON_ERROR_STOP=1 -c \"$1\"";
        stack.ok(&["exec", "-T", "postgres", "sh", "-c", psql, "sh", statement])
    };
    let last = || std::fs::read_to_string(backups.join("restore-check.last"));

    stack.ok(&["up", "--detach", "--wait", "postgres"])?;
    stack.ok(&["run", "--rm", "bootstrap"])?;
    stack.ok(&["run", "--rm", "migrate"])?;
    // Un message en arabe : la restauration recalcule les colonnes de recherche. Puis deux lignes d'audit.
    sql("WITH c AS (INSERT INTO contacts (display_name) VALUES ('Bilal') RETURNING id),
              v AS (INSERT INTO conversations (contact_id, channel, status, status_since, subject)
                    SELECT id, 'email', 'open', now(), 'Écran' FROM c RETURNING id, contact_id)
         INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
         SELECT id, 'inbound', contact_id, 'شاشة المسجد سوداء' FROM v")?;
    for _ in 0..2 {
        sql("SELECT audit.audit_append('system', NULL, 'test.restore', NULL, NULL, '{}'::jsonb)")?;
    }

    // Deux comptes, une clé d'accès, et deux pièces jointes rangées comme le fait l'application (`store::blobs`), dans le
    // dossier que le conteneur `app` monte : il reste en marche, comme sur le serveur.
    let account = |name: &str| {
        format!(
            "INSERT INTO agents (email, display_name, role, created_at)
             VALUES ('{name}@example.org', '{name}', 'owner', now() - interval '1 hour')"
        )
    };
    sql(&account("amina"))?;
    sql(&account("bilal"))?;
    sql("INSERT INTO agent_passkeys (credential_id, agent_id, passkey_json, label, created_at)
         SELECT '\\x0102', id, '{}', 'Essai', now() - interval '1 hour' FROM agents WHERE display_name = 'amina'")?;
    stack.ok(&["up", "--detach", "app"])?;
    let postgres = postgres_image()?;
    let volume = format!("{}_blobs_test:/blobs", stack.project);
    let blobs = |command: &str| {
        docker(&[
            "run",
            "--rm",
            "--user",
            "65532:65532",
            "--volume",
            &volume,
            "--entrypoint",
            "bash",
            postgres,
            "-c",
            command,
        ])
    };
    let store = |content: &str| {
        blobs(&format!(
            "set -e; umask 077; sha=$(printf %s '{content}' | sha256sum | cut -d ' ' -f 1); dir=/blobs/sha256/${{sha:0:2}}/${{sha:2:2}}
             mkdir -p $dir; printf %s '{content}' >$dir/$sha; echo $sha"
        ))
    };
    let path_of = |sha: &str| format!("/blobs/sha256/{}/{}/{sha}", &sha[..2], &sha[2..4]);
    let (kept, purged) = (store("photo de la salle")?, store("ancien fichier")?);
    for sha in [&kept, &purged] {
        sql(&format!(
            "INSERT INTO attachments (message_id, blob_sha256, filename, sniffed_mime, size_bytes, expires_at)
             SELECT id, '\\x{sha}', 'ecran.png', 'image/png', 14, now() + interval '90 days' FROM messages"
        ))?;
    }

    let (ok, output) = script("backup.sh")?;
    assert!(ok, "backup.sh : {output}");
    let (ok, output) = script("restore-check.sh")?;
    assert!(ok, "restore-check.sh : {output}");
    let migrations = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../store/migrations"))?.count();
    let result = last()?;
    assert!(result.starts_with("OK ") && result.contains(&format!(" migrations={migrations} ")), "{result}");
    let left = sql("SELECT count(*) FROM pg_database WHERE datname = 'waqf_restore_check'")?;
    assert_eq!(left, "0", "base jetable supprimée");
    assert!(result.contains("comptes=2 clés=1 fichiers=2 lus=2 partis=0"), "{result}");

    // Une pièce jointe purgée après la sauvegarde n'est pas une perte.
    sql(&format!("UPDATE attachments SET purged_at = now() WHERE blob_sha256 = '\\x{purged}'"))?;
    blobs(&format!("rm {}", path_of(&purged)))?;
    let (ok, output) = script("restore-check.sh")?;
    assert!(ok && last()?.contains("fichiers=2 lus=1 partis=1"), "fichier purgé : {output}");
    // Un contenu abîmé, puis absent, en est une.
    for damage in ["echo x >>", "rm"] {
        blobs(&format!("{damage} {}", path_of(&kept)))?;
        let (ok, output) = script("restore-check.sh")?;
        assert!(!ok && output.contains("1 fichier(s) encore attendu(s)") && output.contains(&kept[..12]), "{output}");
    }
    store("photo de la salle")?;
    // Un compte en service depuis une heure et absent de la sauvegarde.
    sql(&account("dawud"))?;
    let (ok, output) = script("restore-check.sh")?;
    assert!(!ok && output.contains("1 compte(s) ou clé(s) d'accès en service absent(s)"), "{output}");
    sql("DELETE FROM agents WHERE display_name = 'dawud'")?;
    let (ok, output) = script("restore-check.sh")?;
    assert!(ok, "tout est revenu : {output}");

    // Le journal en service perd sa dernière ligne après la sauvegarde : le contrôle le voit, avec les vraies requêtes.
    sql("ALTER TABLE audit.audit_log DISABLE TRIGGER ALL;
         DELETE FROM audit.audit_log WHERE seq = (SELECT max(seq) FROM audit.audit_log)")?;
    let (ok, output) = script("restore-check.sh")?;
    assert!(!ok && output.contains("n'existent plus à l'identique en service"), "journal tronqué : {output}");
    assert!(last()?.starts_with("ECHEC "), "l'échec remplace l'ancien résultat");
    Ok(())
}

/// `deploy/stack/compose.yaml` en entier (Caddy, application, PostgreSQL), comme au premier déploiement :
/// amorçage, migrations, démarrage, puis `/readyz` répond sur le réseau interne et `/healthz` à travers Caddy (TLS 1.3
/// interne pour `localhost`), qui ne sert jamais `/readyz`.
/// Sur la pile en marche, les conditions du propriétaire (SECURITY §10) : PostgreSQL n'écoute sur aucun port TCP,
/// dossier du socket en 0770, connexion sans mot de passe refusée, socket absent du conteneur Caddy.
#[test]
fn ac_p0_t9b_readyz_after_boot() -> TestResult {
    let (dir, stack, https) = staging_stack()?;

    stack.ok(&["up", "--detach", "--wait", "postgres"])?;
    stack.ok(&["run", "--rm", "bootstrap"])?;
    stack.ok(&["run", "--rm", "migrate"])?;
    // Relancé sans danger, comme à chaque livraison (P2-T54j).
    stack.ok(&["run", "--rm", "read-only-role"])?;
    stack.ok(&["run", "--rm", "read-only-role"])?;
    stack.ok(&["up", "--detach", "app", "caddy"])?;
    // `/readyz` sur le réseau interne seulement (relecture de sécurité de P0, B9), comme les tests de fumée de deploy.sh.
    let readyz = ["exec", "-T", "caddy", "wget", "-q", "-T", "2", "-O-", "http://app:8080/readyz"];
    let mut ready = String::new();
    for _ in 0..HEALTH_ATTEMPTS {
        ready = stack.ok(&readyz).unwrap_or_default();
        if ready == "ready" {
            break;
        }
        sleep(Duration::from_millis(200));
    }
    let logs = || stack.ok(&["logs", "--no-color"]).unwrap_or_default();
    assert_eq!(ready, "ready", "/readyz sur le réseau interne ; journaux :\n{}", logs());
    // À travers Caddy (`--insecure` : autorité interne de Caddy, propre à cette pile jetable) : `/healthz` répond,
    // `/readyz` jamais (404), et TLS 1.2 est refusé (B3).
    let curl = |extra: &[&str], path: &str| -> Result<String, Box<dyn Error>> {
        let url = format!("https://localhost:{https}{path}");
        let base = ["--silent", "--insecure", "--max-time", "5", "--write-out", " %{http_code}"];
        let out = Command::new("curl").args(base).args(extra).arg(&url).output()?;
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    };
    // Caddy écoute avant d'avoir son certificat interne : la connexion TLS est refusée pendant ce court moment.
    let mut healthy = String::new();
    for _ in 0..HEALTH_ATTEMPTS {
        healthy = curl(&[], "/healthz")?;
        if healthy != " 000" {
            break;
        }
        sleep(Duration::from_millis(200));
    }
    assert_eq!(healthy, "ok 200", "/healthz à travers Caddy ; journaux :\n{}", logs());
    assert!(curl(&[], "/readyz")?.ends_with(" 404"), "/readyz public");
    assert_eq!(curl(&["--tls-max", "1.2"], "/healthz")?, " 000", "TLS 1.2 accepté");

    // Aucune socket TCP en écoute (état 0A) dans le conteneur PostgreSQL.
    // IPv6 peut être absent du conteneur (aucun réseau) : seules les tables présentes sont lues.
    let tcp = stack.ok(&["exec", "-T", "postgres", "sh", "-c", "cat /proc/net/tcp*"])?;
    let listening: Vec<&str> = tcp.lines().filter(|l| l.split_whitespace().nth(3) == Some("0A")).collect();
    assert!(listening.is_empty(), "PostgreSQL écoute en TCP : {listening:?}");
    assert_eq!(stack.ok(&["exec", "-T", "postgres", "stat", "-c", "%a", "/run/waqf-pg"])?, "770");
    let no_password = ["exec", "-T", "postgres", "psql", "-h", "/run/waqf-pg", "-U", "app_rw", "-d", "waqf"];
    let refused = stack.compose(&[&no_password[..], &["-w", "-c", "SELECT 1"]].concat())?;
    assert!(!refused.status.success(), "connexion sans mot de passe acceptée");
    // P2-T54j : le rôle de lecture entre avec son mot de passe et n'écrit rien ; l'application sert donc les chiffres.
    let as_reader = |sql: &str| {
        let command = format!(
            "PGPASSWORD={} exec psql -h /run/waqf-pg -U app_ro -d waqf -XqAt -v ON_ERROR_STOP=1 -c \"$1\"",
            "5a".repeat(32)
        );
        stack.compose(&["exec", "-T", "postgres", "sh", "-c", &command, "sh", sql])
    };
    let read = as_reader("SELECT count(*) FROM audit.audit_log")?;
    assert!(read.status.success(), "{}", String::from_utf8_lossy(&read.stderr));
    let refused = as_reader("SET default_transaction_read_only = off; DELETE FROM public.conversations")?;
    assert!(!refused.status.success() && String::from_utf8_lossy(&refused.stderr).contains("permission denied"));
    assert!(!logs().contains("chiffres de l'équipe non servis"), "journaux :\n{}", logs());
    let in_caddy = stack.compose(&["exec", "-T", "caddy", "test", "-e", "/run/waqf-pg"])?;
    assert!(!in_caddy.status.success(), "le socket ne doit pas être visible de Caddy");
    // Le dossier du brut des emails (`blob_dir` de config.toml, monté par compose.yaml) est accepté par l'application.
    // Contrôle fait en dernier : la tâche de traitement, qui ouvre ce dossier, a démarré depuis plusieurs secondes.
    assert!(!logs().contains("stockage des bruts illisible"), "blob_dir refusé ; journaux :\n{}", logs());
    drop(stack);
    drop(dir);
    Ok(())
}

/// P1-T7b2a : le service `render` de l'image, comme en production (sans réseau, système de fichiers en lecture seule,
/// aucune capacité, non-root), répond à une requête déposée dans son dossier d'échange et ne peut rien joindre.
/// Le dossier d'échange est un dossier de l'hôte ouvert à tous (0777, sans bit collant) : en production c'est un volume
/// en mémoire à l'utilisateur 65532, que ce test ne peut pas créer.
#[test]
fn ac_p1_t7_render_image_answers_without_network() -> TestResult {
    let image = image();
    let name = format!("waqf-render-test-{}", std::process::id());
    let dir = std::env::temp_dir().join(format!("waqf-render-image-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o777))?;
    let mount = format!("{}:/x", dir.display());
    let id = docker(&[
        "create",
        "--name",
        &name,
        "--network",
        "none",
        "--read-only",
        "--cap-drop",
        "ALL",
        "--security-opt",
        "no-new-privileges:true",
        "--memory",
        "1536m",
        "-v",
        &mount,
        "--entrypoint",
        "/usr/local/bin/render",
        &image,
        "/x",
    ])?;
    let _container = Container(id);
    let _cleanup = DirGuard(dir.clone());
    // Un contenu qui n'est pas une image reçoit le code `unsupported` : le service tourne isolé et répond.
    std::fs::write(dir.join("h1.req"), b"ceci n'est pas une image")?;
    docker(&["start", &name])?;
    let target = dir.join("h1.err");
    for _ in 0..HEALTH_ATTEMPTS {
        if target.exists() {
            break;
        }
        sleep(Duration::from_millis(200));
    }
    assert!(target.exists(), "render n'a pas répondu : {}", docker(&["logs", &name]).unwrap_or_default());
    assert_eq!(std::fs::read_to_string(&target)?, "unsupported");
    // P1-T7b3 : une vraie page de PDF, avec les bibliothèques de l'image.
    std::fs::write(dir.join("h2.req"), include_bytes!("../../render/tests/fixtures/arabe.pdf"))?;
    let page = dir.join("h2.png");
    for _ in 0..HEALTH_ATTEMPTS {
        if page.exists() {
            break;
        }
        sleep(Duration::from_millis(200));
    }
    assert!(std::fs::read(&page)?.starts_with(b"\x89PNG"), "première page du PDF dessinée");
    let state = docker(&["inspect", "--format", "{{.State.Running}} {{.HostConfig.NetworkMode}}", &name])?;
    assert_eq!(state, "true none", "le service tourne, sans réseau");
    Ok(())
}

/// Demande un avis au vrai `clamd`, par son socket, comme `jobs::antivirus` : un fichier par argument, en hexadécimal.
const ASK_CLAMD: &str = r#"
use IO::Socket::UNIX;
sub ask { my ($command, $content) = @_;
  my $s = IO::Socket::UNIX->new(Peer => "/run/waqf-clamd/clamd.sock") or die "socket : $!";
  print $s "z$command\0"; print $s pack("N/a*", $content) . pack("N", 0) if defined $content; $s->flush;
  local $/ = "\0"; my $said = <$s>; chomp $said; print "$said\n"; }
ask("VERSION"); ask("INSTREAM", pack("H*", $_)) for @ARGV;
"#;

/// P1-T7c2 : le vrai ClamAV, avec la vraie option de la pile et l'utilisateur de `app` : EICAR est refusé, même caché dans une
/// archive derrière un en-tête PDF ; un fichier ordinaire est sain. Un autre utilisateur n'atteint pas le socket.
#[test]
fn ac_p1_t7_real_antivirus_refuses_eicar() -> TestResult {
    let (dir, mut stack, _) = staging_stack()?;
    stack.files.insert(1, concat!(env!("CARGO_MANIFEST_DIR"), "/../../deploy/stack/compose.antivirus.yaml").to_owned());
    stack.ok(&["up", "--detach", "--no-deps", "--wait", "--wait-timeout", "240", "clamd"])?;
    let volume = format!("{}_clamd_socket:/run/waqf-clamd", stack.project);
    let ask = |user: &str, files: &[&str]| {
        let mut args = vec!["run", "--rm", "--network", "none", "--user", user, "--volume", &volume];
        args.extend(["--entrypoint", "perl", postgres_image()?, "-e", ASK_CLAMD]);
        args.extend(files);
        docker(&args)
    };
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    // Coupé en deux dans la source : ce fichier-ci ne doit pas déclencher d'antivirus.
    let eicar = [r"X5O!P%@AP[4\PZX54(P^)7CC)7}$EICAR-STANDARD-", "ANTIVIRUS-TEST-FILE!$H+H*"].concat();
    // Une archive, au besoin derrière un en-tête PDF : la liste des formats y voit un PDF, l'antivirus lit l'archive.
    let zip = |head: &str, content: &[u8]| -> Result<Vec<u8>, Box<dyn Error>> {
        let (inside, archive) = (dir.0.join("dedans.com"), dir.0.join("a.pdf"));
        std::fs::write(&inside, content)?;
        let code = "import sys,zipfile; f=open(sys.argv[2],'wb'); f.write(sys.argv[3].encode()); zipfile.ZipFile(f,'a').write(sys.argv[1],'a.com')";
        assert!(
            Command::new("python3").args(["-I", "-c", code]).args([&inside, &archive]).arg(head).status()?.success()
        );
        Ok(std::fs::read(archive)?)
    };
    let hidden = zip("%PDF-1.4 %%EOF ", eicar.as_bytes())?;
    // Contenu banal marqué chiffré (drapeau du format zip) : `clamd` ne peut pas le lire.
    let mut locked = zip("", b"rien de dangereux")?;
    for (mark, flag) in [(b"PK\x03\x04", 6), (b"PK\x01\x02", 8)] {
        let at = locked.windows(4).position(|w| w == mark).ok_or("zip")?;
        *locked.get_mut(at + flag).ok_or("zip")? |= 1;
    }
    let said = ask("65532:65532", &[&hex(eicar.as_bytes()), &hex(&hidden), &hex(&locked), &hex(b"%PDF-1.4\n%%EOF\n")])?;
    let lines: Vec<&str> = said.lines().collect();
    let [version, plain, hidden, locked, clean] = lines.as_slice() else { return Err(said.into()) };
    assert!(domain::antivirus::signatures_date(version).is_some(), "{version}");
    use domain::antivirus::{Verdict, verdict};
    assert_eq!((verdict(plain), verdict(hidden)), (Some(Verdict::Infected), Some(Verdict::Infected)), "{said}");
    assert!(verdict(locked).is_none() && locked.contains("Encrypted"), "{said}");
    assert_eq!(verdict(clean), Some(Verdict::Clean), "{said}");
    assert!(ask("1234:1234", &[]).is_err(), "un autre utilisateur atteint le socket");
    Ok(())
}

/// P6-T11c2 : le relais de l'image, lancé par l'option de la pile. Un nom hors de la liste est refusé ; ceux de
/// `WAQF_AI_HOSTS` y entrent un par un (ici introuvables : 502, pas 403). Il s'arrête de lui-même à la demande.
#[test]
fn ac_p6_t11_relay_answers_from_the_image() -> TestResult {
    let (dir, mut stack, _) = staging_stack()?;
    let bridge = format!("com.docker.network.bridge.name: waqf-i{}", std::process::id());
    std::fs::write(
        dir.0.join("relay.yaml"),
        format!("services:\n  relay:\n    image: {}\nnetworks:\n  ai:\n    driver_opts:\n      {bridge}\n", image()),
    )?;
    stack.files.push(concat!(env!("CARGO_MANIFEST_DIR"), "/../../deploy/stack/compose.relay.yaml").to_owned());
    stack.files.push(dir.0.join("relay.yaml").display().to_string());
    stack.env.push(("WAQF_AI_HOSTS".into(), "premier.invalid second.invalid".into()));
    stack.ok(&["up", "--detach", "relay"])?;

    // Sur le réseau que seul `app` partage avec lui.
    let network = format!("{}_relay", stack.project);
    let ask = |target: &str| {
        let script = format!(
            "for i in {{1..50}}; do exec 3<>/dev/tcp/relay/3128 && break; sleep 0.2; done 2>/dev/null
             printf 'CONNECT {target} HTTP/1.1\\r\\n\\r\\n' >&3; head -n 1 <&3 | tr -d '\\r'"
        );
        docker(&["run", "--rm", "--network", &network, "--entrypoint", "bash", postgres_image()?, "-c", &script])
    };
    assert_eq!(ask("api.example.org:443")?, "HTTP/1.1 403 Forbidden");
    assert_eq!(ask("premier.invalid:443")?, "HTTP/1.1 502 Bad Gateway");
    assert_eq!(ask("second.invalid:443")?, "HTTP/1.1 502 Bad Gateway");
    assert_eq!(ask("premier.invalid:80")?, "HTTP/1.1 400 Bad Request");
    let id = stack.ok(&["ps", "--quiet", "relay"])?;
    let user = docker(&["top", &id, "-o", "pid,uid"])?;
    assert!(user.lines().skip(1).all(|l| l.split_whitespace().nth(1) == Some("65532")), "{user}");
    let logs = stack.ok(&["logs", "--no-color", "relay"])?;
    assert_eq!(logs.matches("passage refusé").count(), 4, "{logs}");
    assert!(!logs.contains("example.org") && !logs.contains(".invalid"), "aucun nom au journal : {logs}");
    stack.ok(&["stop", "relay"])?;
    assert_eq!(docker(&["inspect", "--format", "{{.State.ExitCode}}", &id])?, "0", "arrêt propre");
    Ok(())
}
