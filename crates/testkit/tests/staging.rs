//! Fichiers de staging (P0-T9b2), lus sans Docker. Règle du propriétaire (2 déc. 2026, SECURITY §10) :
//! aucune connexion à PostgreSQL en clair sur un réseau (socket Unix seulement, aucun port TCP), toujours
//! `scram-sha-256` et jamais d'authentification sans mot de passe, dossier du socket en 0770 et monté seulement
//! dans les conteneurs de l'application et de PostgreSQL. La pile en marche est vérifiée par `image.rs`.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

type TestResult = Result<(), Box<dyn Error>>;

/// Image de l'application : toujours par digest, jamais par étiquette.
const APP_IMAGE: &str = "image: ${WAQF_IMAGE:-ghcr.io/salam-islam/waqf-support}@${WAQF_APP_DIGEST:?";
/// Services qui exécutent l'image de l'application (le service et ses commandes ponctuelles).
const APP_SERVICES: [&str; 4] = ["app", "migrate", "bootstrap", "render"];
const ALL_SERVICES: [&str; 7] = ["caddy", "postgres", "app", "migrate", "bootstrap", "render", "read-only-role"];

fn staging() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/stack")
}

fn read(name: &str) -> Result<String, Box<dyn Error>> {
    Ok(fs::read_to_string(staging().join(name))?)
}

/// Bloc `  nom:` sous `services:` (ou une autre clé de premier niveau), jusqu'à la clé suivante de même niveau.
fn block(text: &str, name: &str) -> Option<String> {
    let header = format!("  {name}:");
    let mut lines = text.lines().skip_while(|l| *l != header);
    let first = lines.next()?;
    let same_level = |l: &&str| !l.starts_with("   ") && !l.trim().is_empty();
    let body: Vec<&str> = lines.take_while(|l| !same_level(l)).collect();
    Some(format!("{first}\n{}\n", body.join("\n")))
}

fn service(compose: &str, name: &str) -> Result<String, Box<dyn Error>> {
    block(compose, name).ok_or_else(|| format!("service {name} absent de compose.yaml").into())
}

/// Les secrets listés à la fin d'un service. Un commentaire au milieu de la liste ne la termine pas.
fn secrets_of(service: &str) -> Vec<&str> {
    let list = service.split_once("    secrets:\n").map_or("", |(_, rest)| rest);
    list.lines()
        .take_while(|l| l.starts_with("      - ") || l.starts_with("      #"))
        .filter_map(|l| l.strip_prefix("      - "))
        .collect()
}

fn has_line(block: &str, line: &str) -> bool {
    block.lines().any(|l| l.trim() == line)
}

#[test]
fn ac_p0_t9b_staging_postgres_socket_only() -> TestResult {
    let compose = read("compose.yaml")?;
    let postgres = service(&compose, "postgres")?;
    assert!(has_line(&postgres, "network_mode: none"), "PostgreSQL sans aucun réseau");
    assert!(has_line(&postgres, "- listen_addresses="), "PostgreSQL n'écoute sur aucune adresse TCP");
    assert!(has_line(&postgres, "- hba_file=/etc/waqf-pg/pg_hba.conf"), "pg_hba.conf du dépôt, en lecture seule");
    assert!(postgres.contains("--auth-local=scram-sha-256 --auth-host=reject"), "initdb sans authentification ouverte");
    for name in ALL_SERVICES {
        let ports = service(&compose, name)?.lines().any(|l| l.trim_start().starts_with("ports:"));
        assert_eq!(ports, name == "caddy", "{name} : seul Caddy publie des ports");
    }

    let hba = read("pg_hba.conf")?;
    let rules: Vec<Vec<&str>> = hba
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.split_whitespace().collect())
        .collect();
    assert!(!rules.is_empty(), "pg_hba.conf vide");
    for rule in &rules {
        let local_scram = rule.first() == Some(&"local") && rule.last() == Some(&"scram-sha-256");
        assert!(local_scram, "pg_hba.conf : socket local en scram-sha-256 seulement : {rule:?}");
    }

    // Aucun fichier de staging ne mentionne l'authentification sans mot de passe, même en commentaire.
    for entry in fs::read_dir(staging())?.chain(fs::read_dir(staging().join("initdb"))?) {
        let path = entry?.path();
        if path.is_file() {
            let text = fs::read_to_string(&path)?.to_ascii_lowercase();
            let trust = text.split(|c: char| !c.is_ascii_alphanumeric()).any(|word| word == "trust");
            assert!(!trust, "{} : « trust » interdit en staging", path.display());
        }
    }
    Ok(())
}

