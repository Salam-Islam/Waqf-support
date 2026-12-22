//! P2-T8b (lot 1) : tâche `effacement`. Liste hors base des contacts effacés, rejeu après une restauration de la base,
//! suppression des contenus du stockage (bruts, pièces jointes, copies, fichiers joints). Données inventées, vrai
//! stockage disque, bases jetables.

mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use domain::authz::can_erase_person;
use domain::ports::{BlobError, BlobStore, RawSha256};
use domain::{AgentId, ContactId, Role, Timestamp, limits};
use jobs::erasure::{ErasureList, LIST_FILE, Pass, pass};
use sqlx::PgPool;
use store::blobs::FsBlobStore;
use testkit::erasure::{ADMIN, NADIA, personal_data_left, seed, store_files};

type Error = Box<dyn std::error::Error>;
type TestResult = Result<(), Error>;

const NOW: i64 = 1_796_205_600_000_000;

fn dir(test: &str) -> Result<PathBuf, Error> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("erasure").join(test);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(dir)
}

/// Le jeu de données en base et ses fichiers dans le stockage.
async fn seeded(dir: &Path) -> Result<(PgPool, testkit::db::TestDb, FsBlobStore), Error> {
    let (pool, db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let blobs = FsBlobStore::open(dir)?;
    store_files(dir)?;
    Ok((pool, db, blobs))
}

async fn erase_by_admin(pool: &PgPool) -> TestResult {
    let principal = testkit::active_principal(AgentId::parse(ADMIN)?, Role::Admin)?;
    let mut conn = pool.acquire().await?;
    store::erasure::erase(&mut conn, &can_erase_person(&principal)?, ContactId::parse(NADIA)?, now()?).await?;
    Ok(())
}

fn now() -> Result<Timestamp, Error> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

fn present(dir: &Path, sha: &str) -> bool {
    let hex = sha.repeat(32);
    dir.join("sha256")
        .join(hex.get(..2).unwrap_or_default())
        .join(hex.get(2..4).unwrap_or_default())
        .join(&hex)
        .exists()
}

/// Ligne « Blobs `.eml` bruts » (et contenus des pièces jointes) : supprimés s'ils ne servent plus. Le contenu partagé
/// avec Karim et le brut de Karim restent. INV-7 sur le stockage : plus aucun fichier de Nadia.
#[tokio::test]
async fn ac_p2_t8b_erasure_raw_blobs() -> TestResult {
    let dir = dir("raw_blobs")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    erase_by_admin(&pool).await?;
    let list = ErasureList::in_dir(&dir);
    assert_eq!(pass(&pool, &blobs, &list, now()?).await?, Pass { listed: 1, replayed: 0, cleaned: 6 });
    for (sha, kept) in
        [("01", false), ("02", false), ("a1", false), ("a2", false), ("f1", false), ("a3", true), ("04", true)]
    {
        assert_eq!(present(&dir, sha), kept, "contenu {sha}");
    }
    assert_eq!(personal_data_left(&pool, Some(&dir), "nadia").await?, Vec::<String>::new());
    let karim = personal_data_left(&pool, Some(&dir), "karim").await?;
    assert!(karim.iter().any(|found| found.starts_with("sha256/")), "les fichiers de Karim restent");
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM erasure_blobs").fetch_one(&pool).await?;
    assert_eq!(queued, 0);
    // Rien de plus au passage suivant.
    assert_eq!(pass(&pool, &blobs, &list, now()?).await?, Pass::default());
    Ok(())
}

/// La liste hors base : l'identifiant seul, une fois, dans un fichier 0600.
#[tokio::test]
async fn ac_p2_t8b_erasure_list_kept_outside_database() -> TestResult {
    let dir = dir("list")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    erase_by_admin(&pool).await?;
    let list = ErasureList::in_dir(&dir);
    pass(&pool, &blobs, &list, now()?).await?;
    pass(&pool, &blobs, &list, now()?).await?;
    let path = dir.join(LIST_FILE);
    assert_eq!(std::fs::read_to_string(&path)?, format!("{NADIA}\n"));
    let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&path)?.permissions());
    assert_eq!(mode & 0o777, 0o600);
    let listed: i64 = sqlx::query_scalar("SELECT count(*) FROM contact_erasures WHERE listed_at IS NOT NULL")
        .fetch_one(&pool)
        .await?;
    assert_eq!(listed, 1);
    Ok(())
}

