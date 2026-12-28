//! P2-T13d (F-GDPR-3) : tâche `copie_complete`, de la demande au dossier prêt. Données inventées, base jetable ; l'application
//! agit sous `app_rw`, et lit le journal d'audit sous `app_ro`.

use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use domain::authz::{CanExportEverything, can_export_everything};
use domain::{AgentId, Role, Timestamp};
use jobs::full_export::{Copies, run};
use jobs::supervise::Exit;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::audit::AuditExportKey;
use store::blobs::FsBlobStore;
use store::full_copies::{Failure, Order, State, last, remove, request};
use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};
use testkit::FakeClock;
use testkit::erasure::{ADMIN, ADMIN_SESSION, ERASE_TOKEN, reauthenticate_admin};
use tokio::sync::mpsc::{Receiver, Sender, channel};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_796_205_600_000_000;

fn now() -> TestResult<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

fn owner() -> TestResult<CanExportEverything> {
    Ok(can_export_everything(&testkit::active_principal(AgentId::parse(ADMIN)?, Role::Owner)?)?)
}

/// Pause d'essai : dort un instant, et demande l'arrêt au `left`-ième tour.
struct Turns(u32);

impl jobs::reception::Pause for Turns {
    fn pause(&mut self, _: Duration) -> impl Future<Output = bool> + Send {
        self.0 = self.0.saturating_sub(1);
        let go = self.0 > 0;
        async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            go
        }
    }
}

struct Site {
    pool: PgPool,
    copies: Copies<FsBlobStore>,
    send: Sender<Order>,
    dir: PathBuf,
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn site(pool: PgPool, name: &str) -> TestResult<Site> {
    testkit::erasure::seed(&pool).await?;
    let dir = std::env::temp_dir().join(format!("waqf-copie-{name}-{}", std::process::id()));
    std::fs::create_dir(&dir)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    testkit::erasure::store_files(&dir)?;
    let options = (*pool.connect_options()).clone();
    let app = PgPoolOptions::new()
        .after_connect(|conn, _| Box::pin(async { sqlx::query("SET ROLE app_rw").execute(conn).await.map(drop) }))
        .connect_lazy_with(options.clone());
    let ro = PgPoolOptions::new()
        .after_connect(|conn, _| Box::pin(async { sqlx::query("SET ROLE app_ro").execute(conn).await.map(drop) }))
        .connect_lazy_with(options);
    let (send, orders): (_, Receiver<Order>) = channel(1);
    let copies = Copies {
        pool: app,
        journal: Some((ro, AuditExportKey::from_bytes(&[7; 32])?)),
        blobs: FsBlobStore::open(&dir)?,
        root: dir.join("exports"),
        free: |_| Ok(u64::MAX),
        orders: Arc::new(tokio::sync::Mutex::new(orders)),
    };
    Ok(Site { pool, copies, send, dir })
}

impl Site {
    async fn ask(&self) -> TestResult<Order> {
        reauthenticate_admin(&self.pool, NOW).await?;
        let token = ReauthTokenHash::of(&ERASE_TOKEN, ReauthPurpose::ExportEverything);
        sqlx::query("UPDATE sessions SET reauth_token_hash = $1")
            .bind(token.as_bytes().as_slice())
            .execute(&self.pool)
            .await?;
        let session = SessionHash::of_token(&ADMIN_SESSION);
        Ok(request(&mut *self.copies.pool.acquire().await?, owner()?, &session, &token, now()?).await?)
    }

    async fn state(&self) -> TestResult<State> {
        Ok(last(&mut *self.copies.pool.acquire().await?, &owner()?).await?.ok_or("aucune copie")?.state)
    }

