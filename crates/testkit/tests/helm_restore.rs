//! Restaurer dans un cluster (P2-T53b). Côté pod, `restore.sh` et `backup.sh` du chart tournent dans l'image de PostgreSQL du chart, avec les
//! vraies migrations. Côté poste, `deploy/helm/restore.sh` parle à un faux `kubectl`. Le pod lui-même n'est pas rejoué ici.

use std::error::Error;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use sqlx::{Connection, PgConnection};

type TestResult = Result<(), Box<dyn Error>>;

const SECRET: &str = "abababababababababababababababababababababababababababababababab";

fn deploy() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy")
}

fn fresh_dir(name: &str) -> Result<PathBuf, Box<dyn Error>> {
    let dir = std::env::temp_dir().join(format!("waqf-helm-restore-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// PostgreSQL du chart, avec ses scripts montés comme dans le pod et un disque de sauvegardes vide.
struct Database {
    name: String,
    dir: PathBuf,
}

impl Database {
    fn start(name: &str) -> Result<Self, Box<dyn Error>> {
        let dir = fresh_dir(name)?;
        let this = Self { name: format!("waqf-helm-restore-{name}-{}", std::process::id()), dir };
        for folder in ["secrets", "socket"] {
            fs::create_dir_all(this.dir.join(folder))?;
            fs::set_permissions(this.dir.join(folder), fs::Permissions::from_mode(0o777))?;
        }
        for secret in ["superuser_password", "migrator_password", "db_password"] {
            fs::write(this.dir.join("secrets").join(secret), SECRET)?;
        }
        let values = fs::read_to_string(deploy().join("helm/waqf/values.yaml"))?;
        let image =
            values.lines().find_map(|l| l.trim().strip_prefix("image: ").filter(|i| i.starts_with("postgres:")));
        let files = deploy().join("helm/waqf/files").canonicalize()?;
        let mount = |from: &Path, to: &str| format!("{}:{to}", from.display());
        let shared = [
            "--detach".to_owned(),
            "--network=none".to_owned(),
            "--user=999:999".to_owned(),
            format!("--volume={}", mount(&this.dir.join("secrets"), "/run/secrets:ro")),
            format!("--volume={}", mount(&this.dir.join("socket"), "/run/waqf-pg")),
        ];
        let run = |own: &[&str]| -> TestResult {
            let out = Command::new("docker").arg("run").args(&shared).args(own).output()?;
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            Ok(())
        };
        let image = image.ok_or("image de PostgreSQL")?;
        run(&[
            &format!("--name={}", this.server()),
            &format!("--volume={}", mount(&files.join("10-waqf.sql"), "/docker-entrypoint-initdb.d/10-waqf.sql:ro")),
            "--env=POSTGRES_PASSWORD_FILE=/run/secrets/superuser_password",
            image,
            "postgres",
            "-clisten_addresses=",
            "-cunix_socket_directories=/var/run/postgresql,/run/waqf-pg",
        ])?;
        // Le conteneur `backup` du pod : à part, comme là-bas, avec le disque des sauvegardes.
        run(&[
            &format!("--name={}", this.name),
            "--init",
            "--tmpfs=/backups:uid=999,gid=999,mode=0700",
            &format!("--volume={}", mount(&files, "/etc/waqf:ro")),
            image,
            "sleep",
            "infinity",
        ])?;
        for _ in 0..120 {
            let logs = Command::new("docker").args(["logs", &this.server()]).output()?;
            let ready = ["exec", &this.name, "pg_isready", "-q", "-h", "/run/waqf-pg"];
            if String::from_utf8_lossy(&logs.stdout).contains("init process complete")
                && Command::new("docker").args(ready).status()?.success()
            {
                return Ok(this);
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        Err("PostgreSQL ne démarre pas".into())
    }

    fn server(&self) -> String {
        format!("{}-postgres", self.name)
    }

    /// Les vraies migrations, par le socket, comme les étapes `bootstrap` et `migrate` du pod.
    async fn migrate(&self) -> TestResult {
        let url = |role: &str| {
            format!("postgres://{role}:{SECRET}@localhost/waqf?host={}", self.dir.join("socket").display())
        };
        let mut postgres = PgConnection::connect(&url("postgres")).await?;
        store::setup::bootstrap(&mut postgres).await?;
        postgres.close().await?;
        let mut migrator = PgConnection::connect(&url("migrator")).await?;
        store::setup::migrate(&mut migrator).await?;
        Ok(migrator.close().await?)
    }

    fn inside(&self, args: &[&str]) -> Result<(bool, String), Box<dyn Error>> {
        let out = Command::new("docker").args(["exec", &self.name]).args(args).output()?;
        Ok((out.status.success(), String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).trim().to_owned()))
    }

    fn ok(&self, args: &[&str]) -> Result<String, Box<dyn Error>> {
        let (success, text) = self.inside(args)?;
        assert!(success, "{args:?} : {text}");
        Ok(text)
    }

    fn restore(&self, args: &[&str]) -> Result<String, Box<dyn Error>> {
        self.ok(&[&["bash", "/etc/waqf/restore.sh"], args].concat())
    }

    /// Refusé, avec cette raison ; la base en service n'est pas touchée.
    fn refused(&self, args: &[&str], reason: &str) -> TestResult {
        let before = self.sql("waqf", "SELECT count(*) FROM contacts")?;
        let (success, text) = self.inside(&[&["bash", "/etc/waqf/restore.sh"], args].concat())?;
        assert!(!success && text.contains(reason), "{args:?} : {text}");
        assert_eq!(self.sql("waqf", "SELECT count(*) FROM contacts")?, before, "{args:?}");
        Ok(())
    }

    fn sql(&self, base: &str, query: &str) -> Result<String, Box<dyn Error>> {
        let psql = "PGPASSWORD=$(cat /run/secrets/superuser_password) exec psql -h /run/waqf-pg -U postgres -XqAt -v ON_ERROR_STOP=1 -d \"$1\" -c \"$2\"";
        self.ok(&["sh", "-c", psql, "sh", base, query])
    }

    fn state(&self) -> Result<String, Box<dyn Error>> {
        Ok(self.restore(&["state"])?.split(' ').next().unwrap_or("").to_owned())
    }

    fn bases(&self) -> Result<String, Box<dyn Error>> {
        self.sql("postgres", "SELECT string_agg(datname, ' ' ORDER BY datname) FROM pg_database WHERE datname ~ 'waqf'")
    }

    /// Une nuit de travail : un contact, une boîte en envoi normal, un compte, une ligne d'audit, puis la sauvegarde. Son nom.
    fn night(&self) -> Result<String, Box<dyn Error>> {
        self.sql(
            "waqf",
            "INSERT INTO contacts (display_name) VALUES ('avant');
             INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled, send_mode)
             VALUES ('support@example.org', 'example.org', 'imap.example.org', 993, 'smtp.example.org', 587, 'mailbox-support', true, 'live');
             INSERT INTO agents (email, display_name, role, created_at)
             VALUES ('amina@example.org', 'amina', 'owner', now() - interval '1 hour')",
        )?;
        self.audit()?;
        self.ok(&["bash", "/etc/waqf/backup.sh", "now"])?;
        let list = self.restore(&["list"])?;
        Ok(list.split(' ').next().ok_or("aucune sauvegarde")?.to_owned())
    }

    fn audit(&self) -> TestResult {
        self.sql("waqf", "SELECT audit.audit_append('system', NULL, 'test.restore', NULL, NULL, '{}'::jsonb)")?;
        Ok(())
    }

    fn contacts(&self) -> Result<String, Box<dyn Error>> {
        self.sql("waqf", "SELECT string_agg(display_name, ' ' ORDER BY display_name) FROM contacts")
    }

    fn sending(&self) -> Result<String, Box<dyn Error>> {
        self.sql("waqf", "SELECT string_agg(send_mode, ' ') FROM mailboxes")
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "--force", "--volumes", &self.name, &self.server()]).output();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Chargée à côté, échangée au démarrage du pod seulement ; l'ancienne reste jusqu'à la confirmation, et l'envoi reste coupé.
#[tokio::test]
async fn ac_p2_t53_restore_swaps_at_start_and_holds_replies() -> TestResult {
    let db = Database::start("swap")?;
    db.migrate().await?;
    let night = db.night()?;
    db.restore(&["check"])?;
    db.sql("waqf", "INSERT INTO contacts (display_name) VALUES ('depuis')")?;
    db.audit()?;

    let said = db.restore(&["load", &night])?;
    assert!(said.contains("0 demande(s)") && said.contains(" UTC"), "{said}");
    assert_eq!((db.contacts()?.as_str(), db.sending()?.as_str()), ("avant depuis", "live"), "le service continue");
    // Un pod qui redémarre sans demande ne change rien.
    db.restore(&["apply"])?;
    assert_eq!((db.contacts()?.as_str(), db.state()?.as_str()), ("avant depuis", "chargee"));

    // Entre la question et la réponse, quelqu'un d'autre a chargé une autre sauvegarde.
    db.refused(&["want", "waqf-20200101T000000Z.dump"], "n'est plus la sauvegarde chargée")?;
    db.refused(&["undo", "waqf-20200101T000000Z.dump"], "aucune restauration de")?;
    db.restore(&["want", &night])?;
    db.refused(&["load", &night], "n'est pas finie")?;
    db.restore(&["apply"])?;
    assert_eq!((db.contacts()?.as_str(), db.sending()?.as_str()), ("avant", "parallel"));
    assert_eq!((db.state()?.as_str(), db.bases()?.as_str()), ("essai", "waqf waqf_avant"));
    assert!(db.restore(&["list"])?.contains("avant-restauration-"), "la base remplacée est sauvegardée");
    db.refused(&["check"], "exercice remis")?;
    // Encore un redémarrage avant la confirmation : rien de plus.
    db.restore(&["apply"])?;
    assert_eq!(db.contacts()?, "avant");
    // Réglages de la base elle-même, absents de l'export.
    let settings =
        "SELECT d.datlocale || ' ' || s.setconfig::text || ' ' || has_database_privilege('app_rw', 'waqf', 'TEMPORARY')
                    FROM pg_database d JOIN pg_db_role_setting s ON s.setdatabase = d.oid WHERE datname = 'waqf'";
    assert_eq!(db.sql("waqf", settings)?, "PG_UNICODE_FAST {jit=off} false");

    db.restore(&["confirm"])?;
    assert_eq!((db.state()?.as_str(), db.bases()?.as_str()), ("retenue", "waqf"));
    // L'exercice repart de cette base : sans cela, il crierait chaque semaine au journal tronqué.
    db.restore(&["check"])?;
    // Une sauvegarde chargée puis laissée ne fait pas oublier les boîtes coupées.
    db.restore(&["load", &night])?;
    assert_eq!(db.restore(&["held"])?, "support@example.org");
    db.restore(&["undo", &night])?;
    db.refused(&["release"], "encore coupée")?;
    db.sql("waqf", "UPDATE mailboxes SET send_mode = 'live'")?;
    assert_eq!(db.restore(&["held"])?, "", "rallumée à la main : plus rien à faire");
    db.restore(&["release"])?;
    assert_eq!((db.state()?.as_str(), db.bases()?.as_str()), ("aucune", "waqf"));

    // La sauvegarde faite pendant que l'envoi était coupé : la boîte y est coupée, et reste à rallumer.
    let list = db.restore(&["list"])?;
    let muted = list.split(' ').next().unwrap_or("");
    for step in [&["load", muted][..], &["want", muted], &["apply"], &["confirm"]] {
        db.restore(step)?;
    }
    assert_eq!((db.sending()?.as_str(), db.restore(&["held"])?.as_str()), ("parallel", "support@example.org"));
    Ok(())
}

/// Tout échec laisse, ou remet, la base en service.
#[tokio::test]
async fn ac_p2_t53_restore_failure_keeps_the_service() -> TestResult {
    let db = Database::start("echec")?;
    db.migrate().await?;
    let night = db.night()?;
    db.sql("waqf", "INSERT INTO contacts (display_name) VALUES ('depuis')")?;
    let service = |what: &str| -> TestResult {
        assert_eq!((db.contacts()?.as_str(), db.sending()?.as_str()), ("avant depuis", "live"), "{what}");
        assert_eq!((db.state()?.as_str(), db.bases()?.as_str()), ("aucune", "waqf"), "{what}");
        Ok(())
    };
    db.refused(&["load", "waqf-20200101T000000Z.dump"], "introuvable")?;
    db.refused(&["load", "../waqf/x.dump"], "introuvable")?;
    db.ok(&["sh", "-c", "echo PGDMP > /backups/waqf/waqf-20270101T000000Z.dump"])?;
    db.refused(&["load", "waqf-20270101T000000Z.dump"], "illisible ou incomplète")?;
    db.sql("waqf", "CREATE TABLE put_back AS SELECT * FROM _sqlx_migrations ORDER BY version DESC LIMIT 1; DELETE FROM _sqlx_migrations WHERE version = (SELECT version FROM put_back)")?;
    db.refused(&["load", &night], "version plus récente")?;
    db.sql("waqf", "INSERT INTO _sqlx_migrations SELECT * FROM put_back; DROP TABLE put_back")?;
    db.refused(&["want", &night], "n'est plus la sauvegarde chargée")?;
    db.refused(&["confirm"], "aucune restauration")?;
    service("refus")?;

    // La base en service ne peut pas être sauvegardée : l'application redémarre sur elle, sans attendre personne.
    db.restore(&["load", &night])?;
    db.restore(&["want", &night])?;
    db.ok(&["mkdir", "/backups/waqf/.part.dump"])?;
    assert!(db.restore(&["apply"])?.contains("ABANDONNÉE"));
    db.ok(&["rmdir", "/backups/waqf/.part.dump"])?;
    service("sauvegarde impossible")?;

    // Demande oubliée : un redémarrage du pod, des semaines plus tard, ne fait pas reculer le service.
    db.restore(&["load", &night])?;
    db.restore(&["want", &night])?;
    std::thread::sleep(Duration::from_secs(2));
    let late = db.ok(&["env", "WAQF_WANTED_SECONDS=0", "bash", "/etc/waqf/restore.sh", "apply"])?;
    assert!(late.contains("il y a trop longtemps"), "{late}");
    service("demande trop ancienne")?;

    // L'application ne démarre pas sur la base restaurée : celle d'avant revient, avec son envoi.
    for step in [&["load", night.as_str()][..], &["want", &night], &["apply"], &["undo", &night]] {
        db.restore(step)?;
    }
    assert_eq!(db.contacts()?, "avant", "remise au prochain démarrage seulement");
    // Ce que l'équipe y a fait part avec une sauvegarde ; sans elle, la base quittée reste.
    db.sql("waqf", "INSERT INTO contacts (display_name) VALUES ('entre-temps')")?;
    db.ok(&["mkdir", "/backups/waqf/.part.dump"])?;
    assert!(db.restore(&["apply"])?.contains("ANNULÉE"));
    db.ok(&["rmdir", "/backups/waqf/.part.dump"])?;
    let left = db.sql("waqf_restauration", "SELECT count(*) FROM contacts WHERE display_name = 'entre-temps'")?;
    assert_eq!((left.as_str(), db.contacts()?.as_str()), ("1", "avant depuis"));
    for step in [&["load", night.as_str()][..], &["want", &night], &["apply"], &["undo", &night]] {
        db.restore(step)?;
    }
    // Le nom d'une sauvegarde porte la seconde : deux dans la même n'en feraient qu'une.
    db.ok(&["sleep", "1.1"])?;
    db.restore(&["apply"])?;
    let copies = db.restore(&["list"])?.matches("avant-restauration-").count();
    assert_eq!(copies, 3, "une avant chaque échange, une avant la remise");
    service("annulée")?;

    // Un journal d'audit rompu dans la sauvegarde.
    db.audit()?;
    db.sql("waqf", "ALTER TABLE audit.audit_log DISABLE TRIGGER ALL; UPDATE audit.audit_log SET action = 'test.other' WHERE seq = 1")?;
    db.ok(&["sh", "-c", "rm /backups/waqf/*; bash /etc/waqf/backup.sh now"])?;
    let list = db.restore(&["list"])?;
    db.refused(&["load", list.split(' ').next().unwrap_or("")], "journal d'audit rompu")?;
    service("journal rompu")
}

/// Disque de la base perdu : la base est neuve, sans aucun rôle des migrations, et l'application attend.
#[tokio::test]
async fn ac_p2_t53_restore_on_a_new_disk() -> TestResult {
    let old = Database::start("ancien")?;
    old.migrate().await?;
    let night = old.night()?;
    let new = Database::start("neuf")?;
    let archive = Command::new("docker").args(["exec", &old.name, "tar", "-C", "/backups", "-c", "waqf"]).output()?;
    let mut receive = Command::new("docker")
        .args(["exec", "-i", &new.name, "tar", "-C", "/backups", "-x"])
        .stdin(Stdio::piped())
        .spawn()?;
    receive.stdin.take().ok_or("entrée")?.write_all(&archive.stdout)?;
    assert!(receive.wait()?.success());
    let (started, text) = new.inside(&["env", "WAQF_IMAGE=x", "bash", "/etc/waqf/backup.sh", "before-change"])?;
    assert!(!started && text.contains("base vide"), "{text}");

    assert!(new.restore(&["load", &night])?.contains("vide (disque neuf)"));
    new.restore(&["want", &night])?;
    new.restore(&["apply"])?;
    new.ok(&["env", "WAQF_IMAGE=x", "bash", "/etc/waqf/backup.sh", "before-change"])?;
    new.migrate().await?;
    new.restore(&["confirm"])?;
    assert_eq!((new.contacts()?.as_str(), new.sending()?.as_str()), ("avant", "parallel"));
    assert_eq!(new.sql("waqf", "SET ROLE app_rw; SELECT count(*) FROM agents")?, "1", "droits de l'application");
    Ok(())
}

/// L'exercice rejoue la dernière sauvegarde sans toucher au service, et voit chaque perte provoquée.
#[tokio::test]
async fn ac_p2_t53_restore_drill_sees_every_loss() -> TestResult {
    let db = Database::start("exercice")?;
    db.migrate().await?;
    db.night()?;
    let last = || db.ok(&["cat", "/backups/waqf/restore-check.last"]);
    db.restore(&["check"])?;
    let result = last()?;
    assert!(result.starts_with("OK ") && result.contains("têtes=1 comptes=1 clés=0"), "{result}");
    assert_eq!(db.bases()?, "waqf", "base jetable supprimée");
    db.sql("waqf", "INSERT INTO agents (email, display_name, role, created_at) VALUES ('b@example.org', 'b', 'owner', now() - interval '1 hour')")?;
    db.refused(&["check"], "1 compte(s)")?;
    db.sql("waqf", "DELETE FROM agents WHERE display_name = 'b'")?;
    db.sql("waqf", "ALTER TABLE audit.audit_log DISABLE TRIGGER ALL; DELETE FROM audit.audit_log")?;
    db.refused(&["check"], "n'existent plus à l'identique")?;
    assert!(last()?.starts_with("ECHEC ") && db.bases()? == "waqf");
    Ok(())
}

/// Copie hors du cluster (P2-T53b2) : la liste des fichiers gardés, demandée à la vraie base.
#[tokio::test]
async fn ac_p2_t53_offsite_list_comes_from_the_real_database() -> TestResult {
    let database = Database::start("liste")?;
    database.migrate().await?;
    database.sql("waqf", "UPDATE service_settings SET (org_name, org_address, org_contact, org_host, org_mail_host, org_backup_days, org_outside_eu, privacy_updated_at) = ('Asso', 'Adresse', 'a@example.org', 'H', 'M', 90, false, now())")?;
    // Un email gardé, un email purgé. Sans leur boîte ni les autres lignes d'une vraie réception.
    let raw = |id: u8, byte: &str| {
        format!(
            "INSERT INTO inbound_emails (id, mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes) VALUES \
             ('00000000-0000-0000-0000-00000000000{id}', gen_random_uuid(), 'inbox', 1, {id}, 'stored', decode(repeat('{byte}', 32), 'hex'), 1);"
        )
    };
    database.sql(
        "waqf",
        &format!(
            "SET session_replication_role = replica; {} {} INSERT INTO inbound_purges (inbound_id, reason) VALUES ('00000000-0000-0000-0000-000000000002', 'retention');",
            raw(1, "aa"),
            raw(2, "bb")
        ),
    )?;
    // Dossier créé par Kubernetes, à root : remplacé.
    database.ok(&["mkdir", "-m", "700", "/backups/waqf"])?;
    let root = Command::new("docker")
        .args(["exec", "--user=0", &database.name, "mkdir", "-p", "/backups/waqf/offsite"])
        .status()?;
    assert!(root.success());
    let script = "WAQF_OFFSITE=true bash /etc/waqf/backup.sh now >/dev/null && [ -O /backups/waqf/offsite ] && touch /backups/waqf/offsite/ask && \
                  WAQF_OFFSITE=true WAQF_APP_PORT=1 WAQF_BACKUP_HOUR=24 timeout 3 bash /etc/waqf/backup.sh watch; cat /backups/waqf/kept.list";
    let list = database.ok(&["bash", "-c", script])?;
    let (dump, rest) = list.split_once('\n').ok_or("liste")?;
    assert!(dump.starts_with("dump waqf-") && dump.ends_with("Z.dump"), "{dump}");
    assert_eq!(rest, format!("days 90\nfile {}\nfin", "aa".repeat(32)));
    Ok(())
}

/// Les contrôles de l'exercice sont ceux d'une machine (`deploy/stack/restore-check.sh`).
#[test]
fn ac_p2_t53_drill_follows_the_stack() -> TestResult {
    let ours = fs::read_to_string(deploy().join("helm/waqf/files/restore.sh"))?;
    let theirs = fs::read_to_string(deploy().join("stack/restore-check.sh"))?;
    let normal = |text: &str| text.replace("$TAKEN", "$taken").split_whitespace().collect::<Vec<_>>().join(" ");
    let (ours, theirs) = (normal(&ours), normal(&theirs));
    for (from, to) in [
        ("readonly CHAIN=", "readonly HEAD="),
        ("readonly HEAD=\"", "LIMIT 1\""),
        ("SELECT count(*) FROM kept k", "'hex'));"),
        ("SELECT 'a ' || id", "'10 minutes'\""),
        ("SET ROLE app_rw;", "= e.id);"),
    ] {
        let part = theirs.split_once(from).and_then(|(_, rest)| rest.split_once(to)).ok_or(from)?.0;
        assert!(part.len() > 20 && ours.contains(part), "requête différente : {part}");
    }
    Ok(())
}

/// Faux cluster : `state` suit la restauration, `uid` change à chaque pod supprimé, et `apply` se joue à ce moment.
const KUBECTL: &str = r#"
[ "$1 $2" = '-n support' ] || exit 9
shift 2
echo "$*" >> "$BOX/log"
state=$(cat "$BOX/state")
case "$*" in
'exec waqf-0 -c backup -- bash /etc/waqf/restore.sh '*)
  case "${*:8}" in
  state) [ ! -e "$BOX/starting" ] || { rm "$BOX/starting"; exit 1; }; echo "$state ${NIGHT}" ;;
  list) echo 'waqf-20270102T031700Z.dump 02/01/2027 à 03 h 17 UTC'; echo 'avant-changement-20270101T090000Z.dump 01/01/2027 à 09 h 00 UTC (juste avant un changement de version)' ;;
  load\ *) [ -z "${REFUSE:-}" ] || exit 1; echo chargee > "$BOX/state"; echo 'Base en service  : 12 demande(s)' ;;
  want\ *) [ -z "${CUT_WANT:-}" ] || exit 1; echo voulue > "$BOX/state" ;;
  undo\ *) if [ "$state" = essai ]; then echo annulee; else echo aucune; fi > "$BOX/state" ;;
  confirm) echo retenue > "$BOX/state"; [ -z "${CUT_CONFIRM:-}" ] || exit 1 ;;
  held) printf '%s' "${HELD:-}" ;;
  esac ;;