#[test]
fn ac_p0_t9b_staging_socket_volume_restricted() -> TestResult {
    let compose = read("compose.yaml")?;
    let volumes = compose.split_once("\nvolumes:\n").map(|(_, v)| v).ok_or("volumes de premier niveau absents")?;
    let socket = block(volumes, "pgsocket").ok_or("volume pgsocket absent")?;
    assert!(has_line(&socket, "type: tmpfs"), "socket en mémoire, jamais sur disque");
    assert!(socket.contains("mode=0770"), "dossier du socket en 0770");
    assert!(socket.contains("uid=999,gid=999"), "dossier du socket à l'utilisateur postgres de l'image");
    for name in ALL_SERVICES {
        let block = service(&compose, name)?;
        let mounted = block.lines().any(|l| l.trim_start().starts_with("- pgsocket:"));
        let app = block.lines().any(|l| l.trim_start().starts_with(APP_IMAGE));
        assert_eq!(
            mounted,
            matches!(name, "postgres" | "read-only-role") || (app && name != "render"),
            "{name} : socket monté seulement pour l'application, PostgreSQL et le mot de passe du rôle de lecture"
        );
        assert_eq!(app, APP_SERVICES.contains(&name), "{name} : image de l'application par digest");
    }
    let config = read("config.toml")?;
    assert!(config.contains("database_url = \"postgres:///waqf?host=/run/waqf-pg&user=app_rw\""));
    Ok(())
}

#[test]
fn ac_p0_t9b_staging_containers_hardened() -> TestResult {
    let compose = read("compose.yaml")?;
    for name in ALL_SERVICES {
        let block = service(&compose, name)?;
        for line in ["read_only: true", "cap_drop: [ALL]", "- no-new-privileges:true"] {
            assert!(has_line(&block, line), "{name} : {line} attendu");
        }
        assert!(block.contains("mem_limit: "), "{name} : mémoire limitée");
        assert!(block.contains("pids_limit: "), "{name} : nombre de processus limité");
        let cap_add = block.lines().find(|l| l.trim_start().starts_with("cap_add:")).map(str::trim);
        assert_eq!(cap_add, (name == "caddy").then_some("cap_add: [NET_BIND_SERVICE]"), "{name} : capacités ajoutées");
        let image = block.lines().map(str::trim).find(|l| l.starts_with("image: ")).ok_or("image absente")?;
        if !APP_SERVICES.contains(&name) {
            let digest = image.split_once("@sha256:").map_or("", |(_, d)| d);
            let pinned = digest.len() == 64 && digest.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase());
            assert!(pinned, "{name} : image épinglée par digest : {image}");
        }
    }
    // Chaque conteneur ne reçoit que ses secrets : l'application jamais ceux de migrator ou du superutilisateur.
    let expected = [
        ("app", &["csrf_key", "db_password", "db_ro_password", "ip_hash_key", "reply_key", "mailbox-support"][..]),
        ("migrate", &["migrator_password"]),
        ("bootstrap", &["superuser_password"]),
        ("read-only-role", &["superuser_password", "db_ro_password"]),
        ("postgres", &["superuser_password", "migrator_password", "db_password"]),
        ("caddy", &[]),
        ("render", &[]),
    ];
    for (name, secrets) in expected {
        let block = service(&compose, name)?;
        assert_eq!(secrets_of(&block), secrets, "{name} : secrets reçus");
    }
    Ok(())
}

