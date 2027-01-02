//! Restaurer en une commande (P2-T54b) : `deploy/stack/restore.sh` sur un faux serveur (dossier jetable, `WAQF_PREFIX`), avec de
//! faux outils. Le faux `docker` suit le nom des bases dans `bases` : l'échange et la remise se voient. Sans réseau ni Docker.

use std::error::Error;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

type TestResult = Result<(), Box<dyn Error>>;

const DOMAIN: &str = "support.example.org";
const NIGHT: &str = "waqf-20270102T031700Z.dump";
const BEFORE_UPDATE: &str = "avant-migration-20270103T090000Z.dump";

fn script(path: &Path, body: &str) -> TestResult {
    fs::write(path, format!("#!/usr/bin/env bash\n{body}\n"))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

struct Said {
    code: Option<i32>,
    text: String,
    calls: String,
}

/// `bases` : une ligne par base, « nom contenu ». Au départ, `waqf` contient « service ».
struct Server(PathBuf);

impl Server {
    fn new(name: &str) -> Result<Self, Box<dyn Error>> {
        let dir = std::env::temp_dir().join(format!("waqf-restore-cmd-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let this = Self(dir);
        let root = this.root();
        for d in ["stack", "state", "backups", "blobs/sha256", "secrets"] {
            fs::create_dir_all(root.join(d))?;
        }
        fs::create_dir_all(this.0.join("bin"))?;
        let bases = this.0.join("bases").display().to_string();
        let log = this.0.join("calls.log").display().to_string();
        let (cid, stack) = (this.0.join("cid").display().to_string(), root.join("stack").display().to_string());
        fs::write(this.0.join("cid"), "cid\n")?;
        fs::write(this.0.join("bases"), "waqf service\n")?;
        for name in [NIGHT, BEFORE_UPDATE] {
            fs::write(root.join("backups").join(name), format!("PGDMP {name}"))?;
        }
        fs::write(root.join("backups/notes.dump"), "pas une sauvegarde")?;
        let at = |name: &str| root.join(name).display().to_string();
        fs::write(
            root.join("stack/waqf.env"),
            format!(
                "WAQF_DOMAIN={DOMAIN}\nWAQF_STATE={}\nWAQF_BLOBS={}\nWAQF_SECRETS={}\n",
                at("state"),
                at("blobs"),
                at("secrets")
            ),
        )?;
        script(
            &root.join("stack/waqf-compose"),
            &format!(
                "echo \"compose $*\" >> '{log}'
                case \"$*\" in
                *'up --detach --wait --force-recreate app') grep -qx ancien '{stack}/compose.yaml' 2>/dev/null && echo cid2 > '{cid}' || echo cid > '{cid}' ;;
                *'run --rm migrate') [ -z \"${{FAKE_HUP:-}}\" ] || pkill -HUP -f '{stack}/waqf rollback' ;;
                esac
                case \"$*\" in
                *readyz) [ \"${{FAKE_BROKEN:-}}\" = \"$(sed -n 's/^waqf //p' '{bases}')\" ] || printf ready ;;
                *\"${{FAKE_FAIL:-aucune}}\"*) exit 1 ;;
                esac"
            ),
        )?;
        script(
            &root.join("stack/backup.sh"),
            &format!("echo \"backup.sh $*\" >> '{log}'; exit \"${{FAKE_BACKUP:-0}}\""),
        )?;
        for (tool, body) in [
            ("runuser", "[ \"$1 $2 $3\" = '-u deploy --' ] || exit 9; shift 3; exec \"$@\"".to_owned()),
            (
                "docker",
                format!(
                    "case \"$*\" in
                    ps*) cat '{cid}' ;;
                    'image inspect'*bbb) echo WAQF_VERSION=1.1.0 ;;
                    'image inspect'*aaa) echo WAQF_VERSION=1.0.0 ;;
                    'exec -i '*) [ \"$3\" = \"$(cat '{cid}')\" ] || exit 1 ;;
                    esac
                    case \"$*\" in
                    *pg_restore*) [ -z \"${{FAKE_UNREADABLE:-}}\" ] || exit 1; sed -i \"s/^waqf_restauration .*/waqf_restauration $(cut -d' ' -f2)/\" '{bases}' ;;
                    *psql*) q=$(cat); echo \"sql ${{*: -1}} $q\" | tr '\\n' ' ' >> '{log}'; echo >> '{log}'
                      case \"$q\" in
                      'DROP DATABASE'*) n=${{q#*EXISTS }}; sed -i \"/^${{n%% *}} /d\" '{bases}' ;;
                      'CREATE DATABASE'*) echo 'waqf_restauration vide' >> '{bases}' ;;
                      'BEGIN; ALTER DATABASE waqf RENAME TO waqf_avant;'*) [ -z \"${{FAKE_SWAP:-}}\" ] || exit 1
                        echo \"liste $(paste -sd' ' '{held}')\" >> '{log}'; sed -i 's/^waqf /waqf_avant /; s/^waqf_restauration /waqf /' '{bases}' ;;
                      'BEGIN; ALTER DATABASE waqf RENAME TO waqf_restauration;'*) sed -i 's/^waqf /waqf_restauration /; s/^waqf_avant /waqf /' '{bases}' ;;
                      *_sqlx_migrations*) if [ \"${{*: -1}}\" = waqf ]; then echo 190; else echo \"${{FAKE_VERSION:-180}}\"; fi ;;
                      *verify_chain*) echo \"${{FAKE_CHAIN:-intact}}\" ;;
                      *'EXISTS (SELECT FROM public.conversations)'*) echo \"${{FAKE_FILLED:-}}\" ;;
                      *'count(*) FROM public.mailboxes WHERE enabled') echo \"${{FAKE_USED:-0}}\" ;;
                      *smtp_secret_ref*) printf 'mailbox-a\\nmailbox-b\\n' ;;
                      *'SET enabled = false'*) echo \"${{FAKE_LEFT:-0}}\" ;;
                      *mailboxes*) [ -z \"${{FAKE_CUT:-}}\" ] || exit 1; echo \"${{FAKE_LIVE-a@example.org}}\" ;;
                      *) echo '12 demande(s)' ;;
                      esac ;;
                    esac",
                    held = this.root().join("state/send-held").display()
                ),
            ),
            ("curl", "printf ok".to_owned()),
            ("sleep", String::new()),
            // Changer d'utilisateur demande root.
            (
                "setpriv",
                "[ \"$1 $2 $3 $4 $5\" = '--reuid 65532 --regid 65532 --clear-groups' ] || exit 9; shift 5; exec \"$@\""
                    .to_owned(),
            ),
            // Propriétaire et groupe demandent root.
            ("install", "[ \"$1\" != -d ] || exec mkdir -p \"${@: -1}\"; exec /usr/bin/install -m \"$2\" \"${@: -2}\"".to_owned()),
            ("df", "echo Avail; echo \"${FAKE_FREE:-9999999}\"".to_owned()),
        ] {
            script(&this.0.join("bin").join(tool), &body)?;
        }
        Ok(this)
    }

    fn root(&self) -> PathBuf {
        self.0.join("server/srv/waqf")
    }

    fn read(&self, name: &str) -> Result<String, Box<dyn Error>> {
        Ok(fs::read_to_string(self.root().join(name))?)
    }

    fn bases(&self) -> Result<String, Box<dyn Error>> {
        Ok(fs::read_to_string(self.0.join("bases"))?)
    }

    fn run(&self, args: &[&str], answer: &str, env: &[(&str, &str)]) -> Result<Said, Box<dyn Error>> {
        let restore = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/stack/restore.sh");
        self.start(&restore, args, answer, env)
    }

    fn start(&self, program: &Path, args: &[&str], answer: &str, env: &[(&str, &str)]) -> Result<Said, Box<dyn Error>> {
        let _ = fs::remove_file(self.0.join("calls.log"));
        let mut child = Command::new("bash")
            .arg(program)
            .args(args)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.join("bin").display()))
            .env("WAQF_PREFIX", self.0.join("server"))
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let _ = child.stdin.take().ok_or("entrée")?.write_all(answer.as_bytes());
        let out = child.wait_with_output()?;
        Ok(Said {
            code: out.status.code(),
            text: format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)),
            calls: fs::read_to_string(self.0.join("calls.log")).unwrap_or_default(),
        })
    }

    /// Une copie ouverte par offsite-open.sh, avec les secrets gardés à part.
    fn carried(&self) -> Result<PathBuf, Box<dyn Error>> {
        let from = self.0.join("copie");
        for d in ["backups", "blobs/sha256/ab/cd", "secrets"] {
            fs::create_dir_all(from.join(d))?;
        }
        fs::write(from.join("backups").join(NIGHT), "PGDMP ailleurs")?;
        fs::write(from.join("blobs/sha256/ab/cd/abcd"), "email")?;
        fs::write(from.join("blobs/erasures.list"), "contact 1 s\ncontact 2 s\n")?;
        fs::write(from.join("secrets/reply_key"), "ancienne")?;
        Ok(from)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Chargée à côté, vérifiée, puis échangée ; base en service sauvegardée d'abord ; envoi coupé avant le redémarrage.
#[test]
fn ac_p2_t54_restore_checks_then_swaps_and_holds_replies() -> TestResult {
    let server = Server::new("ok")?;
    fs::write(server.root().join("backups/audit-heads.log"), "7 tete\n")?;
    // Reste d'une restauration précédente, pas encore rallumée.
    fs::write(server.root().join("state/send-held"), "b@example.org\n")?;
    // La plus récente d'abord, quel que soit son nom : la 2 est la nocturne. Un autre fichier n'est pas proposé.
    let said = server.run(&[], &format!("2\n{DOMAIN}\n"), &[])?;
    assert_eq!(said.code, Some(0), "{}", said.text);
    assert!(
        said.text.contains("1. 03/01/2027 à 09 h 00 UTC (juste avant") && !said.text.contains("3. "),
        "{}",
        said.text
    );
    assert!(said.text.contains("RESTAURÉ : la base est celle du 02/01/2027 à 03 h 17 UTC"), "{}", said.text);
    assert_eq!(server.bases()?, format!("waqf {NIGHT}\n"), "seule la base restaurée reste");
    assert_eq!(server.read("state/send-held")?, "a@example.org\nb@example.org\n");
    // Notées avant l'échange : une coupure de courant juste après laisse la liste, donc l'alerte.
    assert!(said.calls.contains("liste a@example.org b@example.org\n"), "{}", said.calls);
    // Relevé des lignes d'audit d'avant : de côté, sinon l'exercice du dimanche verrait un journal tronqué.
    let heads = fs::read_dir(server.root().join("backups"))?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.starts_with("audit-heads."))
        .collect::<Vec<_>>();
    assert!(matches!(heads.as_slice(), [one] if one.starts_with("audit-heads.avant-")), "{heads:?}");
    let order =
        |what: &str| said.calls.lines().position(|l| l.contains(what)).ok_or(format!("{what} : {}", said.calls));
    let steps = [
        "verify_chain",
        "sql waqf_restauration UPDATE public.mailboxes SET send_mode = 'parallel'",
        "compose stop app",
        "backup.sh --before-restore",
        "ALTER DATABASE waqf RENAME TO waqf_avant",
        "compose run --rm migrate",
        "compose up --detach --wait --force-recreate app",
    ];
    let places = steps.iter().map(|s| order(s)).collect::<Result<Vec<_>, _>>()?;
    assert!(places.is_sorted(), "{}", said.calls);
    // Aucune boîte en envoi : rien à rallumer, donc pas d'alerte sans fin.
    let quiet = Server::new("muet")?;
    let said = quiet.run(&[NIGHT], &format!("{DOMAIN}\n"), &[("FAKE_LIVE", "")])?;
    assert_eq!(said.code, Some(0), "{}", said.text);
    assert!(!quiet.root().join("state/send-held").exists());
    assert!(said.text.contains("rien à rallumer"), "{}", said.text);
    // Le chemin complet, celui que montre « ls », est accepté.
    let path = quiet.root().join("backups").join(NIGHT);
    let said = quiet.run(&[&path.display().to_string()], &format!("{DOMAIN}\n"), &[])?;
    assert_eq!(said.code, Some(0), "{}", said.text);
    Ok(())
}

