//! P2-T13d : copies complètes demandées depuis l'écran du propriétaire (SPEC F-GDPR-3, D21). Données inventées.

use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use domain::authz::{CanExportEverything, can_export_everything};
use domain::{AgentId, ContactId, Role, Timestamp, limits};
use sqlx::{PgConnection, PgPool};
use store::full_copies::{self, Copy, CopyError, Failure, Order, Removal, State};
use store::full_export::Exported;
use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};
use testkit::erasure::{ADMIN, ADMIN_SESSION, ERASE_TOKEN, KARIM, NADIA, reauthenticate_admin};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_796_205_600_000_000;

fn at(micros: i64) -> TestResult<Timestamp> {
    Ok(Timestamp::from_unix_micros(micros)?)
}

fn owner() -> TestResult<CanExportEverything> {
    Ok(can_export_everything(&testkit::active_principal(AgentId::parse(ADMIN)?, Role::Owner)?)?)
}

struct Room(PathBuf);

impl Room {
    fn new(name: &str) -> TestResult<Self> {
        let dir = std::env::temp_dir().join(format!("waqf-copies-{name}-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn names(dir: &Path) -> std::io::Result<BTreeSet<String>> {
    fs::read_dir(dir)?.map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned())).collect()
}

/// Une connexion au rôle de l'application, qui ne revient pas au groupe.
async fn app(pool: &PgPool) -> TestResult<PgConnection> {
    let mut conn = pool.acquire().await?.detach();
    sqlx::query("SET ROLE app_rw").execute(&mut conn).await?;
    Ok(conn)
}

/// Le propriétaire signe pour `purpose`, puis demande une copie.
async fn ask(pool: &PgPool, purpose: ReauthPurpose) -> TestResult<Result<Order, CopyError>> {
    reauthenticate_admin(pool, NADIA, NOW).await?;
    sqlx::query("UPDATE sessions SET reauth_token_hash = $1 WHERE id_hash = sha256($2)")
        .bind(ReauthTokenHash::of(&ERASE_TOKEN, purpose).as_bytes().as_slice())
        .bind(ADMIN_SESSION.as_slice())
        .execute(pool)
        .await?;
    let token = ReauthTokenHash::of(&ERASE_TOKEN, ReauthPurpose::ExportEverything);
    let session = SessionHash::of_token(&ADMIN_SESSION);
    Ok(full_copies::request(&mut app(pool).await?, owner()?, &session, &token, at(NOW)?).await)
}

async fn audited(pool: &PgPool) -> TestResult<Vec<String>> {
    let sql = "SELECT concat_ws('|', action, actor_kind, actor_id, details) FROM audit.audit_log
               WHERE action LIKE 'data.%' ORDER BY seq";
    Ok(sqlx::query_scalar(sql).fetch_all(pool).await?)
}

async fn last(pool: &PgPool) -> TestResult<Copy> {
    Ok(full_copies::last(&mut app(pool).await?, &owner()?).await?.ok_or("aucune copie")?)
}

fn exported(erasures: i64) -> Exported {
    Exported { tables: Vec::new(), files: 5, missing: 2, bytes: 1_234, audit: Some(9), erasures }
}

/// Une copie prête depuis NOW, avec son dossier dans `root`.
async fn ready(pool: &PgPool, root: &Path) -> TestResult<Order> {
    let order = ask(pool, ReauthPurpose::ExportEverything).await??;
    let erasures = sqlx::query_scalar("SELECT count(*) FROM contact_erasures").fetch_one(pool).await?;
    assert!(full_copies::settle(&mut app(pool).await?, &order, Ok(&exported(erasures)), at(NOW)?).await?);
    fs::DirBuilder::new().recursive(true).mode(0o700).create(order.dir(root).join("files"))?;
    Ok(order)
}

async fn sweep(pool: &PgPool, root: &Path, now: i64) -> TestResult<u64> {
    let kept = full_copies::review(&mut app(pool).await?, root, at(now)?).await?;
    Ok(full_copies::clean(root, kept.as_deref())?)
}

/// La clé vaut pour ce geste seulement ; la demande est au journal et annoncée à chaque administrateur et propriétaire actif.
/// Une deuxième est refusée sans rien écrire.
#[tokio::test]
async fn ac_p2_t13_copy_needs_the_key_and_warns_the_owners() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    sqlx::raw_sql(
        "INSERT INTO agents (email, display_name, role) VALUES ('o@example.org', 'o', 'owner'), ('g@example.org', 'g', 'agent');
         INSERT INTO agents (email, display_name, role, disabled_at) VALUES ('x@example.org', 'x', 'admin', now());
         DELETE FROM outbox WHERE kind = 'notify_agent'",
    )
    .execute(&pool)
    .await?;
    let warned = "SELECT a.email::text FROM outbox o JOIN agents a ON a.id::text = o.payload->>'agent_id'
                  WHERE o.payload->>'template' = 'data_export_requested' ORDER BY 1";
    for other in [ReauthPurpose::SensitiveSettings, ReauthPurpose::ErasePerson(ContactId::parse(NADIA)?)] {
        assert!(matches!(ask(&pool, other).await?, Err(CopyError::Reauth)), "{other:?}");
    }
    assert_eq!(audited(&pool).await?, Vec::<String>::new());
    assert_eq!(full_copies::last(&mut app(&pool).await?, &owner()?).await?, None);

