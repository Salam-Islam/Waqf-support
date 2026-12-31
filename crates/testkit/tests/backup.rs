//! `deploy/stack/backup.sh` (P0-T9c1), sans Docker : `docker` est remplacé par un script qui note ses arguments et
//! écrit un faux export. La sauvegarde est vérifiée avant d'être gardée, ses droits sont 0600 dans un dossier 0700,
//! un échec ne laisse aucun fichier partiel et n'efface aucune sauvegarde, et seules les 14 dernières sont conservées.

use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

type TestResult = Result<(), Box<dyn Error>>;

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> Result<Self, Box<dyn Error>> {
        let dir = std::env::temp_dir().join(format!("waqf-backup-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("bin"))?;
        // `docker ps` donne un identifiant ; `exec … pg_dump` écrit un faux export (vide : FAKE_DUMP_EMPTY ; coupé en route : FAKE_DUMP_FAIL) ;
        // `exec … pg_restore --list` lit l'export et échoue s'il est vide ou marqué FAKE_RESTORE_FAIL.
        let log = dir.join("calls.log");
        let body = format!(
            "#!/bin/sh\necho \"docker $*\" >> '{log}'\n\
             case \"$*\" in\n\
             'ps '*) echo cid123 ;;\n\
             *psql*) [ -z \"${{FAKE_PSQL_FAIL:-}}\" ] || exit 1; printf '%s\\n' \"${{FAKE_BACKUP_DAYS:-}}\" ;;\n\
             *pg_dumpall*) [ -z \"${{FAKE_ROLES_FAIL:-}}\" ] || exit 1; [ -n \"${{FAKE_ROLES_EMPTY:-}}\" ] || printf 'CREATE ROLE app_rw;' ;;\n\
             *pg_dump*) [ -n \"${{FAKE_DUMP_EMPTY:-}}\" ] || printf 'PGDMP-fake'; [ -z \"${{FAKE_DUMP_FAIL:-}}\" ] ;;\n\
             *pg_restore*) grep -q PGDMP && [ -z \"${{FAKE_RESTORE_FAIL:-}}\" ] ;;\n\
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

    fn run(&self, env: &[(&str, &str)]) -> Result<Output, Box<dyn Error>> {
        self.run_with(&[], env)
    }

    fn run_with(&self, args: &[&str], env: &[(&str, &str)]) -> Result<Output, Box<dyn Error>> {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/stack/backup.sh");
        let path = format!("{}:/usr/bin:/bin", self.0.join("bin").display());
        let out = Command::new("bash")
            .arg(script)
            .args(args)
            .env_clear()
            .env("PATH", path)
            .env("WAQF_BACKUPS", self.backups())
            .envs(env.iter().copied())
            .output()?;
        Ok(out)
    }

    fn files(&self) -> Result<Vec<String>, Box<dyn Error>> {
        let mut names: Vec<String> = match fs::read_dir(self.backups()) {
            Ok(entries) => {
                entries.filter_map(Result::ok).map(|e| e.file_name().to_string_lossy().into_owned()).collect()
            }
            Err(_) => Vec::new(),
        };
        names.sort();
        Ok(names)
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

#[test]
fn ac_p0_t9c_backup_writes_checked_dump_private() -> TestResult {
    let sandbox = Sandbox::new("ok")?;
    let out = sandbox.run(&[])?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let files = sandbox.files()?;
    assert_eq!(files.len(), 2, "un export et ses rôles, aucun fichier temporaire : {files:?}");
    let name = files.first().ok_or("fichier absent")?;
    assert!(name.starts_with("waqf-") && name.ends_with(".dump"), "nom attendu waqf-<date>.dump : {name}");
    let mode = |p: &Path| fs::metadata(p).map(|m| m.permissions().mode() & 0o777);
    // Les rôles SQL ne sont pas dans l'export d'une base : ils sont gardés à côté, sans leurs mots de passe (audit M11).
    let roles = files.get(1).ok_or("rôles absents")?;
    assert_eq!(roles, &name.replace(".dump", ".roles.sql"), "même date que l'export");
    assert_eq!(mode(&sandbox.backups().join(roles))?, 0o600, "rôles lisibles par leur propriétaire seul");
    assert!(sandbox.calls().contains("pg_dumpall -h /run/waqf-pg -U postgres --roles-only --no-role-passwords"));
    assert_eq!(mode(&sandbox.backups().join(name))?, 0o600, "fichier lisible par son propriétaire seul");
    assert_eq!(mode(&sandbox.backups())?, 0o700, "dossier fermé aux autres");
    let calls = sandbox.calls();
    assert!(calls.contains("pg_dump") && calls.contains("pg_restore --list"), "export puis vérification : {calls}");
    // Le mot de passe est lu par le conteneur dans son fichier secret : l'hôte ne le lit ni ne le passe en argument.
    assert!(calls.contains("PGPASSWORD=$(cat /run/secrets/superuser_password)"), "lecture dans le conteneur : {calls}");
    assert!(
        !calls.contains("-e PGPASSWORD") && !calls.contains("--env"),
        "aucune variable passée depuis l'hôte : {calls}"
    );
    Ok(())
}

#[test]
fn ac_p0_t9c_backup_failure_keeps_old_and_leaves_nothing() -> TestResult {
    for (var, case) in [
        ("FAKE_DUMP_FAIL", "export en échec"),
        ("FAKE_RESTORE_FAIL", "export illisible"),
        ("FAKE_ROLES_FAIL", "export des rôles en échec"),
        ("FAKE_DUMP_EMPTY", "export vide"),
        ("FAKE_ROLES_EMPTY", "export des rôles vide"),
    ] {
        let sandbox = Sandbox::new(var)?;
        fs::create_dir_all(sandbox.backups())?;
        let old = sandbox.backups().join("waqf-20260101T000000Z.dump");
        fs::write(&old, "PGDMP-old")?;
        let out = sandbox.run(&[(var, "1")])?;
        assert!(!out.status.success(), "{case} : le script doit échouer");
        assert!(String::from_utf8_lossy(&out.stderr).contains(case), "{case} : la raison est dite");
        assert_eq!(
            sandbox.files()?,
            ["waqf-20260101T000000Z.dump"],
            "{case} : ni fichier partiel, ni ancienne sauvegarde perdue"
        );
    }
    Ok(())
}

/// Des nuits d'échecs de suite n'usent pas les anciennes sauvegardes : ni la rotation ni l'âge annoncé ne passent avant une
/// sauvegarde réussie. Ici 20 nuits et une sauvegarde trop vieille attendaient leur tour.
#[test]
fn ac_p0_t9c_failed_backup_removes_no_old_one() -> TestResult {
    for var in ["FAKE_DUMP_FAIL", "FAKE_RESTORE_FAIL", "FAKE_ROLES_FAIL"] {
        let sandbox = Sandbox::new(&format!("none-lost-{var}"))?;
        for day in 1..=20 {
            aged(&sandbox, "waqf", day)?;
        }
        aged(&sandbox, "avant-migration", 90)?;
        let before = sandbox.files()?;
        assert_eq!(before.len(), 42);
        for args in [&[][..], &["--before-migration"][..]] {
            let out = sandbox.run_with(args, &[(var, "1"), ("FAKE_BACKUP_DAYS", "30")])?;
            assert!(!out.status.success(), "{var} {args:?}");
            assert_eq!(sandbox.files()?, before, "{var} {args:?}");
        }
        assert!(sandbox.run(&[("FAKE_BACKUP_DAYS", "30")])?.status.success());
        assert_eq!(sandbox.files()?.len(), 28, "réussie, elle range : 14 et leurs rôles");
    }
    Ok(())
}

#[test]
fn ac_p0_t9c_backup_keeps_last_14() -> TestResult {
    let sandbox = Sandbox::new("keep")?;
    fs::create_dir_all(sandbox.backups())?;
    for day in 1..=20 {
        fs::write(sandbox.backups().join(format!("waqf-202601{day:02}T000000Z.dump")), "PGDMP-old")?;
        fs::write(sandbox.backups().join(format!("waqf-202601{day:02}T000000Z.roles.sql")), "CREATE ROLE app_rw;")?;
    }
    let out = sandbox.run(&[])?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let all = sandbox.files()?;
    assert_eq!(all.iter().filter(|f| f.ends_with(".roles.sql")).count(), 14, "les rôles suivent leur export : {all:?}");
    assert!(!all.contains(&"waqf-20260101T000000Z.roles.sql".to_owned()), "rôles de la plus ancienne supprimés");
    let files: Vec<String> = all.into_iter().filter(|f| f.ends_with(".dump")).collect();
    assert_eq!(files.len(), 14, "14 sauvegardes gardées : {files:?}");
    assert!(!files.contains(&"waqf-20260101T000000Z.dump".to_owned()), "la plus ancienne est supprimée");
    assert!(files.contains(&"waqf-20260120T000000Z.dump".to_owned()), "la précédente est gardée");
    Ok(())
}

/// Sauvegardes faites avant une migration (`deploy.sh`, audit G10) : nom et rotation à part, les nocturnes ne bougent pas.
/// Sauvegardes répétées à la main (`waqf backup`) : du même jour, seules la première et la dernière restent, et les nuits
/// d'avant ne partent pas.
#[test]
fn ac_p2_t54_repeated_backups_keep_the_nights_before() -> TestResult {
    let sandbox = Sandbox::new("repeated")?;
    fs::create_dir_all(sandbox.backups())?;
    let names: Vec<String> = (1..=13)
        .map(|day| format!("waqf-202601{day:02}T031700Z.dump"))
        .chain((10..=20).map(|hour| format!("waqf-20260113T{hour}0000Z.dump")))
        .collect();
    for name in &names {
        fs::write(sandbox.backups().join(name), "PGDMP-old")?;
    }
    let out = sandbox.run(&[])?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let files: Vec<String> = sandbox.files()?.into_iter().filter(|f| f.ends_with(".dump")).collect();
    assert_eq!(files.len(), 13 + 1 + 1, "13 nuits, la dernière du 13, la nouvelle : {files:?}");
    assert!(files.contains(&"waqf-20260101T031700Z.dump".to_owned()), "{files:?}");
    let of_the_13th: Vec<&String> = files.iter().filter(|f| f.starts_with("waqf-20260113")).collect();
    assert_eq!(of_the_13th, ["waqf-20260113T031700Z.dump", "waqf-20260113T200000Z.dump"]);
    Ok(())
}

#[test]
fn ac_p0_t9c_backup_before_migration_rotates_apart() -> TestResult {
    let sandbox = Sandbox::new("before-migration")?;
    fs::create_dir_all(sandbox.backups())?;
    for day in 1..=14 {
        fs::write(sandbox.backups().join(format!("waqf-202601{day:02}T000000Z.dump")), "PGDMP-old")?;
    }
    for day in 1..=8 {
        fs::write(sandbox.backups().join(format!("avant-migration-202601{day:02}T000000Z.dump")), "PGDMP-old")?;
    }
    let out = sandbox.run_with(&["--before-migration"], &[])?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let files = sandbox.files()?;
    let nightly = files.iter().filter(|f| f.starts_with("waqf-") && f.ends_with(".dump")).count();
    let before = files.iter().filter(|f| f.starts_with("avant-migration-") && f.ends_with(".dump")).count();
    assert_eq!((nightly, before), (14, 5), "nocturnes intactes, 5 d'avant migration : {files:?}");
    assert!(!files.contains(&"avant-migration-20260104T000000Z.dump".to_owned()), "les plus anciennes partent");
    // Avant une restauration (P2-T54b) : à part aussi, des essais ratés n'effacent pas la sauvegarde qu'on restaure.
    assert!(sandbox.run_with(&["--before-restore"], &[])?.status.success());
    let after = sandbox.files()?;
    assert!(files.iter().all(|f| after.contains(f)), "{after:?}");
    assert!(after.iter().any(|f| f.starts_with("avant-restauration-") && f.ends_with(".dump")), "{after:?}");
    Ok(())
}

/// Sauvegarde factice datée de `days` jours avant maintenant, avec ses rôles.
fn aged(sandbox: &Sandbox, prefix: &str, days: u32) -> Result<String, Box<dyn Error>> {
    let out = Command::new("date").args(["-u", "-d", &format!("{days} days ago"), "+%Y%m%dT%H%M%SZ"]).output()?;
    let name = format!("{prefix}-{}", String::from_utf8(out.stdout)?.trim());
    fs::create_dir_all(sandbox.backups())?;
    fs::write(sandbox.backups().join(format!("{name}.dump")), "PGDMP-old")?;
    fs::write(sandbox.backups().join(format!("{name}.roles.sql")), "CREATE ROLE app_rw;")?;
    Ok(name)
}

/// La politique de confidentialité annonce un âge maximal (`org_backup_days`) : les deux sortes de sauvegarde le
/// respectent, sans attendre que la rotation par nombre les atteigne.
#[test]
fn ac_p2_t34_backups_older_than_the_announced_age_are_removed() -> TestResult {
    for args in [&[][..], &["--before-migration"][..]] {
        let sandbox = Sandbox::new(&format!("age-{}", args.len()))?;
        let gone = [
            aged(&sandbox, "waqf", 40)?,
            aged(&sandbox, "avant-migration", 90)?,
            aged(&sandbox, "avant-restauration", 90)?,
            aged(&sandbox, "waqf", 29)?,
        ];
        let kept = [aged(&sandbox, "waqf", 28)?, aged(&sandbox, "avant-migration", 3)?];
        let out = sandbox.run_with(args, &[("FAKE_BACKUP_DAYS", "30")])?;
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let files = sandbox.files()?;
        for name in &gone {
            assert!(!files.iter().any(|f| f.starts_with(name.as_str())), "{name} trop ancienne : {files:?}");
        }
        for name in &kept {
            assert_eq!(files.iter().filter(|f| f.starts_with(name.as_str())).count(), 2, "{name} gardée : {files:?}");
        }
        assert_eq!(files.len(), 6, "les deux gardées et la nouvelle, avec leurs rôles : {files:?}");
    }
    Ok(())
}

/// Un âge annoncé très court (faute de frappe, compte d'administrateur volé) n'efface pas l'historique : la purge
/// garde au moins 14 jours, et le dit. Un fichier au nom inhabituel n'est jamais touché.
#[test]
fn ac_p2_t34_short_announced_age_keeps_two_weeks_of_backups() -> TestResult {
    let sandbox = Sandbox::new("age-floor")?;
    let kept = aged(&sandbox, "waqf", 13)?;
    let gone = aged(&sandbox, "avant-migration", 15)?;
    fs::write(sandbox.backups().join("waqf-20200101T000000Z-2.dump"), "PGDMP-copie")?;
    let out = sandbox.run_with(&["--before-migration"], &[("FAKE_BACKUP_DAYS", "1")])?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let files = sandbox.files()?;
    assert!(files.contains(&format!("{kept}.dump")), "13 jours gardés : {files:?}");
    assert!(!files.contains(&format!("{gone}.dump")), "15 jours partent : {files:?}");
    assert!(files.contains(&"waqf-20200101T000000Z-2.dump".to_owned()), "nom inhabituel gardé : {files:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("âge"), "le plancher se voit dans le journal");
    Ok(())
}

/// Âge non renseigné, illisible (base d'avant la migration 0122) ou hors bornes : la sauvegarde réussit et rien ne
/// part par âge. Les deux derniers cas le disent.
#[test]
fn ac_p2_t34_backup_without_a_readable_age_removes_nothing_by_age() -> TestResult {
    for (case, var, value, warns) in [
        ("vide", "FAKE_BACKUP_DAYS", "", false),
        ("échec", "FAKE_PSQL_FAIL", "1", true),
        ("zéro", "FAKE_BACKUP_DAYS", "0", true),
        ("texte", "FAKE_BACKUP_DAYS", "a[0]", true),
        ("trop grand", "FAKE_BACKUP_DAYS", "3651", true),
    ] {
        let sandbox = Sandbox::new(&format!("age-none-{}", value.len() + var.len() + case.len() * 100))?;
        let old = aged(&sandbox, "avant-migration", 400)?;
        let out = sandbox.run(&[(var, value)])?;
        assert!(out.status.success(), "{case} : {}", String::from_utf8_lossy(&out.stderr));
        assert!(sandbox.files()?.contains(&format!("{old}.dump")), "{case} : rien ne part");
        assert_eq!(String::from_utf8_lossy(&out.stderr).contains("âge"), warns, "{case}");
    }
    Ok(())
}

#[test]
fn ac_p0_t9c_backup_timer_daily_as_deploy() -> TestResult {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/stack");
    let service = fs::read_to_string(dir.join("waqf-backup.service"))?;
    let timer = fs::read_to_string(dir.join("waqf-backup.timer"))?;
    for line in ["User=deploy", "Type=oneshot", "Environment=WAQF_BACKUPS=/srv/waqf/backups"] {
        assert!(service.lines().any(|l| l.trim() == line), "service : {line} attendu");
    }
    assert!(service.contains("ExecStart=/srv/waqf/stack/backup.sh"), "le service lance backup.sh");
    for line in ["OnCalendar=*-*-* 03:17:00 UTC", "Persistent=true"] {
        assert!(timer.lines().any(|l| l.trim() == line), "timer : {line} attendu");
    }
    Ok(())
}

/// Alerte (architecte, 4 déc.) : `backup.sh --check` échoue si la dernière sauvegarde a plus de 36 h, ou s'il n'y en a aucune,
/// sans toucher à Docker. La minuterie `waqf-backup-check` le lance chaque jour : l'échec se voit dans `systemctl --failed`.
#[test]
fn ac_p0_t9c_backup_check_alerts_after_36h() -> TestResult {
    let sandbox = Sandbox::new("check")?;
    let none = sandbox.run_with(&["--check"], &[])?;
    assert!(!none.status.success(), "aucune sauvegarde : alerte");
    fs::create_dir_all(sandbox.backups())?;
    let file = sandbox.backups().join("waqf-20260101T000000Z.dump");
    fs::write(&file, "PGDMP-old")?;
    // Des livraisons répétées ne cachent pas une nuit en panne : seule la nocturne compte (et part hors du serveur).
    fs::write(sandbox.backups().join("avant-migration-20260101T000000Z.dump"), "PGDMP-old")?;
    let touch = |age: &str| Command::new("touch").args(["-d", age]).arg(&file).status();
    assert!(touch("35 hours ago")?.success());
    let fresh = sandbox.run_with(&["--check"], &[])?;
    assert!(fresh.status.success(), "35 h : pas d'alerte : {}", String::from_utf8_lossy(&fresh.stderr));
    assert!(touch("37 hours ago")?.success());
    let stale = sandbox.run_with(&["--check"], &[])?;
    assert!(!stale.status.success(), "37 h : alerte");
    assert!(String::from_utf8_lossy(&stale.stderr).contains("36"), "le message donne la limite");
    assert!(sandbox.calls().is_empty(), "le contrôle ne lance aucune commande Docker");
    Ok(())
}

#[test]
fn ac_p0_t9c_backup_units_sandboxed() -> TestResult {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/stack");
    for name in ["waqf-backup.service", "waqf-backup-check.service"] {
        let unit = fs::read_to_string(dir.join(name))?;
        for line in [
            "NoNewPrivileges=true",
            "ProtectSystem=strict",
            "ReadWritePaths=/srv/waqf/backups",
            "PrivateTmp=true",
            "User=deploy",
        ] {
            assert!(unit.lines().any(|l| l.trim() == line), "{name} : {line} attendu");
        }
    }
    let check = fs::read_to_string(dir.join("waqf-backup-check.service"))?;
    assert!(check.contains("ExecStart=/srv/waqf/stack/backup.sh --check"), "le contrôle lance backup.sh --check");
    let timer = fs::read_to_string(dir.join("waqf-backup-check.timer"))?;
    assert!(timer.lines().any(|l| l.trim() == "OnCalendar=*-*-* 08:00:00 UTC"), "contrôle quotidien");
    Ok(())
}