/// Avant l'arrêt de l'application, tout refus laisse le service comme il était.
#[test]
fn ac_p2_t54_restore_refuses_without_touching_the_service() -> TestResult {
    let server = Server::new("refus")?;
    let yes = format!("{DOMAIN}\n");
    for (what, args, answer, env, expected) in [
        ("sans le nom du site", vec![NIGHT], "oui\n", vec![], "rien n'a été changé"),
        ("numéro inconnu", vec![], "3\n", vec![], "rien n'a été changé"),
        ("sauvegarde inconnue", vec!["waqf-20200101T000000Z.dump"], yes.as_str(), vec![], "introuvable"),
        ("chemin", vec!["../state/x"], yes.as_str(), vec![], "introuvable"),
        ("disque plein", vec![NIGHT], yes.as_str(), vec![("FAKE_FREE", "1000")], "place libre"),
        ("illisible", vec![NIGHT], yes.as_str(), vec![("FAKE_UNREADABLE", "1")], "illisible"),
        ("version plus récente", vec![NIGHT], yes.as_str(), vec![("FAKE_VERSION", "191")], "waqf update d'abord"),
        ("envoi pas coupé", vec![NIGHT], yes.as_str(), vec![("FAKE_CUT", "1")], "envoi impossible à couper"),
        ("journal rompu", vec![NIGHT], yes.as_str(), vec![("FAKE_CHAIN", "7")], "rompu"),
        ("copie pas ouverte", vec!["--from", "/tmp"], yes.as_str(), vec![], "offsite-open.sh"),
    ] {
        let said = server.run(&args, answer, &env)?;
        assert!(said.code == Some(1) && said.text.contains(expected), "{what} : {}", said.text);
        assert!(!said.calls.contains("compose"), "{what} : {}", said.calls);
        assert_eq!(server.bases()?, "waqf service\n", "{what}");
    }
    Ok(())
}