#[test]
fn ac_p0_t9b_caddy_logs_without_ip() -> TestResult {
    let caddy = read("Caddyfile")?;
    assert!(has_line(&caddy, "admin off"), "API d'administration de Caddy coupée");
    assert!(has_line(&caddy, "reverse_proxy app:8080 {"));
    // P0-T8b2a : Caddy écrase toujours l'en-tête de l'IP du client (jamais celui qu'envoie le client), et
    // l'application ne lit que lui (`client_ip = "proxy"`).
    let proxy: Vec<&str> = caddy
        .lines()
        .map(str::trim)
        .skip_while(|l| *l != "reverse_proxy app:8080 {")
        .take_while(|l| *l != "}")
        .collect();
    assert!(proxy.contains(&"header_up X-Waqf-Client-Ip {client_ip}"), "en-tête posé par Caddy : {proxy:?}");
    assert!(has_line(&read("config.toml")?, "client_ip = \"proxy\""));
    // P2-T54e : personne n'est cru par défaut ; un répartiteur déclaré l'est, de droite à gauche seulement.
    assert!(has_line(&caddy, "trusted_proxies static {$WAQF_TRUSTED_PROXIES}"));
    assert!(has_line(&caddy, "trusted_proxies_strict"));
    let default = "WAQF_TRUSTED_PROXIES: ${WAQF_TRUSTED_PROXIES:-127.0.0.1/32}";
    assert!(has_line(&service(&read("compose.yaml")?, "caddy")?, default));
    // Aucun journal d'accès ; le journal d'erreurs ne garde ni IP, ni URL (qui peut porter un jeton), ni en-têtes.
    for field in ["request>remote_ip", "request>client_ip", "request>remote_port", "request>uri", "request>headers"] {
        assert!(has_line(&caddy, &format!("{field} delete")), "journal de Caddy : {field} supprimé");
    }
    let access_log = caddy.lines().map(str::trim).filter(|l| l.starts_with("log")).count();
    assert_eq!(access_log, 1, "un seul bloc log : celui, global, qui filtre");
    Ok(())
}

/// Relecture de sécurité de P0 (B3, B9) : TLS 1.3 seulement (SECURITY §8) ; `/readyz` (état de la base et du rôle)
/// n'est pas servi au public, seulement sur le réseau interne (tests de fumée de `deploy.sh`).
#[test]
fn ac_p0_t9b_caddy_tls13_and_readyz_internal() -> TestResult {
    let caddy = read("Caddyfile")?;
    let site: Vec<&str> = caddy.lines().map(str::trim).skip_while(|l| *l != "{$WAQF_DOMAIN} {").collect();
    assert!(site.contains(&"protocols tls1.3"), "TLS 1.3 seulement : {site:?}");
    assert!(site.contains(&"respond /readyz 404"), "/readyz réservé au réseau interne : {site:?}");
    Ok(())
}

/// P1-T18b : la sonde des tâches de fond donne leurs noms ; comme `/readyz`, elle ne sort pas du réseau interne.
#[test]
fn ac_p1_t18_tasks_probe_not_public() -> TestResult {
    let caddy = read("Caddyfile")?;
    let site: Vec<&str> = caddy.lines().map(str::trim).skip_while(|l| *l != "{$WAQF_DOMAIN} {").collect();
    assert!(site.contains(&"respond /tasksz 404"), "/tasksz réservé au réseau interne : {site:?}");
    Ok(())
}

