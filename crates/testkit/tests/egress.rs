//! Sortie « courrier » du staging (P0-T9c4), lue sans Docker ni droits root. L'application reste coupée d'Internet,
//! sauf vers les serveurs de courrier : un réseau à part (`mail`, pont `waqf-mail`) que seul `app` rejoint, filtré sur
//! l'hôte par `waqf-egress.sh` (ports 465, 587 et 993, plus le DNS ; tout le reste est jeté, y compris ce qui vise
//! l'hôte lui-même et tout IPv6). Le filtre est exigé avant
//! Docker au démarrage, et `deploy.sh` refuse de livrer s'il n'est pas actif. `iptables` et `systemctl` sont simulés.

use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

type TestResult = Result<(), Box<dyn Error>>;

fn staging() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/stack")
}

fn read(name: &str) -> Result<String, Box<dyn Error>> {
    Ok(fs::read_to_string(staging().join(name))?)
}

/// Bloc `  nom:` d'une clé de premier niveau, jusqu'à la clé suivante de même niveau.
fn block(text: &str, name: &str) -> Result<String, Box<dyn Error>> {
    let header = format!("  {name}:");
    let mut lines = text.lines().skip_while(|l| *l != header);
    lines.next().ok_or_else(|| format!("bloc {name} absent"))?;
    let body: Vec<&str> = lines.take_while(|l| l.starts_with("   ") || l.trim().is_empty()).collect();
    Ok(body.join("\n"))
}

fn has_line(text: &str, line: &str) -> bool {
    text.lines().any(|l| l.trim() == line)
}