/// Après l'arrêt, tout échec remet la base d'avant et relance l'application.
#[test]
fn ac_p2_t54_restore_failure_brings_the_service_back() -> TestResult {
    for (what, env) in [
        ("arrêt", ("FAKE_FAIL", "stop app")),
        ("sauvegarde", ("FAKE_BACKUP", "1")),
        ("échange", ("FAKE_SWAP", "1")),
        ("migration", ("FAKE_FAIL", "run --rm migrate")),
        ("redémarrage", ("FAKE_BROKEN", NIGHT)),
    ] {
        let server = Server::new(what)?;
        // Reste d'une restauration précédente, pas encore rallumée.
        fs::write(server.root().join("state/send-held"), "b@example.org\n")?;
        let said = server.run(&[NIGHT], &format!("{DOMAIN}\n"), &[env])?;
        assert!(said.code == Some(1) && said.text.contains("restauration annulée"), "{what} : {}", said.text);
        assert!(!said.text.contains("RESTAURÉ"), "{what} : {}", said.text);
        assert_eq!(server.bases()?, "waqf service\n", "{what}");
        // Application pas arrêtée : rien n'est remplacé sous elle.
        assert!(what != "arrêt" || !said.calls.contains("backup.sh"), "{}", said.calls);
        assert!(said.calls.trim_end().ends_with("wget -q -T 2 -O- http://app:8080/readyz"), "{what} : {}", said.calls);
        assert_eq!(server.read("state/send-held")?, "b@example.org\n", "{what}");
    }
    Ok(())
}