    ask(&pool, ReauthPurpose::ExportEverything).await??;
    let line = [format!("data.export.requested|agent|{ADMIN}|{{}}")];
    assert_eq!(audited(&pool).await?, line);
    let emails: Vec<String> = sqlx::query_scalar(warned).fetch_all(&pool).await?;
    assert_eq!(emails, ["admin@example.org", "o@example.org"]);
    let copy = last(&pool).await?;
    assert_eq!((copy.state, copy.kept_until, copy.requested_at.len()), (State::Running, None, 20));

    assert!(matches!(ask(&pool, ReauthPurpose::ExportEverything).await?, Err(CopyError::Busy)));
    assert_eq!(audited(&pool).await?, line, "refusée sans trace");
    Ok(())
}

/// L'issue d'une copie ne se note qu'une fois ; une copie coupée par un arrêt est dite interrompue et ne bloque pas la suivante.
#[tokio::test]
async fn ac_p2_t13_copy_ends_once_and_an_interrupted_one_frees_the_place() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    let cut = ask(&pool, ReauthPurpose::ExportEverything).await??;
    let old = NOW + 120_000_000;
    assert_eq!(full_copies::interrupt(&mut app(&pool).await?, at(old - 1)?).await?, 0, "sa demande arrive peut-être");
    assert_eq!(full_copies::interrupt(&mut app(&pool).await?, at(old)?).await?, 1);
    assert_eq!(full_copies::interrupt(&mut app(&pool).await?, at(old)?).await?, 0);
    assert_eq!(last(&pool).await?.state, State::Failed(Failure::Interrupted));
    assert!(!full_copies::settle(&mut app(&pool).await?, &cut, Ok(&exported(0)), at(NOW)?).await?, "trop tard");
    for failure in Failure::ALL {
        sqlx::query("DELETE FROM full_exports").execute(&pool).await?;
        let order = ask(&pool, ReauthPurpose::ExportEverything).await??;
        assert!(full_copies::settle(&mut app(&pool).await?, &order, Err(failure), at(NOW)?).await?);
        assert_eq!(last(&pool).await?.state, State::Failed(failure));
    }
    let order = ask(&pool, ReauthPurpose::ExportEverything).await??;
    assert!(full_copies::settle(&mut app(&pool).await?, &order, Ok(&exported(0)), at(NOW)?).await?);
    // Deux demandes à la même date : la dernière est la prête.
    let copy = last(&pool).await?;
    assert_eq!(copy.state, State::Ready { files: 5, missing: 2, bytes: 1_234, audit_rows: Some(9) });
    assert_eq!(copy.kept_until.as_deref(), Some("2026-12-09T10:00:00Z"), "sept jours");
    Ok(())
}