/// Relecture de sécurité de P0 (M2) : réseau `edge` en IPv6, sinon Docker relaie les clients IPv6 par docker-proxy et
/// tous arrivent avec l'IP de la passerelle (une seule limite de connexion partagée). B7 : secrets lisibles par un
/// groupe dédié au GID fixe, ajouté aux seuls conteneurs qui en reçoivent.
#[test]
fn ac_p0_t9b_staging_ipv6_and_secrets_group() -> TestResult {
    let compose = read("compose.yaml")?;
    let networks = compose.split_once("\nnetworks:\n").map_or("", |(_, rest)| rest);
    let edge: Vec<&str> =
        networks.lines().skip_while(|l| l.trim() != "edge:").skip(1).take_while(|l| l.starts_with("    ")).collect();
    assert!(edge.iter().any(|l| l.trim() == "enable_ipv6: true"), "edge en IPv6 : {edge:?}");
    for name in ["app", "migrate", "bootstrap", "postgres", "read-only-role"] {
        let block = service(&compose, name)?;
        let groups = block.lines().map(str::trim).find(|l| l.starts_with("group_add:")).ok_or("group_add absent")?;
        assert!(groups.contains("\"10999\""), "{name} : groupe waqf-secrets : {groups}");
    }
    assert!(!service(&compose, "caddy")?.contains("group_add"), "Caddy ne lit aucun secret");
    assert!(!service(&compose, "render")?.contains("group_add"), "render ne lit aucun secret");
    Ok(())
}

/// P0-T9c1 : les journaux des conteneurs tournent (10 Mio × 5 fichiers au plus), sinon le disque du serveur se remplit.
#[test]
fn ac_p0_t9c_staging_logs_rotated() -> TestResult {
    let compose = read("compose.yaml")?;
    let logging: Vec<&str> = compose
        .lines()
        .skip_while(|l| *l != "x-logging: &logging")
        .skip(1)
        .take_while(|l| l.starts_with(' '))
        .map(str::trim)
        .collect();
    for line in ["driver: json-file", "max-size: \"10m\"", "max-file: \"5\""] {
        assert!(logging.contains(&line), "x-logging : {line} attendu : {logging:?}");
    }
    for name in ALL_SERVICES {
        assert!(has_line(&service(&compose, name)?, "logging: *logging"), "{name} : journaux bornés");
    }
    Ok(())
}

/// P1-T7b2a : le service `render` n'a aucun réseau, aucun secret, ni le socket de la base ni les emails ; son seul volume
/// est le dossier d'échange en mémoire, partagé avec `app` ; plafond de mémoire d'au moins 1,5 Gio.
#[test]
fn ac_p1_t7_render_service_isolated() -> TestResult {
    let compose = read("compose.yaml")?;
    let render = service(&compose, "render")?;
    assert!(has_line(&render, "network_mode: none"), "render sans aucun réseau");
    assert!(!render.contains("networks:") && !render.contains("ports:") && !render.contains("secrets:"));
    assert!(!render.contains("environment:"), "render ne reçoit aucune variable (ni identifiants)");
    let mounts: Vec<&str> = render
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("- ") && l.contains(':') && !l.contains("no-new-privileges"))
        .collect();
    assert_eq!(mounts, ["- render_exchange:/var/lib/waqf/render"], "render : le dossier d'échange seul");
    let app = service(&compose, "app")?;
    assert!(app.lines().any(|l| l.trim() == "- render_exchange:/var/lib/waqf/render"), "app partage le dossier");
    let memory = render.lines().map(str::trim).find_map(|l| l.strip_prefix("mem_limit: ")).ok_or("mem_limit")?;
    let mib: u64 = memory.trim_end_matches('m').parse()?;
    assert!(memory.ends_with('m') && mib >= 1536, "au moins 1,5 Gio : {memory}");
    let volumes = compose.split_once("\nvolumes:\n").map(|(_, v)| v).ok_or("volumes absents")?;
    let exchange = block(volumes, "render_exchange").ok_or("volume render_exchange absent")?;
    assert!(has_line(&exchange, "type: tmpfs"), "dossier d'échange en mémoire");
    assert!(exchange.contains("mode=0700") && exchange.contains("uid=65532,gid=65532"));
    for option in ["size=96m", "noexec", "nosuid", "nodev"] {
        assert!(exchange.contains(option), "dossier d'échange : {option}");
    }
    assert!(has_line(&render, "memswap_limit: 1536m") && render.contains("cpus: "), "pas de swap, CPU limité");
    assert!(has_line(&render, "entrypoint: [\"/usr/local/bin/render\"]"));
    for forbidden in ["env_file:", "cap_add:", "privileged:", "pid:", "ipc:", "devices:", "extra_hosts:"] {
        assert!(!render.contains(forbidden), "render : {forbidden} interdit");
    }
    for other in ["caddy", "postgres", "migrate", "bootstrap"] {
        assert!(!service(&compose, other)?.contains("render_exchange"), "{other} ne voit pas le dossier d'échange");
    }
    Ok(())
}