/// Retour arrière avec sa sauvegarde, du vrai `waqf` au vrai `restore.sh` : base, fichiers et image d'avant posés ensemble, et remis
/// ensemble à tout échec, même si PostgreSQL a été recréé en chemin.
#[test]
fn ac_p2_t54_rollback_with_its_backup_moves_base_files_and_image_together() -> TestResult {
    let (now, before) = (format!("sha256:{}", "b".repeat(64)), format!("sha256:{}", "a".repeat(64)));
    let kept = "stack.avant-20270103T085959Z";
    let noted = format!("{before} {kept} {now} {BEFORE_UPDATE}\n");
    for (what, fail) in [
        ("réussi", None),
        ("coupure", Some(("FAKE_HUP", "1"))),
        ("sauvegarde", Some(("FAKE_BACKUP", "1"))),
        ("fichiers", Some(("FAKE_HOOK", "1"))),
        ("migration", Some(("FAKE_FAIL", "run --rm migrate"))),
        ("caddy", Some(("FAKE_FAIL", "wait caddy render"))),
        ("redémarrage", Some(("FAKE_BROKEN", BEFORE_UPDATE))),
    ] {
        let server = Server::new(&format!("retour-{what}"))?;
        let (root, stack) = (server.root(), server.root().join("stack"));
        let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/stack");
        fs::copy(scripts.join("waqf"), stack.join("waqf"))?;
        fs::copy(scripts.join("restore.sh"), stack.join("restore.sh"))?;
        fs::write(stack.join("compose.yaml"), "neuf\n")?;
        fs::write(stack.join("VERSIONS.md"), "## 1.1.0 (x)\n\n- **Retour arrière** : impossible, base changée.\n")?;
        fs::create_dir(root.join(kept))?;
        fs::write(root.join(kept).join("compose.yaml"), "ancien\n")?;
        script(&root.join(kept).join("deploy.sh"), "exit 9")?;
        fs::write(root.join("state/current-digest"), format!("{now}\n"))?;
        fs::write(root.join("state/previous"), &noted)?;
        let hook = server.0.join("server/srv/extra-sites");
        fs::create_dir_all(&hook)?;
        script(&hook.join("reapply.sh"), "[ \"$(umask)\" = 0022 ] && [ -z \"${FAKE_HOOK:-}\" ]")?;

        let env: Vec<_> = fail.into_iter().collect();
        let waqf = stack.join("waqf");
        let said = server.start(&waqf, &["rollback"], "non\n", &env)?;
        assert!(said.code == Some(1) && said.text.contains("rien n'a été changé"), "{what} : {}", said.text);
        let copies = |name: &std::ffi::OsStr| name.to_string_lossy().starts_with("stack.avant-");
        let kept_now = fs::read_dir(&root)?.filter_map(Result::ok).filter(|e| copies(&e.file_name())).count();
        assert_eq!(kept_now, 1, "{what} : une copie de plus");

        let said = server.start(&waqf, &["rollback"], &format!("{DOMAIN}\n"), &env)?;
        let state = (server.read("state/current-digest")?, server.read("stack/compose.yaml")?, server.bases()?);
        if matches!(fail, None | Some(("FAKE_HUP", _))) {
            // Code 2 : ce faux serveur n'a ni minuterie ni sauvegarde récente.
            assert!(said.code == Some(2) && said.text.contains("REVENU"), "{what} : {}", said.text);
            assert_eq!(
                state,
                (format!("{before}\n"), "ancien\n".to_owned(), format!("waqf {BEFORE_UPDATE}\n")),
                "{what}"
            );
            let previous = server.read("state/previous")?;
            assert!(previous.starts_with(&format!("{now} stack.avant-")) && previous.ends_with(" -\n"), "{previous}");
            let at = |line: &str| said.calls.lines().position(|l| l.contains(line));
            let steps = [at("RENAME TO waqf_avant"), at("run --rm migrate"), at("up --detach")];
            assert!(steps.iter().all(Option::is_some) && steps.is_sorted(), "{what} : {}", said.calls);
        } else {
            assert_eq!(said.code, Some(1), "{what} : {}", said.text);
            assert!(said.text.contains("la base d'avant est remise"), "{what} : {}", said.text);
            assert_eq!(state, (format!("{now}\n"), "neuf\n".to_owned(), "waqf service\n".to_owned()), "{what}");
            assert_eq!(server.read("state/previous")?, noted, "{what} : le retour doit rester possible");
        }
    }
    Ok(())
}

