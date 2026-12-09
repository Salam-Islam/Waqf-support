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
const LIVE_HEAD: &str = "45 ffeeddccbbaa99887766554433221100ffeeddccbbaa99887766554433221100";
const OLD_HEAD: &str = "7 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> Result<Self, Box<dyn Error>> {
        let dir = std::env::temp_dir().join(format!("waqf-restore-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("bin"))?;
        fs::create_dir_all(dir.join("backups"))?;
        let log = dir.join("calls.log");
        // Chaque requête arrive sur l'entrée standard de `psql` : le faux la note et répond selon la base visée.
        // `FAKE_PSQL_FAIL=<mot>` fait échouer la requête qui contient ce mot ; `FAKE_DROP_FAIL` fait échouer la
        // suppression finale (la deuxième) de la base jetable.
        let body = format!(
            "#!/bin/sh\n\
             case \"$*\" in\n\
             'ps '*) echo \"docker $*\" >> '{log}'; [ -z \"${{FAKE_PS_FAIL:-}}\" ] || exit 1; echo \"${{FAKE_CID-cid123}}\" ;;\n\
             *'df -Pk'*) echo \"docker $*\" >> '{log}'; echo \"${{FAKE_FREE_KB-900000}}\" ;;\n\
             *pg_restore*) echo \"docker $*\" >> '{log}'; grep -q PGDMP && [ -z \"${{FAKE_RESTORE_FAIL:-}}\" ] ;;\n\
             *psql*) q=$(cat); echo \"docker $* <<< $q\" | tr '\\n' ' ' >> '{log}'; echo >> '{log}'\n\
               if [ -n \"${{FAKE_PSQL_FAIL:-}}\" ]; then case \"$* $q\" in *\"$FAKE_PSQL_FAIL\"*) exit 3 ;; esac; fi\n\
               case \"$* $q\" in\n\
               *'DROP DATABASE'*) n=$(grep -c 'DROP DATABASE' '{log}'); [ -z \"${{FAKE_DROP_FAIL:-}}\" ] || [ \"$n\" -ne 2 ] ;;\n\
               *pg_database_size*) echo \"${{FAKE_SIZE_KB-1000}}\" ;;\n\
               *'COPY kept'*) echo \"${{FAKE_MISSING-0}}\" ;;\n\
               *waqf_restore_check*verify_chain*) echo \"${{FAKE_RESTORED_CHAIN-intact}}\" ;;\n\
               *verify_chain*) echo \"${{FAKE_LIVE_CHAIN-intact}}\" ;;\n\
               *_sqlx_migrations*) echo \"${{FAKE_MIGRATIONS-26}}\" ;;\n\
               *waqf_restore_check*'ORDER BY seq DESC'*) echo \"${{FAKE_HEAD-{HEAD}}}\" ;;\n\
               *'ORDER BY seq DESC'*) echo \"${{FAKE_LIVE_HEAD-{LIVE_HEAD}}}\" ;;\n\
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

/// La base jetable est supprimée après la restauration (le premier DROP, avant la création, ne compte pas).
fn dropped_after_restore(calls: &str) -> bool {
    let lines: Vec<&str> = calls.lines().collect();
    let restore = lines.iter().position(|l| l.contains("pg_restore"));
    let drop = lines.iter().rposition(|l| l.contains("DROP DATABASE IF EXISTS waqf_restore_check WITH (FORCE)"));
    matches!((restore, drop), (Some(r), Some(d)) if d > r)
}

fn last_result(sandbox: &Sandbox) -> Result<String, Box<dyn Error>> {
    Ok(fs::read_to_string(sandbox.backups().join("restore-check.last"))?)
}

#[test]
fn ac_p0_t9c_restore_check_restores_latest_and_verifies() -> TestResult {
    let sandbox = Sandbox::new("ok")?;
    sandbox.backup("20260101T031700Z")?;
    sandbox.backup("20260102T031700Z")?;
    // Une sauvegarde d'avant migration plus récente n'est pas celle qu'on contrôle : la nocturne l'est.
    fs::write(sandbox.backups().join("avant-migration-20260103T000000Z.dump"), "PGDMP-avant")?;
    fs::write(sandbox.backups().join("audit-heads.log"), format!("{OLD_HEAD}\n"))?;
    let out = sandbox.run(&[])?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let calls = sandbox.calls();
    let restore = calls.lines().find(|l| l.contains("pg_restore")).ok_or("pg_restore non lancé")?;
    assert!(restore.contains("--exit-on-error") && restore.contains("-d waqf_restore_check"), "{restore}");
    assert!(
        !restore.contains("-d waqf ") && !restore.contains("--clean"),
        "jamais dans la base en service : {restore}"
    );
    let create = calls.lines().find(|l| l.contains("CREATE DATABASE waqf_restore_check")).ok_or("base non créée")?;
    assert!(
        create.contains("OWNER migrator") && create.contains("REVOKE ALL ON DATABASE waqf_restore_check FROM PUBLIC")
    );
    assert!(dropped_after_restore(&calls), "base jetable supprimée après la restauration : {calls}");
    // Les têtes (celle de la sauvegarde, celles des contrôles précédents) sont données en données à la base en service.
    let heads = calls.lines().find(|l| l.contains("COPY kept")).ok_or("têtes non cherchées en service")?;
    assert!(heads.contains(HEAD) && heads.contains(OLD_HEAD) && heads.contains("-d \"$1\" sh waqf <<<"), "{heads}");
    assert!(calls.contains("PGPASSWORD=$(cat /run/secrets/superuser_password)"), "secret lu dans le conteneur");
    let last = last_result(&sandbox)?;
    assert!(last.starts_with("OK ") && last.contains("waqf-20260102T031700Z.dump"), "résultat consigné : {last}");
    // La tête en service est relevée pour les contrôles suivants, sans perdre les anciennes.
    let kept = fs::read_to_string(sandbox.backups().join("audit-heads.log"))?;
    assert_eq!(kept, format!("{OLD_HEAD}\n{LIVE_HEAD}\n"));
    // Un second passage ne duplique pas la même tête.
    assert!(sandbox.run(&[])?.status.success());
    assert_eq!(fs::read_to_string(sandbox.backups().join("audit-heads.log"))?, format!("{OLD_HEAD}\n{LIVE_HEAD}\n"));
    Ok(())
}

#[test]
fn ac_p0_t9c_restore_check_fails_on_any_broken_proof() -> TestResult {
    // (variable du faux docker, valeur, morceau attendu du message d'échec)
    let cases: [(&str, &str, &str); 15] = [
        ("FAKE_RESTORE_FAIL", "1", "restauration de"),
        ("FAKE_RESTORED_CHAIN", "17", "rompue dans la sauvegarde"),
        ("FAKE_LIVE_CHAIN", "17", "rompue en service"),
        ("FAKE_MISSING", "1", "n'existent plus à l'identique en service"),
        ("FAKE_MIGRATIONS", "0", "sans schéma"),
        ("FAKE_HEAD", "42 pas-une-empreinte", "relevé de tête d'audit illisible"),
        ("FAKE_LIVE_HEAD", "x'; DROP TABLE t; --", "tête de la chaîne en service illisible"),
        ("FAKE_FREE_KB", "2999", "pas assez de place"),
        ("FAKE_DROP_FAIL", "1", "impossible à supprimer"),
        ("FAKE_PSQL_FAIL", "CREATE DATABASE", "impossible à créer"),
        ("FAKE_PSQL_FAIL", "_sqlx_migrations", "schéma restauré illisible"),
        ("FAKE_PSQL_FAIL", "verify_chain", "invérifiable"),
        ("FAKE_PSQL_FAIL", "COPY kept", "recherche des têtes"),
        ("FAKE_PS_FAIL", "1", "Docker ne répond pas"),
        ("FAKE_CID", "cid1\ncid2", "ou plusieurs"),
    ];
    for (var, value, expected) in cases {
        let sandbox = Sandbox::new(&format!("{var}-{}", expected.len()))?;
        sandbox.backup("20260102T031700Z")?;
        fs::write(sandbox.backups().join("restore-check.last"), "OK ancien\n")?;
        let out = sandbox.run(&[(var, value)])?;
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success(), "{var}={value} : le contrôle doit échouer");
        assert!(err.contains(expected), "{var}={value} : échec pour la bonne raison ({expected}) : {err}");
        let calls = sandbox.calls();
        if calls.contains("pg_restore") {
            assert!(dropped_after_restore(&calls), "{var} : base jetable supprimée même en échec : {calls}");
        }
        let last = last_result(&sandbox)?;
        assert!(
            last.starts_with("ECHEC ") && last.contains(expected),
            "{var} : l'échec remplace l'ancien résultat : {last}"
        );
        assert!(
            !sandbox.backups().join("audit-heads.log").exists(),
            "{var} : aucun relevé écrit par un contrôle en échec"
        );
    }
    Ok(())
}

/// Un relevé abîmé (fichier modifié à la main) arrête le contrôle avant toute requête : rien n'en est donné à la base.
#[test]
fn ac_p0_t9c_restore_check_refuses_tampered_heads_file() -> TestResult {
    let sandbox = Sandbox::new("heads")?;
    sandbox.backup("20260102T031700Z")?;
    fs::write(sandbox.backups().join("audit-heads.log"), format!("{OLD_HEAD}\n\\.\nDROP TABLE x;\n"))?;
    let out = sandbox.run(&[])?;
    assert!(!out.status.success(), "relevé abîmé : échec");
    assert!(!sandbox.calls().contains("COPY kept"), "rien n'est donné à la base");
    assert!(last_result(&sandbox)?.contains("illisible"));
    Ok(())
}

/// Un journal d'audit encore vide n'a pas de tête à retrouver ni à relever : le reste est quand même vérifié.
#[test]
fn ac_p0_t9c_restore_check_accepts_empty_audit_log() -> TestResult {
    let sandbox = Sandbox::new("empty")?;
    sandbox.backup("20260102T031700Z")?;
    let out = sandbox.run(&[("FAKE_HEAD", ""), ("FAKE_LIVE_HEAD", "")])?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(!sandbox.calls().contains("COPY kept"), "aucune tête à chercher");
    assert!(!sandbox.backups().join("audit-heads.log").exists(), "aucune tête à relever");
    Ok(())
}

#[test]
fn ac_p0_t9c_restore_check_needs_dump_and_roles() -> TestResult {
    let sandbox = Sandbox::new("none")?;
    let out = sandbox.run(&[])?;
    assert!(!out.status.success(), "aucune sauvegarde : échec");
    assert!(last_result(&sandbox)?.starts_with("ECHEC "), "échec consigné");
    let roles = sandbox.backups().join("waqf-20260102T031700Z.roles.sql");
    for content in [None, Some(""), Some("CREATE ROLE postgres;\n")] {
        sandbox.backup("20260102T031700Z")?;
        match content {
            None => fs::remove_file(&roles)?,
            Some(text) => fs::write(&roles, text)?,
        }
        let out = sandbox.run(&[])?;
        assert!(!out.status.success(), "rôles {content:?} : échec");
        assert!(String::from_utf8_lossy(&out.stderr).contains("rôles"), "le message nomme les rôles");
    }
    assert!(!sandbox.calls().contains("pg_restore"), "rien n'est restauré sans les rôles");
    Ok(())
}

#[test]
fn ac_p0_t9c_restore_check_weekly_unit_sandboxed_and_installed() -> TestResult {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/staging");
    let service = fs::read_to_string(dir.join("waqf-restore-check.service"))?;
    for line in [
        "Type=oneshot",
        "TimeoutStartSec=30min",
        "After=docker.service",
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