/// P2-T54j : toute installation lit les chiffres de l'équipe. L'application a le secret du rôle de lecture ; une commande
/// ponctuelle, sans réseau et sans l'image de l'application, donne ce mot de passe au rôle. Personne d'autre ne le voit.
/// Le script est celui du cluster (chart Helm), au mot près.
#[test]
fn ac_p2_t54_every_install_reads_with_the_read_only_role() -> TestResult {
    let compose = read("compose.yaml")?;
    let role = service(&compose, "read-only-role")?;
    assert!(secrets_of(&service(&compose, "app")?).contains(&"db_ro_password"), "app lit avec ce rôle");
    for line in [
        "network_mode: none",
        "user: \"999:999\"",
        "profiles: [tools]",
        "entrypoint: [bash, /etc/waqf/app-ro.sh]",
        "- ./app-ro.sh:/etc/waqf/app-ro.sh:ro",
    ] {
        assert!(has_line(&role, line), "read-only-role : {line}");
    }
    let image = |s: &str| s.lines().find(|l| l.trim_start().starts_with("image: ")).map(str::to_owned);
    assert_eq!(image(&role), image(&service(&compose, "postgres")?), "même image que la base");
    assert!(
        compose.contains("  db_ro_password:\n    file: ${WAQF_SECRETS:?dossier des secrets exigé}/db_ro_password\n")
    );
    assert_eq!(read("app-ro.sh")?, read("../helm/waqf/files/app-ro.sh")?, "même script que dans un cluster");
    Ok(())
}

/// P2-T18 : l'empreinte d'audit est une option de la pile (`compose.audit.yaml`, ajoutée par `deploy.sh` quand la
/// configuration règle l'adresse). Elle n'ajoute que la commande de vérification, qui ne reçoit que le secret du rôle de
/// lecture et aucune sortie.
#[test]
fn ac_p2_t18_audit_overlay_adds_only_the_check_command() -> TestResult {
    let overlay = read("compose.audit.yaml")?;
    assert!(block(&overlay, "app").is_none(), "rien ne change pour app");
    let check = service(&overlay, "audit-check")?;
    for line in [
        "read_only: true",
        "cap_drop: [ALL]",
        "- no-new-privileges:true",
        "networks: [internal]",
        "profiles: [tools]",
        "entrypoint: [\"/usr/local/bin/app\", \"audit-check\"]",
        "- pgsocket:/run/waqf-pg",
        "- ${WAQF_CONFIG:-./config.toml}:/etc/waqf/config.toml:ro",
        "group_add: [\"999\", \"10999\"]",
        "CREDENTIALS_DIRECTORY: /run/secrets",
        "mem_limit: 1g",
        "pids_limit: 256",
    ] {
        assert!(has_line(&check, line), "audit-check : {line}");
    }
    assert_eq!(
        secrets_of(&check),
        ["db_ro_password"],
        "la commande de vérification ne lit que le secret du rôle de lecture"
    );
    assert!(!check.contains("mail"), "aucune sortie vers Internet");
    Ok(())
}

/// P2-T38a : le secret d'un fournisseur d'envoi séparé est une option de la pile. La pile ordinaire ne l'exige pas ; l'option
/// ne donne à l'application que lui.
#[test]
fn ac_p2_t38_send_overlay_adds_only_the_send_secret() -> TestResult {
    assert!(!read("compose.yaml")?.contains("mailbox-send"), "la pile ordinaire n'exige pas ce secret");
    let overlay = read("compose.send.yaml")?;
    let app = service(&overlay, "app")?;
    assert_eq!(app.trim_end(), "  app:\n    secrets:\n      - mailbox-send", "rien d'autre ne change pour app");
    let rest = overlay.split_once("\nsecrets:\n").map(|(_, rest)| rest).ok_or("aucun secret déclaré")?;
    assert_eq!(rest, "  mailbox-send:\n    file: ${WAQF_SECRETS:?dossier des secrets exigé}/mailbox-send\n");
    Ok(())
}