/// Dossier jetable avec des outils simulés qui notent leurs arguments (et leur entrée standard) dans `calls.log`.
fn sandbox(name: &str, tools: &[(&str, &str)]) -> Result<PathBuf, Box<dyn Error>> {
    let dir = std::env::temp_dir().join(format!("waqf-egress-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("bin"))?;
    for (tool, body) in tools {
        let script = format!("#!/bin/sh\necho \"{tool} $*\" >> '{}'\n{body}\n", dir.join("calls.log").display());
        let path = dir.join("bin").join(tool);
        fs::write(&path, script)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    }
    Ok(dir)
}

#[test]
fn ac_p0_t9c_mail_network_for_app_only() -> TestResult {
    let compose = read("compose.yaml")?;
    for service in ["caddy", "postgres", "migrate", "bootstrap"] {
        assert!(!block(&compose, service)?.contains("mail"), "{service} ne rejoint pas le réseau du courrier");
    }
    assert!(
        has_line(&block(&compose, "app")?, "networks: [internal, mail]"),
        "app : réseau interne et courrier, rien d'autre"
    );

    // Le pont porte un nom fixe : c'est lui que le filtre de l'hôte désigne. IPv4 seulement (le filtre est en IPv4).
    let networks = compose.split("\nnetworks:\n").nth(1).ok_or("clé networks absente")?;
    let mail = block(networks, "mail")?;
    assert!(has_line(&mail, "com.docker.network.bridge.name: waqf-mail"), "pont nommé waqf-mail");
    assert!(has_line(&mail, "enable_ipv6: false"), "pas d'IPv6 sur le réseau du courrier");
    assert!(has_line(&block(networks, "internal")?, "internal: true"), "le réseau interne reste sans sortie");
    Ok(())
}

#[test]
fn ac_p0_t9c_egress_filter_allows_mail_ports_only() -> TestResult {
    // `iptables -C` répond « absent » : le saut n'est pas encore posé.
    let absent = "case \"$*\" in *' -C '*) exit 1;; esac";
    let restore = "cat >> \"$(dirname \"$0\")/../rules\"";
    let dir = sandbox("filter", &[("iptables", absent), ("ip6tables", absent), ("iptables-restore", restore)])?;
    let out = Command::new("bash")
        .arg(staging().join("waqf-egress.sh"))
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", dir.join("bin").display()))
        .env("WAQF_EGRESS", dir.join("ponts"))
        .stdin(Stdio::null())
        .output()?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    // Chaîne remplacée d'un seul coup (jamais vidée puis remplie : pas d'instant sans filtre).
    let calls = fs::read_to_string(dir.join("calls.log"))?;
    assert!(has_line(&calls, "iptables-restore -w --noflush"), "{calls}");
    let rules = fs::read_to_string(dir.join("rules"))?;
    let expected = [
        "*filter",
        ":WAQF-MAIL - [0:0]",
        ":WAQF-AV - [0:0]",
        ":WAQF-AI - [0:0]",
        "-A WAQF-MAIL -p tcp -m multiport --dports 465,587,993 -j RETURN",
        "-A WAQF-MAIL -p udp --dport 53 -j RETURN",
        "-A WAQF-MAIL -p tcp --dport 53 -j RETURN",
        "-A WAQF-MAIL -j DROP",
        "-A WAQF-AV -p tcp --dport 443 -j RETURN",
        "-A WAQF-AV -p udp --dport 53 -j RETURN",
        "-A WAQF-AV -p tcp --dport 53 -j RETURN",
        "-A WAQF-AV -j DROP",
        "-A WAQF-AI -p tcp --dport 443 -j RETURN",
        "-A WAQF-AI -p udp --dport 53 -j RETURN",
        "-A WAQF-AI -p tcp --dport 53 -j RETURN",
        "-A WAQF-AI -j DROP",
        "COMMIT",
    ];
    assert_eq!(rules.lines().collect::<Vec<_>>(), expected, "ports du courrier et DNS, puis tout est jeté");
    // Tout ce qui entre par le pont du courrier passe par cette chaîne, en tête de DOCKER-USER ; les règles des autres
    // (DOCKER-USER n'est jamais vidée) restent en place.
    assert!(has_line(&calls, "iptables -w -I DOCKER-USER -i waqf-mail -j WAQF-MAIL"), "{calls}");
    assert!(!calls.contains("-F DOCKER-USER") && !rules.contains(":DOCKER-USER"), "DOCKER-USER jamais vidée");
    // DOCKER-USER ne voit pas ce qui vise l'hôte lui-même (SSH, passerelle du pont) : jeté dans INPUT. Et aucun IPv6.
    for rule in [
        "iptables -w -I INPUT -i waqf-mail -j DROP",
        "ip6tables -w -I DOCKER-USER -i waqf-mail -j DROP",
        "ip6tables -w -I INPUT -i waqf-mail -j DROP",
        "iptables -w -I DOCKER-USER -i waqf-av -j WAQF-AV",
        "iptables -w -I INPUT -i waqf-av -j DROP",
        "ip6tables -w -I DOCKER-USER -i waqf-av -j DROP",
        "ip6tables -w -I INPUT -i waqf-av -j DROP",
        "iptables -w -I DOCKER-USER -i waqf-ai -j WAQF-AI",
        "iptables -w -I INPUT -i waqf-ai -j DROP",
        "ip6tables -w -I DOCKER-USER -i waqf-ai -j DROP",
        "ip6tables -w -I INPUT -i waqf-ai -j DROP",
    ] {
        assert!(has_line(&calls, rule), "{rule} attendu : {calls}");
    }

    // Tout posé : les ponts filtrés sont nommés, pour `deploy.sh` (P1-T7c2, P6-T11c2).
    assert_eq!(fs::read_to_string(dir.join("ponts"))?, "waqf-mail\nwaqf-av\nwaqf-ai\n");

    // Deuxième passage, sauts déjà posés (`-C` répond « présent ») : aucun doublon.
    let again =
        sandbox("again", &[("iptables", "true"), ("ip6tables", "true"), ("iptables-restore", "cat >/dev/null")])?;
    let out = Command::new("bash")
        .arg(staging().join("waqf-egress.sh"))
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", again.join("bin").display()))
        .env("WAQF_EGRESS", again.join("ponts"))
        .stdin(Stdio::null())
        .output()?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(!fs::read_to_string(again.join("calls.log"))?.contains(" -I "), "saut posé deux fois");
    let _ = fs::remove_dir_all(again);
    let _ = fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn ac_p0_t9c_egress_filter_fails_closed() -> TestResult {
    // Règles refusées par le noyau : le script échoue, donc l'unité aussi, et Docker (qui l'exige) ne démarre pas.
    let dir = sandbox("closed", &[("iptables", "true"), ("ip6tables", "true"), ("iptables-restore", "exit 1")])?;
    fs::write(dir.join("ponts"), "waqf-mail\nwaqf-av\n")?;
    let out = Command::new("bash")
        .arg(staging().join("waqf-egress.sh"))
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", dir.join("bin").display()))
        .env("WAQF_EGRESS", dir.join("ponts"))
        .output()?;
    assert!(!out.status.success(), "échec des règles ignoré");
    assert!(!dir.join("ponts").exists(), "un filtre pas posé n'est pas annoncé");
    let _ = fs::remove_dir_all(dir);

    let unit = read("waqf-egress.service")?;
    for line in [
        "Before=docker.service",
        "Type=oneshot",
        "RemainAfterExit=yes",
        "ExecStart=/usr/local/sbin/waqf-egress.sh",
        "RequiredBy=docker.service",
    ] {
        assert!(has_line(&unit, line), "waqf-egress.service : {line} attendu");
    }
    // Installé par root hors du dossier de la pile (que `deploy` peut modifier), puis activé.
    let setup = read("setup-server.sh")?;
    for line in [
        "install -m 755 -o root -g root \"$here/waqf-egress.sh\" /usr/local/sbin/waqf-egress.sh",
        "install -m 644 -o root -g root \"$here/waqf-egress.service\" /etc/systemd/system/waqf-egress.service",
        "/usr/local/sbin/waqf-egress.sh",
        "systemctl enable --now waqf-egress.service >/dev/null",
    ] {
        assert!(has_line(&setup, line), "setup-server.sh : {line} attendu");
    }
    Ok(())
}

#[test]
fn ac_p0_t9c_deploy_refuses_without_egress_filter() -> TestResult {
    let tools = [
        ("cosign", "true"),
        ("docker", "true"),
        ("curl", "true"),
        ("sleep", "true"),
        ("systemctl", "[ \"$*\" = 'is-active --quiet waqf-egress.service' ] && exit 3"),
    ];
    let dir = sandbox("deploy", &tools)?;
    fs::create_dir_all(dir.join("state"))?;
    fs::create_dir_all(dir.join("blobs"))?;
    let out = Command::new("bash")
        .arg(staging().join("deploy.sh"))
        .arg(format!("sha256:{}", "a".repeat(64)))
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", dir.join("bin").display()))
        .env("WAQF_STATE", dir.join("state"))
        .env("WAQF_DOMAIN", "staging.example.org")
        .env("WAQF_BLOBS", dir.join("blobs"))
        .output()?;
    assert!(!out.status.success(), "livraison acceptée sans filtre de sortie");
    assert!(String::from_utf8_lossy(&out.stderr).contains("waqf-egress"), "message sans le nom de l'unité");
    let calls = fs::read_to_string(dir.join("calls.log"))?;
    assert!(has_line(&calls, "systemctl is-active --quiet waqf-egress.service"), "{calls}");
    assert!(!calls.contains("docker "), "aucune commande Docker sans le filtre : {calls}");
    let _ = fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn ac_p0_t9c_mail_secrets_for_app_only() -> TestResult {
    let compose = read("compose.yaml")?;
    let app = block(&compose, "app")?;
    for secret in ["reply_key", "mailbox-support"] {
        assert!(has_line(&app, &format!("- {secret}")), "app lit {secret}");
        for service in ["caddy", "postgres", "migrate", "bootstrap"] {
            assert!(!has_line(&block(&compose, service)?, &format!("- {secret}")), "{service} ne lit pas {secret}");
        }
        let file = format!("file: ${{WAQF_SECRETS:?dossier des secrets exigé}}/{secret}");
        assert!(has_line(&compose, &file), "secret {secret} pris dans WAQF_SECRETS");
    }
    // Le dossier des mots de passe posés à la main (P2-T38c) : en lecture, pour `app` seul.
    let folder = "- ${WAQF_SECRETS:?dossier des secrets exigé}/mailboxes:/run/secrets/mailboxes:ro";
    assert!(has_line(&app, folder));
    assert_eq!(compose.matches("/mailboxes:ro").count(), 1, "aucun autre service");
    // `reply_key` est aléatoire comme les autres ; le mot de passe de la boîte est un fichier vide que seul le
    // propriétaire remplit (jamais généré, jamais affiché), aux mêmes droits.
    let setup = read("setup-server.sh")?;
    assert!(has_line(
        &setup,
        "for name in csrf_key db_password db_ro_password ip_hash_key migrator_password superuser_password reply_key; do"
    ));
    assert!(has_line(
        &setup,
        "[[ -e /srv/waqf/secrets/mailbox-support ]] || install -m 0440 -o root -g waqf-secrets /dev/null /srv/waqf/secrets/mailbox-support"
    ));
    assert!(has_line(&setup, "install -d -m 750 -o root -g waqf-secrets /srv/waqf/secrets/mailboxes"));
    Ok(())
}