/// Machine neuve : base, fichiers, personnes effacées et secrets de l'ancien serveur ; un échec rend les secrets d'ici.
#[test]
fn ac_p2_t54_restore_from_another_server() -> TestResult {
    let server = Server::new("neuve")?;
    let from = server.carried()?;
    let args = ["--from", from.to_str().ok_or("chemin")?];
    fs::write(server.root().join("secrets/reply_key"), "neuve")?;
    fs::write(server.root().join("blobs/erasures.list"), "contact 2 s\ncontact 3 s\n")?;
    // Mots de passe des boîtes : un déjà posé ici, un absent, et un fichier au nom interdit.
    fs::create_dir(from.join("secrets/mailboxes"))?;
    for name in ["mailbox-support", "mailbox-dons", "autre"] {
        fs::write(from.join("secrets/mailboxes").join(name), "ancien")?;
    }
    fs::create_dir(server.root().join("secrets/mailboxes"))?;
    fs::write(server.root().join("secrets/mailboxes/mailbox-support"), "neuf")?;
    let yes = format!("{DOMAIN}\n");
    let failed = server.run(&args, &yes, &[("FAKE_BROKEN", "ailleurs")])?;
    assert_eq!(server.read("secrets/mailboxes/mailbox-support")?, "neuf");
    assert!(!server.root().join("secrets/mailboxes/mailbox-dons").exists());
    assert_eq!(failed.code, Some(1), "{}", failed.text);
    assert_eq!(server.read("secrets/reply_key")?, "neuve");

    // Passage coupé net : le secret d'ici attend dans `.avant`, et un fichier n'est écrit qu'à moitié.
    fs::rename(server.root().join("secrets/reply_key"), server.root().join("secrets/reply_key.avant"))?;
    fs::write(server.root().join("secrets/reply_key"), "ancienne")?;
    fs::write(server.root().join("blobs/sha256/ab/cd/abcd"), "ema")?;
    let failed = server.run(&args, &yes, &[("FAKE_BROKEN", "ailleurs")])?;
    assert_eq!(failed.code, Some(1), "{}", failed.text);
    assert_eq!(server.read("secrets/reply_key")?, "neuve", "jamais remplacé par celui de la copie");

    let said = server.run(&args, &yes, &[])?;
    assert_eq!(said.code, Some(0), "{}", said.text);
    assert!(said.text.contains("ip_hash_key absent") && !said.text.contains("reply_key absent"), "{}", said.text);
    assert_eq!(server.bases()?, "waqf ailleurs\n");
    assert_eq!(server.read("blobs/sha256/ab/cd/abcd")?, "email");
    assert_eq!(server.read("blobs/erasures.list")?, "contact 2 s\ncontact 3 s\ncontact 1 s\n");
    assert_eq!(server.read("secrets/reply_key")?, "ancienne");
    for name in ["mailbox-support", "mailbox-dons"] {
        assert_eq!(server.read(&format!("secrets/mailboxes/{name}"))?, "ancien", "{name}");
    }
    assert_eq!(fs::read_dir(server.root().join("secrets/mailboxes"))?.count(), 2);
    assert!(!server.root().join("secrets/reply_key.avant").exists());
    std::os::unix::fs::symlink("/etc/passwd", from.join("blobs/sha256/lien"))?;
    let said = server.run(&args, &yes, &[])?;
    assert!(said.code == Some(1) && said.text.contains("autre chose que des fichiers"), "{}", said.text);
    Ok(())
}