/// P1-T7c2, SECURITY §6 et §10 : l'antivirus est une option. `clamd`, qui lit des fichiers hostiles, n'a ni réseau, ni secret,
/// ni accès aux emails ; `freshclam`, seul à sortir (HTTPS, pont filtré `waqf-av`), ne voit ni fichier ni socket.
#[test]
fn ac_p1_t7_antivirus_overlay_isolated() -> TestResult {
    assert!(!read("compose.yaml")?.contains("  clamd:"), "la pile ordinaire n'a pas d'antivirus");
    let overlay = read("compose.antivirus.yaml")?;
    let app = service(&overlay, "app")?;
    assert_eq!(app.trim_end(), "  app:\n    volumes:\n      - clamd_socket:/run/waqf-clamd", "rien d'autre pour app");
    let (clamd, freshclam) = (service(&overlay, "clamd")?, service(&overlay, "freshclam")?);
    for (name, block) in [("clamd", &clamd), ("freshclam", &freshclam)] {
        for line in [
            "read_only: true",
            "cap_drop: [ALL]",
            "- no-new-privileges:true",
            "user: \"1000:1000\"",
            "restart: unless-stopped",
            "waqf.antivirus-sha256: ${WAQF_ANTIVIRUS_SHA:-}",
        ] {
            assert!(has_line(block, line), "{name} : {line}");
        }
        for key in ["mem_limit: ", "memswap_limit: ", "pids_limit: ", "cpus: ", "logging: "] {
            assert!(block.lines().any(|l| l.trim_start().starts_with(key)), "{name} : {key}");
        }
        for banned in ["secrets", "ports:", "environment", "pgsocket", "WAQF_BLOBS", "render_exchange"] {
            assert!(!block.contains(banned), "{name} : {banned}");
        }
        let image = block.lines().find_map(|l| l.trim().strip_prefix("image: ")).ok_or("image")?;
        assert!(image.starts_with("clamav/clamav-debian:") && image.contains("@sha256:"), "{image}");
    }
    assert!(has_line(&clamd, "network_mode: none") && !clamd.contains("networks:"));
    assert!(has_line(&clamd, "- signatures:/var/lib/clamav:ro"), "clamd ne change pas ses signatures");
    assert!(has_line(&freshclam, "networks: [signatures]") && !freshclam.contains("clamd_socket"));
    for line in
        ["com.docker.network.bridge.name: waqf-av", "enable_ipv6: false", "o: uid=1000,gid=65532,mode=0750,size=1m"]
    {
        assert!(has_line(&overlay, line), "{line}");
    }
    Ok(())
}

/// Les réglages de `clamd` sans lesquels un fichier pas analysé en entier serait dit sain, ou un fichier rangé, refusé.
#[test]
fn ac_p1_t7_clamd_config_fails_closed() -> TestResult {
    let config = read("antivirus/clamd.conf")?;
    for line in ["AlertExceedsMax yes", "AlertEncrypted yes", "LocalSocket /run/waqf-clamd/clamd.sock"] {
        assert!(has_line(&config, line), "{line}");
    }
    assert!(!config.contains("TCPSocket"), "aucun port");
    let value = |key: &str| config.lines().find_map(|l| l.strip_prefix(key)).map(|v| v.trim().trim_end_matches('M'));
    let stream: usize = value("StreamMaxLength").ok_or("StreamMaxLength")?.parse()?;
    assert!(stream * domain::limits::MIB > domain::limits::MAX_RAW_EMAIL_BYTES);
    let scan: u128 = value("MaxScanTime").ok_or("MaxScanTime")?.parse()?;
    assert!(scan < domain::limits::ANTIVIRUS_DEADLINE.as_millis(), "l'analyse finit avant l'attente de app");
    Ok(())
}

