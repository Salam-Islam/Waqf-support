//! `deploy/staging/restore-check.sh` (audit du 9 déc. 2026, M8 et M11), sans Docker : `docker` est remplacé par un script
//! qui note ses arguments et répond à la place de PostgreSQL. La dernière sauvegarde est restaurée dans une base
//! jetable, sa chaîne d'audit et celle de la base en service sont vérifiées, la tête de la chaîne sauvegardée doit
//! exister à l'identique en service, et la base jetable est toujours supprimée.

use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

type TestResult = Result<(), Box<dyn Error>>;

const HEAD: &str = "42 00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> Result<Self, Box<dyn Error>> {
        let dir = std::env::temp_dir().join(format!("waqf-restore-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("bin"))?;
        fs::create_dir_all(dir.join("backups"))?;
        let log = dir.join("calls.log");
        // Chaque requête arrive sur l'entrée standard de `psql` : le faux la note et répond selon la base visée.
        let body = format!(
            "#!/bin/sh\n\
             case \"$*\" in\n\
             'ps '*) echo \"docker $*\" >> '{log}'; echo cid123 ;;\n\
             *pg_restore*) echo \"docker $*\" >> '{log}'; grep -q PGDMP && [ -z \"${{FAKE_RESTORE_FAIL:-}}\" ] ;;\n\
             *psql*) q=$(cat); echo \"docker $* <<< $q\" >> '{log}'\n\
               case \"$* $q\" in\n\
               *'-v seq='*) echo \"${{FAKE_HEAD_FOUND-1}}\" ;;\n\
               *waqf_restore_check*verify_chain*) echo \"${{FAKE_RESTORED_CHAIN-intact}}\" ;;\n\
               *verify_chain*) echo \"${{FAKE_LIVE_CHAIN-intact}}\" ;;\n\
               *_sqlx_migrations*) echo \"${{FAKE_MIGRATIONS-26}}\" ;;\n\
               *'ORDER BY seq DESC'*) echo \"${{FAKE_HEAD-{HEAD}}}\" ;;\n\
               esac ;;\n\
             *) echo \"docker $*\" >> '{log}' ;;\n\
             esac\n",
            log = log.display()
        );
        let path = dir.join("bin/docker");
        fs::write(&path, body)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        Ok(Self(dir))
    }

    fn backups(&self) -> PathBuf {
        self.0.join("backups")
    }

    /// Une sauvegarde complète : l'export et, à côté, le fichier des rôles.
    fn backup(&self, stamp: &str) -> TestResult {
        fs::write(self.backups().join(format!("waqf-{stamp}.dump")), format!("PGDMP-{stamp}"))?;
        fs::write(self.backups().join(format!("waqf-{stamp}.roles.sql")), "CREATE ROLE app_rw;\n")?;
        Ok(())
    }

    fn run(&self, env: &[(&str, &str)]) -> Result<Output, Box<dyn Error>> {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/staging/restore-check.sh");
        let path = format!("{}:/usr/bin:/bin", self.0.join("bin").display());
        let out = Command::new("bash")
            .arg(script)
            .env_clear()
            .env("PATH", path)
            .env("WAQF_BACKUPS", self.backups())
            .envs(env.iter().copied())
            .output()?;
        Ok(out)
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

fn dropped_last(calls: &str) -> bool {
    calls.lines().last().is_some_and(|l| l.contains("DROP DATABASE IF EXISTS waqf_restore_check"))
}

#[test]
fn ac_p0_t9c_restore_check_restores_latest_and_verifies() -> TestResult {
    let sandbox = Sandbox::new("ok")?;
    sandbox.backup("20260101T031700Z")?;
    sandbox.backup("20260102T031700Z")?;
    let out = sandbox.run(&[])?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let calls = sandbox.calls();
    let restore = calls.lines().find(|l| l.contains("pg_restore")).ok_or("pg_restore non lancé")?;
    assert!(restore.contains("--exit-on-error") && restore.contains("-d waqf_restore_check"), "{restore}");
    assert!(
        !restore.contains("-d waqf ") && !restore.contains("--clean"),
        "jamais dans la base en service : {restore}"
    );
    assert!(calls.contains("CREATE DATABASE waqf_restore_check"), "base jetable créée : {calls}");
    assert!(dropped_last(&calls), "base jetable supprimée à la fin : {calls}");
    // La tête de la chaîne sauvegardée est cherchée en service par variables psql, jamais collée dans la requête.
    let head = calls.lines().find(|l| l.contains("-v seq=")).ok_or("tête non cherchée en service")?;
    assert!(head.contains("-v seq=42") && head.contains("-v hash=0011"), "{head}");
    assert!(head.contains(":'hash'") && !head.contains("waqf_restore_check"), "{head}");
    assert!(calls.contains("PGPASSWORD=$(cat /run/secrets/superuser_password)"), "secret lu dans le conteneur");
    let last = fs::read_to_string(sandbox.backups().join("restore-check.last"))?;
    assert!(last.starts_with("OK ") && last.contains("waqf-20260102T031700Z.dump"), "résultat consigné : {last}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("waqf-20260102T031700Z.dump"), "la plus récente");
    Ok(())
}

#[test]
fn ac_p0_t9c_restore_check_fails_on_any_broken_proof() -> TestResult {
    let cases: [(&str, &str, &str); 6] = [
        ("FAKE_RESTORE_FAIL", "1", "restauration en échec"),
        ("FAKE_RESTORED_CHAIN", "17", "chaîne d'audit rompue dans la sauvegarde"),
        ("FAKE_LIVE_CHAIN", "17", "chaîne d'audit rompue en service"),
        ("FAKE_HEAD_FOUND", "0", "tête sauvegardée absente en service (journal réécrit ou tronqué)"),
        ("FAKE_MIGRATIONS", "0", "sauvegarde sans schéma"),
        ("FAKE_HEAD", "42 pas-une-empreinte", "tête illisible"),
    ];
    for (var, value, case) in cases {
        let sandbox = Sandbox::new(var)?;
        sandbox.backup("20260102T031700Z")?;
        fs::write(sandbox.backups().join("restore-check.last"), "OK ancien\n")?;
        let out = sandbox.run(&[(var, value)])?;
        assert!(!out.status.success(), "{case} : le contrôle doit échouer");
        assert!(dropped_last(&sandbox.calls()), "{case} : base jetable supprimée même en échec");
        let last = fs::read_to_string(sandbox.backups().join("restore-check.last"))?;
        assert!(last.starts_with("ECHEC "), "{case} : l'échec remplace l'ancien résultat : {last}");
    }
    Ok(())
}

/// Un journal d'audit encore vide dans la sauvegarde n'a pas de tête à retrouver : le reste est quand même vérifié.
#[test]
fn ac_p0_t9c_restore_check_accepts_empty_audit_log() -> TestResult {
    let sandbox = Sandbox::new("empty")?;
    sandbox.backup("20260102T031700Z")?;
    let out = sandbox.run(&[("FAKE_HEAD", "")])?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(!sandbox.calls().contains("-v seq="), "aucune tête à chercher");
    Ok(())
}

#[test]
fn ac_p0_t9c_restore_check_needs_dump_and_roles() -> TestResult {
    let sandbox = Sandbox::new("none")?;
    let out = sandbox.run(&[])?;
    assert!(!out.status.success(), "aucune sauvegarde : échec");
    assert!(!sandbox.calls().contains("pg_restore"), "rien à restaurer");
    sandbox.backup("20260102T031700Z")?;
    fs::write(sandbox.backups().join("waqf-20260102T031700Z.roles.sql"), "")?;
    let out = sandbox.run(&[])?;
    assert!(!out.status.success(), "fichier des rôles vide : échec");
    assert!(String::from_utf8_lossy(&out.stderr).contains("rôles"), "le message nomme les rôles");
    Ok(())
}

#[test]
fn ac_p0_t9c_restore_check_weekly_unit_sandboxed_and_installed() -> TestResult {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/staging");
    let service = fs::read_to_string(dir.join("waqf-restore-check.service"))?;
    for line in [
        "Type=oneshot",
        "User=deploy",
        "Environment=WAQF_BACKUPS=/srv/waqf/backups",
        "ExecStart=/srv/waqf/staging/restore-check.sh",
        "NoNewPrivileges=true",
        "ProtectSystem=strict",
        "ReadWritePaths=/srv/waqf/backups",
        "PrivateTmp=true",
    ] {
        assert!(service.lines().any(|l| l.trim() == line), "service : {line} attendu");
    }
    let timer = fs::read_to_string(dir.join("waqf-restore-check.timer"))?;
    for line in ["OnCalendar=Sun *-*-* 04:17:00 UTC", "Persistent=true"] {
        assert!(timer.lines().any(|l| l.trim() == line), "timer : {line} attendu");
    }
    let setup = fs::read_to_string(dir.join("setup-server.sh"))?;
    assert!(setup.contains("waqf-restore-check.service waqf-restore-check.timer"), "unités installées");
    assert!(
        setup.contains("systemctl enable --now waqf-backup.timer waqf-backup-check.timer waqf-restore-check.timer"),
        "minuterie activée"
    );
    Ok(())
}
