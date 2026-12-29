//! `deploy/staging/restore-check.sh` (audit du 9 déc. 2026, M8 et M11), sans Docker : `docker` est remplacé par un script
//! qui note ses arguments et répond à la place de PostgreSQL. La dernière sauvegarde est restaurée dans une base
//! jetable, sa chaîne d'audit et celle de la base en service sont vérifiées, la tête de la chaîne sauvegardée doit
//! exister à l'identique en service, et la base jetable est toujours supprimée. Comptes et fichiers (P2-T7a) : ceux que
//! la base restaurée attend doivent être là.

use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

type TestResult = Result<(), Box<dyn Error>>;

const HEAD: &str = "42 00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
const LIVE_HEAD: &str = "45 ffeeddccbbaa99887766554433221100ffeeddccbbaa99887766554433221100";
const OLD_HEAD: &str = "7 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

const FILE: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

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
             'run '*) echo \"docker $*\" | tr '\\n' ' ' >> '{log}'; echo >> '{log}'; cat > '{log}.files'; n=$(grep -c . '{log}.files')\n\
               [ -z \"${{FAKE_BAD:-}}\" ] || echo \"$FAKE_BAD\"; echo \"fin ${{FAKE_READ:-$n $n}}\" ;;\n\
             'inspect '*Mounts*) echo \"${{FAKE_BLOBS-type=bind,source=/srv/waqf/blobs}}\" ;;\n\
             'inspect '*) echo sha256:pg ;;\n\
             'ps '*service=app*) echo \"docker $*\" >> '{log}'; echo \"${{FAKE_APP-app123}}\" ;;\n\
             'ps '*) echo \"docker $*\" >> '{log}'; [ -z \"${{FAKE_PS_FAIL:-}}\" ] || exit 1; echo \"${{FAKE_CID-cid123}}\" ;;\n\
             *'df -Pk'*) echo \"docker $*\" >> '{log}'; echo \"${{FAKE_FREE_KB-900000}}\" ;;\n\
             *pg_restore*) echo \"docker $*\" >> '{log}'; grep -q PGDMP && [ -z \"${{FAKE_RESTORE_FAIL:-}}\" ] ;;\n\
             *psql*) q=$(cat); echo \"docker $* <<< $q\" | tr '\\n' ' ' >> '{log}'; echo >> '{log}'\n\
               if [ -n \"${{FAKE_PSQL_FAIL:-}}\" ]; then case \"$* $q\" in *\"$FAKE_PSQL_FAIL\"*) exit 3 ;; esac; fi\n\
               case \"$* $q\" in\n\
               *'DROP DATABASE'*) n=$(grep -c 'DROP DATABASE' '{log}'); [ -z \"${{FAKE_DROP_FAIL:-}}\" ] || [ \"$n\" -ne 2 ] ;;\n\
               *pg_database_size*) echo \"${{FAKE_SIZE_KB-1000}}\" ;;\n\
               *'COPY expected'*) echo \"${{FAKE_LOST-0}}\" ;;\n\
               *'COPY suspects'*) echo \"${{FAKE_STILL_USED-}}\" ;;\n\
               *agent_passkeys*) echo \"${{FAKE_ACCOUNTS-a 1\np 2}}\" ;;\n\
               *reply_files*) echo \"${{FAKE_FILES-{FILE}}}\" ;;\n\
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
            .env("WAQF_RECHECK_SECONDS", "0")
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
    let cases: [(&str, &str, &str); 23] = [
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
        ("FAKE_LOST", "2", "2 compte(s) ou clé(s) d'accès en service absent(s)"),
        ("FAKE_LOST", "", "comparaison des comptes illisible"),
        ("FAKE_PSQL_FAIL", "agent_passkeys", "comptes en service illisibles"),
        ("FAKE_PSQL_FAIL", "reply_files", "liste des fichiers"),
        ("FAKE_APP", "", "conteneur app"),
        ("FAKE_BLOBS", "", "dossier des fichiers introuvable"),
        ("FAKE_READ", "0 0", "lecture des fichiers interrompue"),
        ("FAKE_BAD", "absent x'; DROP", "réponse illisible"),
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

/// P2-T7a : la base restaurée est comparée à celle en service pour les comptes, et chaque fichier qu'elle attend est
/// cherché sur le disque, en lecture seule, dans un conteneur sans réseau ni droit.
#[test]
fn ac_p2_t7_restore_drill_checks_accounts_and_files() -> TestResult {
    let sandbox = Sandbox::new("files")?;
    sandbox.backup("20260102T031700Z")?;
    let out = sandbox.run(&[])?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let calls = sandbox.calls();
    let accounts = calls.lines().find(|l| l.contains("FROM public.agent_passkeys")).ok_or("comptes non lus")?;
    assert!(accounts.contains("sh waqf <<<") && accounts.contains("2026-01-02 03:17:00+00"), "{accounts}");
    let compared = calls.lines().find(|l| l.contains("COPY expected")).ok_or("comptes non comparés")?;
    assert!(compared.contains("sh waqf_restore_check <<<") && compared.contains("SET ROLE app_rw"), "{compared}");
    let run = calls.lines().find(|l| l.starts_with("docker run")).ok_or("fichiers non lus")?;
    for part in [
        "--rm",
        "--network none",
        "--read-only",
        "--cap-drop ALL",
        "--user 65532:65532",
        "--pull never",
        "--init",
        "no-new-privileges",
        "sha256:pg -c",
        "bash 2000 900",
    ] {
        assert!(run.contains(part), "{part} : {run}");
    }
    assert!(run.contains("--mount type=bind,source=/srv/waqf/blobs,target=/blobs,readonly"), "lecture seule : {run}");
    let last = last_result(&sandbox)?;
    assert!(last.contains("comptes=1 clés=1 fichiers=1 lus=1 partis=0"), "{last}");
    Ok(())
}

/// Un fichier attendu et manquant n'est une perte que si la base en service le garde encore : sinon il a été purgé ou
/// effacé depuis la sauvegarde. La perte est dite en dernier, sans empêcher le relevé de la chaîne d'audit.
#[test]
fn ac_p2_t7_restore_drill_tells_lost_files_from_purged_ones() -> TestResult {
    let sandbox = Sandbox::new("lost")?;
    sandbox.backup("20260102T031700Z")?;
    for bad in ["absent", "altere"] {
        let bad = format!("{bad} {FILE}");
        let out = sandbox.run(&[("FAKE_BAD", &bad)])?;
        assert!(out.status.success(), "purgé depuis : {}", String::from_utf8_lossy(&out.stderr));
        assert!(last_result(&sandbox)?.contains("partis=1"));
        fs::remove_file(sandbox.backups().join("audit-heads.log"))?;
        let out = sandbox.run(&[("FAKE_BAD", &bad), ("FAKE_STILL_USED", FILE)])?;
        assert!(!out.status.success(), "fichier perdu : échec");
        let last = last_result(&sandbox)?;
        assert!(last.starts_with("ECHEC ") && last.contains("1 fichier(s)") && last.contains("0123456789ab"), "{last}");
        assert!(!last.contains(FILE), "empreinte abrégée");
        assert!(sandbox.backups().join("audit-heads.log").exists(), "la chaîne d'audit reste suivie");
        assert!(dropped_after_restore(&sandbox.calls()));
    }
    Ok(())
}

/// Un fichier abîmé est relu en premier au passage suivant : le tirage au sort ne peut pas le faire oublier. Réparé, il
/// sort de la liste.
#[test]
fn ac_p2_t7_restore_drill_rereads_damaged_files_first() -> TestResult {
    let sandbox = Sandbox::new("damaged")?;
    sandbox.backup("20260102T031700Z")?;
    let other = "f".repeat(64);
    let files = format!("{other}\n{FILE}");
    let asked = || fs::read_to_string(sandbox.0.join("calls.log.files"));
    let bad = format!("altere {FILE}");
    let broken = [("FAKE_FILES", files.as_str()), ("FAKE_BAD", &bad), ("FAKE_STILL_USED", FILE)];
    assert!(!sandbox.run(&broken)?.status.success());
    assert_eq!(asked()?, format!("{other}\n{FILE}\n"), "ordre du tirage");
    assert!(sandbox.run(&[("FAKE_FILES", &files)])?.status.success());
    assert_eq!(asked()?, format!("{FILE}\n{other}\n"), "l'abîmé d'abord");
    assert!(sandbox.run(&[("FAKE_FILES", &files)])?.status.success());
    assert_eq!(asked()?, format!("{other}\n{FILE}\n"), "réparé : oublié");
    Ok(())
}

/// Installation neuve : ni compte ni fichier, aucun conteneur lancé pour lire un dossier vide.
#[test]
fn ac_p2_t7_restore_drill_accepts_a_new_installation() -> TestResult {
    let sandbox = Sandbox::new("new")?;
    sandbox.backup("20260102T031700Z")?;
    let out = sandbox.run(&[("FAKE_ACCOUNTS", ""), ("FAKE_FILES", "")])?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(!sandbox.calls().contains("docker run") && !sandbox.calls().contains("COPY expected"));
    assert!(last_result(&sandbox)?.contains("comptes=0 clés=0 fichiers=0 lus=0 partis=0"));
    Ok(())
}

/// Le script et l'export complet désignent les mêmes fichiers « encore gardés » : une règle changée d'un seul côté
/// donnerait de fausses pertes ou en cacherait.
#[test]
fn ac_p2_t7_restore_drill_uses_the_export_rule_for_kept_files() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let words = |text: &str| text.replace("public.", "").split_whitespace().collect::<Vec<_>>().join(" ");
    let export = fs::read_to_string(root.join("crates/store/src/full_export.rs"))?;
    let rule = export.split("const KEPT: &str = \"").nth(1).and_then(|s| s.split(" ORDER BY 1").next());
    let script = fs::read_to_string(root.join("deploy/staging/restore-check.sh"))?;
    let used = script.split("readonly KEPT=\"").nth(1).and_then(|s| s.split('"').next());
    assert_eq!(words(used.ok_or("KEPT du script")?), words(rule.ok_or("KEPT de l'export")?));
    Ok(())
}