/// P6-T11c2, ADR 0031 §3 : le relais vers les services d'IA est une option. Il n'a ni secret, ni volume, ni port publié, ne voit que
/// `app`, et ne sort que par son pont filtré ; `app` n'y gagne qu'un réseau sans sortie.
#[test]
fn ac_p6_t11_relay_overlay_isolated() -> TestResult {
    assert!(!read("compose.yaml")?.contains("  relay:"), "la pile ordinaire n'a pas de relais");
    let overlay = read("compose.relay.yaml")?;
    let app = service(&overlay, "app")?;
    assert_eq!(app.trim_end(), "  app:\n    networks: [relay]", "rien d'autre pour app");
    let relay = service(&overlay, "relay")?;
    for line in [
        "entrypoint: [\"/usr/local/bin/relay\"]",
        "command: \"0.0.0.0:3128 ${WAQF_AI_HOSTS:-}\"",
        "read_only: true",
        "cap_drop: [ALL]",
        "- no-new-privileges:true",
        "networks: [relay, ai]",
        "max-size: \"10m\"",
        "max-file: \"5\"",
        "mem_limit: 128m",
        "pids_limit: 64",
    ] {
        assert!(has_line(&relay, line), "relay : {line}");
    }
    assert!(relay.contains(APP_IMAGE), "même image signée que l'application");
    for forbidden in ["secrets:", "volumes:", "ports:", "environment:", "group_add:", "user:"] {
        assert!(!relay.contains(forbidden), "relay : {forbidden}");
    }
    let networks = overlay.split("\nnetworks:\n").nth(1).ok_or("clé networks absente")?;
    let (inside, outside) = (block(networks, "relay").ok_or("relay")?, block(networks, "ai").ok_or("ai")?);
    assert!(has_line(&inside, "internal: true"), "entre app et le relais, aucune sortie");
    assert!(has_line(&outside, "com.docker.network.bridge.name: waqf-ai") && has_line(&outside, "enable_ipv6: false"));
    Ok(())
}

/// P1-T25e, ADR 0021 : le service de voix est une option. Il n'a ni secret, ni port publié, ni sortie, et ne voit que `app`, qui n'y gagne
/// qu'un réseau sans sortie. Le moteur est une image épinglée, le modèle un fichier en lecture seule.
#[test]
fn ac_p1_t25_voice_overlay_isolated() -> TestResult {
    assert!(!read("compose.yaml")?.contains("  voice:"), "la pile ordinaire n'a pas de voix");
    let overlay = read("compose.voice.yaml")?;
    let app = service(&overlay, "app")?;
    let app: Vec<_> = app.lines().filter(|line| !line.trim().is_empty() && !line.trim().starts_with('#')).collect();
    assert_eq!(app, ["  app:", "    networks: [voice]"], "rien d'autre pour app");
    let voice = service(&overlay, "voice")?;
    for line in [
        "user: \"65532:65532\"",
        "- /v1/audio/transcriptions",
        "read_only: true",
        "cap_drop: [ALL]",
        "- no-new-privileges:true",
        "networks: [voice]",
        "create_host_path: false",
        "max-size: \"10m\"",
        "max-file: \"5\"",
        "mem_limit: ${WAQF_VOICE_MEMORY:-768m}",
        "memswap_limit: ${WAQF_VOICE_MEMORY:-768m}",
        "pids_limit: 64",
    ] {
        assert!(has_line(&voice, line), "voice : {line}");
    }
    assert!(voice.contains("whisper.cpp:main@sha256:"), "image épinglée");
    for forbidden in ["secrets:", "ports:", "environment:", "group_add:", "tmpfs:", "--convert"] {
        assert!(!voice.contains(forbidden), "voice : {forbidden}");
    }
    let networks = overlay.split("\nnetworks:\n").nth(1).ok_or("clé networks absente")?;
    assert!(has_line(&block(networks, "voice").ok_or("voice")?, "internal: true"), "aucune sortie");
    Ok(())
}