    /// Attend la fin de la copie en préparation, dix secondes au plus.
    async fn settled(&self) -> TestResult {
        for _ in 0..1_000 {
            if self.state().await? != State::Running {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Err("copie jamais finie".into())
    }

    fn copies_on_disk(&self) -> std::io::Result<usize> {
        Ok(std::fs::read_dir(&self.copies.root)?.count())
    }
}

/// Une demande donne un dossier entier, avec le journal d'audit, et la page le sait ; le ménage suivant le garde. Une demande sans
/// lecteur du journal se fait sans lui, et se dit telle.
#[tokio::test]
async fn ac_p2_t13_background_copy_is_written_and_kept() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut site = site(pool, "ecrite").await?;
    let clock = FakeClock::new(now()?);
    // Une demande qui n'est jamais arrivée à la tâche, trois minutes plus tôt.
    let order = site.ask().await?;
    let dir = order.dir(&site.copies.root);
    sqlx::query("UPDATE full_exports SET requested_at = requested_at - interval '3 minutes'")
        .execute(&site.pool)
        .await?;
    let mut pause = Turns(40);
    let (task, asked) = tokio::join!(run(site.copies.clone(), &clock, &mut pause), async {
        site.settled().await?;
        let order = site.ask().await?;
        let dir = order.dir(&site.copies.root);
        site.send.send(order).await.map_err(|_| "file fermée")?;
        TestResult::Ok(dir)
    });
    assert_eq!(task, Exit::Stopped);
    let asked = asked?;
    assert!(!dir.exists(), "la demande interrompue n'a rien écrit");
    // Les fichiers du jeu n'ont pas l'empreinte de leur contenu : tous sont dits abîmés, et la copie se fait.
    let state = site.state().await?;
    assert!(matches!(state, State::Ready { files: 0, missing: 7, audit_rows: Some(1..), .. }), "{state:?}");
    for name in ["manifest.json", "messages.jsonl", "audit-000001.jsonl", "files"] {
        assert!(asked.join(name).exists(), "{name}");
    }
    assert_eq!(run(site.copies.clone(), &clock, &mut Turns(1)).await, Exit::Stopped);
    assert_eq!(site.copies_on_disk()?, 1);

    sqlx::query("DELETE FROM full_exports").execute(&site.pool).await?;
    site.copies.journal = None;
    let mut pause = Turns(40);
    let (_, sent) = tokio::join!(run(site.copies.clone(), &clock, &mut pause), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        site.send.send(site.ask().await?).await.map_err(|_| "file fermée")?;
        TestResult::Ok(())
    });
    sent?;
    assert!(matches!(site.state().await?, State::Ready { audit_rows: None, .. }));
    assert_eq!(site.copies_on_disk()?, 1, "l'ancienne est partie");
    Ok(())
}

fn slow_disk(_: &Path) -> std::io::Result<u64> {
    std::thread::sleep(Duration::from_millis(300));
    Ok(u64::MAX)
}

/// L'arrêt du service arrête la copie en cours, qui ne laisse rien ; un disque trop plein aussi. La page dit pourquoi.
#[tokio::test]
async fn ac_p2_t13_background_copy_says_why_it_failed() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut site = site(pool, "echec").await?;
    let clock = FakeClock::new(now()?);
    for (free, turns, why) in
        [(slow_disk as fn(&Path) -> std::io::Result<u64>, 8, Failure::Interrupted), (|_| Ok(0), 40, Failure::NoRoom)]
    {
        site.copies.free = free;
        let mut pause = Turns(turns);
        let (_, sent) = tokio::join!(run(site.copies.clone(), &clock, &mut pause), async {
            tokio::time::sleep(Duration::from_millis(80)).await;
            site.send.send(site.ask().await?).await.map_err(|_| "file fermée")?;
            TestResult::Ok(())
        });
        sent?;
        assert_eq!(site.state().await?, State::Failed(why));
        assert_eq!(site.copies_on_disk()?, 0, "{why:?}");
    }
    Ok(())
}

fn alone(temp: &Path) -> std::io::Result<u64> {
    let root = temp.parent().ok_or(std::io::ErrorKind::NotFound)?;
    Ok(if std::fs::read_dir(root)?.count() == 1 { u64::MAX } else { 0 })
}

/// Une copie supprimée à l'instant part du disque avant que la suivante s'écrive : elle tiendrait la place, et toutes les données.
#[tokio::test]
async fn ac_p2_t13_removed_copy_leaves_before_the_next_one() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut site = site(pool, "suivante").await?;
    site.copies.free = alone;
    let clock = FakeClock::new(now()?);
    let mut pause = Turns(60);
    let (_, sent) = tokio::join!(run(site.copies.clone(), &clock, &mut pause), async {
        for _ in 0..2 {
            // Entre deux ménages, la tâche attend.
            tokio::time::sleep(Duration::from_millis(80)).await;
            if let Some(copy) = last(&mut *site.copies.pool.acquire().await?, &owner()?).await? {
                assert!(matches!(copy.state, State::Ready { .. }), "{:?}", copy.state);
                std::fs::write(site.copies.root.join(&copy.id).join("temoin"), "en clair")?;
                assert!(remove(&mut *site.copies.pool.acquire().await?, &owner()?, &copy.id, now()?).await?);
            }
            site.send.send(site.ask().await?).await.map_err(|_| "file fermée")?;
            site.settled().await?;
        }
        TestResult::Ok(())
    });
    sent?;
    assert!(matches!(site.state().await?, State::Ready { .. }), "{:?}", site.state().await?);
    assert_eq!(site.copies_on_disk()?, 1);
    Ok(())
}