/// Une base restaurée d'avant l'effacement (ici, une base neuve avec les mêmes données) et son stockage remis en
/// place : la liste, hors de la base, fait effacer Nadia de nouveau, avec sa ligne d'audit, et ses fichiers repartent.
#[tokio::test]
async fn ac_p2_t8b_erasure_replayed_after_restore() -> TestResult {
    let dir = dir("replay")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    erase_by_admin(&pool).await?;
    let list = ErasureList::in_dir(&dir);
    pass(&pool, &blobs, &list, now()?).await?;
    drop(pool);

    let (restored, _restored_db) = testkit::db::fresh().await?;
    seed(&restored).await?;
    store_files(&dir)?;
    assert!(!personal_data_left(&restored, Some(&dir), "nadia").await?.is_empty(), "la restauration la ramène");
    let done = pass(&restored, &blobs, &list, now()?).await?;
    assert_eq!((done.replayed, done.cleaned), (1, 6));
    assert_eq!(personal_data_left(&restored, Some(&dir), "nadia").await?, Vec::<String>::new());
    let audit: Vec<String> = sqlx::query_scalar(
        "SELECT concat_ws('|', actor_kind, action, target, details::text) FROM audit.audit_log ORDER BY seq",
    )
    .fetch_all(&restored)
    .await?;
    assert_eq!(audit, [format!("system|contact.erasure.replayed|contact:{NADIA}|{{}}")]);
    // L'identifiant déjà dans la liste n'y est pas recopié, et rien n'est rejoué deux fois.
    assert_eq!(pass(&restored, &blobs, &list, now()?).await?, Pass::default());
    assert_eq!(std::fs::read_to_string(dir.join(LIST_FILE))?, format!("{NADIA}\n"));
    Ok(())
}

/// Une ligne illisible est ignorée (alerte), les autres sont rejouées ; une liste trop grande n'est pas lue.
#[tokio::test]
async fn ac_p2_t8b_erasure_list_unreadable_lines_skipped() -> TestResult {
    let dir = dir("unreadable")?;
    let list = ErasureList::in_dir(&dir);
    std::fs::write(dir.join(LIST_FILE), format!("pas-un-identifiant\n{NADIA}\n"))?;
    let (ids, unreadable) = list.read()?;
    assert_eq!((ids, unreadable), (vec![ContactId::parse(NADIA)?], 1));
    std::fs::write(dir.join(LIST_FILE), "x".repeat(domain::limits::ERASURE_LIST_MAX_BYTES + 1))?;
    assert!(matches!(list.read(), Err(jobs::erasure::ListError::TooLarge)));
    Ok(())
}

struct StopAtFirst(Vec<Duration>);

impl jobs::reception::Pause for StopAtFirst {
    fn pause(&mut self, delay: Duration) -> impl std::future::Future<Output = bool> + Send {
        self.0.push(delay);
        std::future::ready(false)
    }
}

/// La boucle : un passage, sa ligne « passage » (identifiant copié et six contenus vérifiés), puis la pause annoncée.
#[tokio::test]
async fn ac_p2_t8b_erasure_pass_writes_its_line() -> TestResult {
    let dir = dir("run")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    erase_by_admin(&pool).await?;
    let clock = testkit::FakeClock::new(now()?);
    let (capture, _guard) = support::Capture::install();
    let mut pause = StopAtFirst(Vec::new());
    jobs::erasure::run(&pool, &blobs, &ErasureList::in_dir(&dir), &clock, &mut pause).await;
    assert_eq!(capture.passes(), [support::pass_line("INFO", "ok", 7, "effacement")]);
    assert_eq!(pause.0, [limits::ERASURE_POLL_INTERVAL]);
    Ok(())
}

/// Une ligne illisible de la liste se signale par une erreur au journal, à chaque passage ; une liste saine, jamais.
#[tokio::test]
async fn ac_p2_t8b_erasure_unreadable_list_line_alerts() -> TestResult {
    let dir = dir("alert")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    let list = ErasureList::in_dir(&dir);
    let alert = "liste des effacements : lignes illisibles ignorées";
    let (capture, _guard) = support::Capture::install();
    std::fs::write(dir.join(LIST_FILE), format!("{NADIA}\n"))?;
    pass(&pool, &blobs, &list, now()?).await?;
    assert!(capture.messages(alert).is_empty());
    std::fs::write(dir.join(LIST_FILE), "pas-un-identifiant\n")?;
    pass(&pool, &blobs, &list, now()?).await?;
    assert_eq!(capture.messages(alert).len(), 1);
    Ok(())
}

/// Stockage qui refuse toute suppression.
#[derive(Clone)]
struct Stubborn;

impl BlobStore for Stubborn {
    fn put(&self, _: &[u8]) -> Result<RawSha256, BlobError> {
        Err(BlobError::Unavailable)
    }
    fn get(&self, _: RawSha256) -> Result<Option<Vec<u8>>, BlobError> {
        Ok(None)
    }
    fn delete(&self, _: RawSha256) -> Result<(), BlobError> {
        Err(BlobError::Unavailable)
    }
}

/// Un fichier qui résiste n'arrête pas le passage : chacun reste à supprimer, les autres sont tentés.
#[tokio::test]
async fn ac_p2_t8b_erasure_stubborn_file_kept_for_next_pass() -> TestResult {
    let dir = dir("stubborn")?;
    let (pool, _db, _blobs) = seeded(&dir).await?;
    erase_by_admin(&pool).await?;
    let done = pass(&pool, &Stubborn, &ErasureList::in_dir(&dir), now()?).await?;
    // Seul le contenu partagé avec Karim n'a rien à supprimer.
    assert_eq!(done, Pass { listed: 1, replayed: 0, cleaned: 1 });
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM erasure_blobs").fetch_one(&pool).await?;
    assert_eq!(queued, 5);
    Ok(())
}