'delete pod waqf-0 '*)
  [ -z "${NO_DELETE:-}" ] || exit 1
  echo "uid-$RANDOM$RANDOM" > "$BOX/uid"
  case "$state" in voulue) echo "${APPLIED:-essai}" ;; annulee) echo aucune ;; *) echo "$state" ;; esac > "$BOX/state" ;;
*'{.metadata.uid}') cat "$BOX/uid" ;;
'get pod '*) ready=True; [ "${BROKEN:-}" != "$state" ] || ready=False; echo "$(cat "$BOX/uid") r=$ready i=True ${RESTARTS:-0 0 0}" ;;
'get configmap '*) echo 'public_origin = "https://support.example.org"' ;;
esac"#;

struct Said {
    code: Option<i32>,
    text: String,
    calls: String,
}

struct Cluster(PathBuf);

impl Cluster {
    fn new(name: &str, state: &str) -> Result<Self, Box<dyn Error>> {
        let dir = fresh_dir(name)?;
        fs::write(dir.join("kubectl"), format!("#!/bin/bash\n{KUBECTL}\n"))?;
        fs::set_permissions(dir.join("kubectl"), fs::Permissions::from_mode(0o755))?;
        fs::write(dir.join("state"), state)?;
        fs::write(dir.join("uid"), "uid-0")?;
        Ok(Self(dir))
    }