/// Exercice : la même restauration, boîtes hors service avant que la base serve, aucun mot de passe posé, rien à rallumer.
#[test]
fn ac_p2_t7_exercise_restores_without_any_mailbox() -> TestResult {
    let server = Server::new("exercice")?;
    let from = server.carried()?;
    fs::create_dir_all(from.join("secrets/mailboxes"))?;
    fs::write(from.join("secrets/mailboxes/mailbox-a"), "secret-a")?;
    fs::write(from.join("secrets/ip_hash_key"), "cle")?;
    let path = from.display().to_string();
    let args = ["--exercise", "--from", path.as_str()];
    let said = server.run(&args, &format!("{DOMAIN}\n"), &[])?;
    // Code 2 : réussi, mais le coffre ne contient pas tout.
    assert_eq!(said.code, Some(2), "{}", said.text);
    assert!(said.text.contains("EXERCICE RÉUSSI") && !said.text.contains("RESTAURÉ"), "{}", said.text);
    assert!(said.text.contains("MANQUE dans") && said.text.contains(": mailboxes/mailbox-b."), "{}", said.text);
    assert_eq!(server.bases()?, "waqf ailleurs\n");
    let order =
        |what: &str| said.calls.lines().position(|l| l.contains(what)).ok_or(format!("{what} : {}", said.calls));
    let off = order("sql waqf_restauration UPDATE public.mailboxes SET enabled = false WHERE enabled;")?;
    assert!(
        order("smtp_secret_ref")? < off && off < order("ALTER DATABASE waqf RENAME TO waqf_avant")?,
        "{}",
        said.calls
    );
    let secrets = server.root().join("secrets");
    assert_eq!(server.read("secrets/reply_key")?, "ancienne");
    assert!(!secrets.join("mailboxes/mailbox-a").exists(), "aucun mot de passe de boîte sur une machine d'exercice");
    assert!(server.root().join("state/exercise").exists() && !server.root().join("state/send-held").exists());

    // Rangé à la racine, une vraie restauration ne le reprendrait pas : il manque toujours.
    fs::write(from.join("secrets/mailbox-b"), "secret-b")?;
    let said = server.run(&args, &format!("{DOMAIN}\n"), &[])?;
    assert!(said.code == Some(2) && said.text.contains(": mailboxes/mailbox-b."), "{}", said.text);
    // Le mois suivant, sur la même machine, pleine de l'exercice d'avant, coffre complété.
    fs::rename(from.join("secrets/mailbox-b"), from.join("secrets/mailboxes/mailbox-b"))?;
    let said = server.run(&args, &format!("{DOMAIN}\n"), &[("FAKE_FILLED", "demandes")])?;
    assert!(said.code == Some(0) && said.text.contains("Le coffre est complet"), "{}", said.text);
    assert!(!secrets.join("mailboxes/mailbox-b").exists());
    // Elle devient la vraie : dit avant la question, et ce n'est plus une machine d'exercice.
    let said = server.run(&["--from", &path], &format!("{DOMAIN}\n"), &[])?;
    assert!(said.code == Some(0) && said.text.contains("servait à un exercice"), "{}", said.text);
    assert!(!server.root().join("state/exercise").exists() && secrets.join("mailboxes/mailbox-a").exists());
    assert_eq!(server.read("state/send-held")?, "a@example.org\n");
    Ok(())
}