/// Le ménage garde la copie prête et elle seule ; un dossier de travail laissé par une coupure part, un lien n'est pas suivi.
#[tokio::test]
async fn ac_p2_t13_sweep_leaves_only_the_ready_copy() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    let room = Room::new("menage")?;
    let root = room.0.join("exports");
    assert_eq!(sweep(&pool, &root, NOW).await?, 0);
    assert_eq!(fs::metadata(&root)?.permissions().mode() & 0o777, 0o700, "créé fermé");
    let order = ready(&pool, &root).await?;
    let kept = order.dir(&root).file_name().ok_or("nom")?.to_string_lossy().into_owned();
    let outside = room.0.join("ailleurs");
    fs::create_dir(&outside)?;
    fs::write(outside.join("reste"), "x")?;
    fs::create_dir(root.join(format!("{kept}.partiel")))?;
    fs::write(root.join(format!("{kept}.partiel/messages.jsonl")), "en clair")?;
    fs::write(root.join("fichier"), "x")?;
    symlink(&outside, root.join("lien"))?;
    assert_eq!(sweep(&pool, &root, NOW).await?, 3);
    assert_eq!(names(&root)?, BTreeSet::from([kept]));
    assert!(outside.join("reste").exists());

    // Le dossier des copies lui-même : ni un lien, ni un dossier ouvert à d'autres.
    let orphan = room.0.join("sans-parent/exports");
    assert_eq!(full_copies::clean(&orphan, None).map_err(|e| e.kind()), Err(ErrorKind::NotFound));
    let link = room.0.join("exports-lien");
    symlink(&outside, &link)?;
    assert_eq!(full_copies::clean(&link, None).map_err(|e| e.kind()), Err(ErrorKind::PermissionDenied));
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o750))?;
    assert_eq!(full_copies::clean(&outside, None).map_err(|e| e.kind()), Err(ErrorKind::PermissionDenied));
    assert!(outside.join("reste").exists());
    Ok(())
}

/// Une copie prête part à la fin de sa garde, à l'instant exact ; dès qu'une personne est effacée ; quand un propriétaire le
/// demande ; et n'est plus dite prête si son dossier manque. Chaque fois avec la raison, au journal.
#[tokio::test]
async fn ac_p2_t13_copy_leaves_when_old_erased_asked_or_gone() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    let room = Room::new("fin")?;
    let root = room.0.join("exports");
    let end = NOW + i64::try_from(limits::FULL_EXPORT_KEEP.as_micros())?;
    let system = |why: &str| format!("data.export.removed|system|{{\"reason\": \"{why}\"}}");

    ready(&pool, &root).await?;
    assert_eq!(sweep(&pool, &root, end - 1).await?, 0);
    assert_eq!(sweep(&pool, &root, end).await?, 1);
    assert_eq!(last(&pool).await?.state, State::Removed(Removal::Expired));
    assert_eq!(audited(&pool).await?.last(), Some(&system("expired")));

    let gone = ready(&pool, &root).await?;
    fs::remove_dir_all(gone.dir(&root))?;
    assert_eq!(sweep(&pool, &root, NOW).await?, 0);
    assert_eq!(last(&pool).await?.state, State::Removed(Removal::Gone));

    let asked = ready(&pool, &root).await?;
    let id = last(&pool).await?.id;
    let mut conn = app(&pool).await?;
    assert!(!full_copies::remove(&mut conn, &owner()?, "autre", at(NOW)?).await?);
    assert!(full_copies::remove(&mut conn, &owner()?, &id, at(NOW)?).await?);
    assert!(!full_copies::remove(&mut conn, &owner()?, &id, at(NOW)?).await?, "une seule fois");
    drop(conn);
    let line = format!("data.export.removed|agent|{ADMIN}|{{\"reason\": \"asked\"}}");
    assert_eq!(audited(&pool).await?.last(), Some(&line));
    assert_eq!(sweep(&pool, &root, NOW).await?, 1);
    assert!(!asked.dir(&root).exists());

    let holds = ready(&pool, &root).await?;
    sqlx::query("SELECT erase_contact($1::uuid, now())").bind(KARIM).execute(&pool).await?;
    assert_eq!(sweep(&pool, &root, end).await?, 1);
    assert!(!holds.dir(&root).exists(), "ses données y étaient encore");
    assert_eq!(last(&pool).await?.state, State::Removed(Removal::Erased));
    assert_eq!(audited(&pool).await?.last(), Some(&system("erased")));

    // Un texte du bot caviardé en base était encore dans la copie.
    let holds = ready(&pool, &root).await?;
    sqlx::raw_sql(
        "ALTER TABLE bot_versions DISABLE TRIGGER USER;
         UPDATE bot_versions SET texts = '', plan = '', note = '', redacted_at = now()",
    )
    .execute(&pool)
    .await?;
    assert_eq!(sweep(&pool, &root, NOW).await?, 1);
    assert!(!holds.dir(&root).exists());
    assert_eq!(last(&pool).await?.state, State::Removed(Removal::Erased));
    Ok(())
}