    fn state(&self) -> Result<String, Box<dyn Error>> {
        Ok(fs::read_to_string(self.0.join("state"))?.trim().to_owned())
    }

    fn run(&self, args: &[&str], answer: &str, env: &[(&str, &str)]) -> Result<Said, Box<dyn Error>> {
        let _ = fs::remove_file(self.0.join("log"));
        let mut child = Command::new("bash")
            .arg(deploy().join("helm/restore.sh"))
            .args(args)
            .env("KUBECTL", self.0.join("kubectl"))
            .env("BOX", &self.0)
            .env("NIGHT", NIGHT)
            .env("WAQF_POLL_SECONDS", "0")
            .env("WAQF_START_SECONDS", "1")
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        // Un script qui s'arrête sans lire son entrée ferme le tuyau : sans importance.
        let _ = child.stdin.take().ok_or("entrée")?.write_all(answer.as_bytes());
        let out = child.wait_with_output()?;
        Ok(Said {
            code: out.status.code(),
            text: String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned(),
            calls: fs::read_to_string(self.0.join("log")).unwrap_or_default(),
        })
    }
}

impl Drop for Cluster {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const NIGHT: &str = "waqf-20270102T031700Z.dump";
const YES: &str = "support.example.org\n";

#[test]
fn ac_p2_t53_restore_command_asks_then_restores() -> TestResult {
    let cluster = Cluster::new("demande", "aucune")?;
    // Rien n'est redémarré sans l'adresse du site, ni sur une sauvegarde refusée.
    for (args, answer, env, expected) in [
        (vec!["support"], "3\n", vec![], "rien n'a été changé"),
        (vec!["support", NIGHT], "oui\n", vec![], "rien n'a été changé"),
        (vec!["support", NIGHT], YES, vec![("REFUSE", "1")], "sauvegarde refusée"),
        (vec!["support", NIGHT], YES, vec![("CUT_WANT", "1")], "rien n'a été changé"),
        (vec!["support", "../x.dump"], YES, vec![], "usage"),
        (vec!["--resume"], YES, vec![], "usage"),
    ] {
        let said = cluster.run(&args, answer, &env)?;
        assert!(said.code == Some(1) && said.text.contains(expected), "{args:?} : {}", said.text);
        assert!(!said.calls.contains("delete pod"), "{args:?} : {}", said.calls);
        assert_eq!(cluster.state()?, "aucune", "{args:?}");
    }
    // Pod impossible à supprimer : la demande est reprise, sinon elle partirait au prochain redémarrage.
    let said = cluster.run(&["support", NIGHT], YES, &[("NO_DELETE", "1")])?;
    assert!(said.code == Some(1) && said.text.contains("rien n'a été changé"), "{}", said.text);
    assert_eq!(cluster.state()?, "aucune");
    let said = cluster.run(&["support"], &format!("1\n{YES}"), &[])?;
    assert_eq!(said.code, Some(0), "{}", said.text);
    assert!(said.text.contains("2. 01/01/2027 à 09 h 00 UTC (juste avant") && said.text.contains("RESTAURÉ"));
    assert!(said.calls.contains(&format!("restore.sh load {NIGHT}")), "{}", said.calls);
    assert_eq!((cluster.state()?.as_str(), said.calls.matches("delete pod").count()), ("retenue", 1));
    Ok(())
}

/// L'application ne démarre pas, ou une étape redémarre en boucle : la base d'avant est remise, le pod redémarré une seconde fois.
#[test]
fn ac_p2_t53_restore_command_undoes_a_failed_start() -> TestResult {
    for broken in
        [&[("BROKEN", "essai")][..], &[("BROKEN", "essai"), ("RESTARTS", "0 0 3"), ("WAQF_START_SECONDS", "999")]]
    {
        let cluster = Cluster::new("panne", "aucune")?;
        // Le faux compteur vaut pour tous les pods : seul le pod en panne le lit, l'autre est prêt avant.
        let said = cluster.run(&["support", NIGHT], YES, broken)?;
        assert!(said.code == Some(1) && said.text.contains("restauration annulée"), "{}", said.text);
        assert!(!said.text.contains("RESTAURÉ") && !said.calls.contains("confirm"), "{}", said.text);
        assert_eq!((cluster.state()?.as_str(), said.calls.matches("delete pod").count()), ("aucune", 2));
    }
    // Abandonnée par le pod lui-même : l'application est prête, sur la base d'avant.
    let cluster = Cluster::new("abandon", "aucune")?;
    let said = cluster.run(&["support", NIGHT], YES, &[("APPLIED", "aucune")])?;
    assert!(said.code == Some(1) && said.text.contains("abandonnée ou annulée"), "{}", said.text);
    Ok(())
}

/// Poste éteint en chemin : la même commande reprend, sans redemander ni recharger.
#[test]
fn ac_p2_t53_restore_command_resumes_after_a_cut() -> TestResult {
    for (state, code, restarts, end) in
        [("voulue", 0, 1, "retenue"), ("essai", 0, 0, "retenue"), ("annulee", 1, 1, "aucune")]
    {
        let cluster = Cluster::new("reprise", state)?;
        fs::write(cluster.0.join("starting"), "")?; // le pod redémarre encore
        let said = cluster.run(&["support"], "", &[])?;
        assert_eq!(said.code, Some(code), "{state} : {}", said.text);
        assert_eq!((cluster.state()?.as_str(), said.calls.matches("delete pod").count()), (end, restarts), "{state}");
        assert!(!said.calls.contains("restore.sh load"), "{state}");
    }
    // Base restaurée en service depuis des jours, application en panne passagère : jamais quittée sans un « oui ».
    let broken = [("BROKEN", "essai")];
    let cluster = Cluster::new("tard", "essai")?;
    let said = cluster.run(&["support"], "", &broken)?;
    assert!(said.code == Some(1) && said.text.contains("rien n'a été changé"), "{}", said.text);
    assert!(cluster.state()? == "essai" && !said.calls.contains("delete pod"));
    let said = cluster.run(&["support"], "oui\n", &broken)?;
    assert!(said.text.contains("restauration annulée") && cluster.state()? == "aucune", "{}", said.text);
    // Coupure pendant la confirmation : l'état fait foi.
    let cluster = Cluster::new("confirme", "essai")?;
    let said = cluster.run(&["support"], "", &[("CUT_CONFIRM", "1")])?;
    assert!(said.code == Some(0) && said.text.contains("RESTAURÉ"), "{}", said.text);
    Ok(())
}

#[test]
fn ac_p2_t53_restore_command_sends_again_only_when_asked() -> TestResult {
    let cluster = Cluster::new("envoi", "retenue")?;
    let held = [("HELD", "a@example.org\nb@example.org\n")];
    let said = cluster.run(&["support", "--resume"], "non\n", &held)?;
    assert!(said.code == Some(1) && !said.calls.contains("mailbox-send-mode"), "{}", said.text);
    let said = cluster.run(&["support", "--resume"], "oui\n", &held)?;
    assert_eq!(said.code, Some(0), "{}", said.text);
    for address in ["a@example.org", "b@example.org"] {
        assert!(said.calls.contains(&format!("--address {address} live")), "{}", said.calls);
    }
    assert!(said.calls.trim_end().ends_with("release"));
    let trial = Cluster::new("envoi-essai", "essai")?;
    let said = trial.run(&["support", "--resume"], "oui\n", &held)?;
    assert!(said.code == Some(1) && said.text.contains("n'est pas finie"), "{}", said.text);
    let said = cluster.run(&["support", "--check"], "", &[])?;
    assert!(said.code == Some(0) && said.calls.trim_end().ends_with("restore.sh check"), "{}", said.calls);
    Ok(())
}