/// Jamais sur un serveur qui sert, jamais si une boîte reste en service ; un échec n'en fait pas une machine d'exercice.
#[test]
fn ac_p2_t7_exercise_refuses_a_serving_machine() -> TestResult {
    let server = Server::new("exercice-refus")?;
    let path = server.carried()?.display().to_string();
    let yes = format!("{DOMAIN}\n");
    let args = ["--exercise", "--from", path.as_str()];
    for (args, env, expected) in [
        (&args[..], ("FAKE_USED", "1"), "cette machine sert"),
        (&args[..], ("FAKE_FILLED", "demandes"), "cette machine sert"),
        (&args[..], ("FAKE_LEFT", "1"), "impossibles à mettre hors service"),
        (&args[..1], ("FAKE_USED", "0"), "usage"),
        (&["--exercise", NIGHT][..], ("FAKE_USED", "0"), "usage"),
    ] {
        let said = server.run(args, &yes, &[env])?;
        assert!(said.code == Some(1) && said.text.contains(expected), "{expected} : {}", said.text);
        assert!(!said.calls.contains("compose"), "{expected} : {}", said.calls);
        assert_eq!(server.bases()?, "waqf service\n", "{expected}");
    }
    for name in ["offsite.env", "watch.env"] {
        fs::write(server.root().join(name), "")?;
        let said = server.run(&args, &yes, &[])?;
        assert!(said.code == Some(1) && said.text.contains("cette machine sert"), "{name} : {}", said.text);
        fs::remove_file(server.root().join(name))?;
    }
    let said = server.run(&args, &yes, &[("FAKE_FAIL", "run --rm migrate")])?;
    assert!(said.code == Some(1) && said.text.contains("restauration annulée"), "{}", said.text);
    assert!(!server.root().join("state/exercise").exists());
    // L'inverse : une vraie restauration ratée laisse la machine d'exercice telle quelle.
    fs::write(server.root().join("state/exercise"), "")?;
    let said = server.run(&["--from", &path], &yes, &[("FAKE_FAIL", "run --rm migrate")])?;
    assert!(said.code == Some(1) && server.root().join("state/exercise").exists(), "{}", said.text);
    // Un mot de passe de boîte déjà posé ici : la seconde barrière n'existerait pas.
    fs::write(server.root().join("secrets/mailbox-support"), "secret")?;
    let said = server.run(&args, &yes, &[])?;
    assert!(said.code == Some(1) && said.text.contains("cette machine sert"), "{}", said.text);
    Ok(())
}
