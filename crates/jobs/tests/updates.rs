//! P2-T53e : la liste des versions déposée par la vérification d'un cluster est lue une fois, et les propriétaires prévenus.

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, UNIX_EPOCH};

use domain::updates::{Content, Install, Release};
use domain::{Timestamp, limits};
use jobs::updates::{CheckError, pass};
use sqlx::PgPool;
use store::service_settings::updates;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_796_205_600_000_000;
const HOUR: i64 = 3_600_000_000;

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> R<Self> {
        let dir = std::env::temp_dir().join(format!("waqf-versions-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }

    fn file(&self) -> PathBuf {
        self.0.join("versions")
    }

    /// Écrit le fichier, daté de `ago` avant NOW (microsecondes).
    fn put(&self, text: &str, ago: i64) -> R {
        fs::write(self.file(), text)?;
        let at = UNIX_EPOCH + Duration::from_micros(u64::try_from(NOW - ago)?);
        Ok(fs::File::options().write(true).open(self.file())?.set_modified(at)?)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn list(published: &str) -> String {
    format!(
        "publiee {published}\n# Versions\n\n## 0.11.0 (x)\n- **Sécurité** : oui.\n## 0.10.0 (x)\n- **Sécurité** : non.\n## 0.9.0 (x)\n- **Sécurité** : non.\n"
    )
}

async fn emails(pool: &PgPool) -> R<Vec<String>> {
    let sql = "SELECT payload->>'template' FROM outbox WHERE cancelled_at IS NULL ORDER BY 1";
    Ok(sqlx::query_scalar(sql).fetch_all(pool).await?)
}

#[tokio::test]
async fn ac_p2_t53_owners_told_once_of_a_newer_version() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query("INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'A', 'owner'), ('b@example.org', 'B', 'agent')")
        .execute(&pool)
        .await?;
    // Choix venu d'une machine : ici, il ne retient aucun email.
    sqlx::query("UPDATE service_settings SET updates_mode = 'every'").execute(&pool).await?;
    let folder = Folder::new("dit")?;
    let running = Some(Release::parse("0.9.0")?);
    let at = |ago: i64| Timestamp::from_unix_micros(NOW - ago);
    let look = async |ago: i64| {
        pass(&pool, &folder.file(), running, at(ago)?).await.map_err(Box::<dyn std::error::Error>::from)
    };
    assert!(!look(0).await?, "aucune vérification encore");
    folder.put(&list("0.10.0"), 5 * HOUR)?;
    assert!(look(4 * HOUR).await?);
    assert!(!look(3 * HOUR).await?, "une seule lecture par vérification");
    let seen = updates::seen(&mut *pool.acquire().await?).await?;
    assert_eq!(seen.checked_at, Some(at(4 * HOUR)?));
    let waiting = seen.waiting.ok_or("rien n'attend")?;
    assert_eq!(
        (waiting.release.to_string().as_str(), waiting.content, waiting.install),
        ("0.10.0", Content::Ordinary, Install::ByHand)
    );
    assert_eq!(emails(&pool).await?, ["update_waiting"], "le propriétaire seul");
    folder.put(&list("0.10.0"), 2 * HOUR)?;
    assert!(look(2 * HOUR).await?);
    assert_eq!(emails(&pool).await?.len(), 1, "une fois par version");
    folder.put(&list("0.11.0"), HOUR)?;
    assert!(look(HOUR).await?);
    assert_eq!(emails(&pool).await?, ["update_security_waiting"], "l'avis dépassé est retiré");
    folder.put(&list("0.9.0"), 0)?;
    assert!(look(0).await?);
    assert_eq!(updates::seen(&mut *pool.acquire().await?).await?.waiting, None);
    Ok(())
}

/// Une vérification arrêtée ne passe pas pour récente ; un fichier douteux n'est pas lu et ne change rien.
#[tokio::test]
async fn ac_p2_t53_stale_or_odd_list_ignored() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let folder = Folder::new("douteux")?;
    let now = Timestamp::from_unix_micros(NOW)?;
    let late = i64::try_from(limits::UPDATE_CHECK_LATE_AFTER.as_micros())?;
    folder.put(&list("0.10.0"), late + 1)?;
    assert!(!pass(&pool, &folder.file(), None, now).await?);
    let big = usize::try_from(limits::UPDATE_LIST_MAX_BYTES)?;
    let padded = |len: usize| format!("{}{}", list("0.10.0"), "x".repeat(len - list("0.10.0").len()));
    folder.put(&padded(big + 1), 0)?;
    assert!(matches!(pass(&pool, &folder.file(), None, now).await, Err(CheckError::Shape)));
    folder.put("n'importe quoi\n", 0)?;
    assert!(matches!(pass(&pool, &folder.file(), None, now).await, Err(CheckError::List(_))));
    let link = folder.0.join("lien");
    folder.put(&list("0.10.0"), 0)?;
    std::os::unix::fs::symlink(folder.file(), &link)?;
    assert!(matches!(pass(&pool, &link, None, now).await, Err(CheckError::Shape)));
    // Illisible n'est pas absent : ici, le « dossier » du chemin est un fichier. L'erreur est dite.
    assert!(matches!(pass(&pool, &folder.file().join("liste"), None, now).await, Err(CheckError::File(_))));
    assert_eq!(updates::seen(&mut *pool.acquire().await?).await?.checked_at, None);
    folder.put(&padded(big), late)?;
    assert!(pass(&pool, &folder.file(), None, now).await?, "la limite est admise");
    Ok(())
}

/// Pause simulée : note le délai demandé et arrête la boucle.
struct StopAtFirst(Vec<Duration>);

impl jobs::reception::Pause for StopAtFirst {
    fn pause(&mut self, delay: Duration) -> impl std::future::Future<Output = bool> + Send {
        self.0.push(delay);
        std::future::ready(false)
    }
}

#[tokio::test]
async fn ac_p2_t53_list_looked_at_regularly() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let folder = Folder::new("boucle")?;
    folder.put(&list("0.10.0"), 0)?;
    let clock = testkit::FakeClock::new(Timestamp::from_unix_micros(NOW)?);
    let mut pause = StopAtFirst(Vec::new());
    jobs::updates::run(&pool, &folder.file(), None, &clock, &mut pause).await;
    assert_eq!(pause.0, [limits::UPDATE_LIST_INTERVAL]);
    assert!(updates::seen(&mut *pool.acquire().await?).await?.waiting.is_some());
    Ok(())
}
