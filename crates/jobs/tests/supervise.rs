//! P1-T18 : surveillance des tâches de fond. Une tâche qui meurt (panique ou erreur) est relancée après une attente
//! fixe ; une tâche arrêtée sur demande, ou sans objet, ne l'est pas.

use std::future::{Future, ready};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use domain::limits;
use domain::mailbox::{FetchBatch, ImapUid, MailCursor, MailFolder, SourceError, UidValidity};
use domain::ports::InboundMailSource;
use jobs::reception::{Pause, ingest_all};
use jobs::supervise::{Exit, every, supervise, unless_panic};
use sqlx::PgPool;
use store::blobs::FsBlobStore;
use store::mailboxes::MailboxConfig;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Pause simulée, partagée entre clones : note les délais demandés et demande l'arrêt à la pause numéro `stop_at`.
#[derive(Clone)]
struct CountedPause {
    delays: Arc<Mutex<Vec<Duration>>>,
    stop_at: usize,
}

impl CountedPause {
    fn new(stop_at: usize) -> Self {
        Self { delays: Arc::new(Mutex::new(Vec::new())), stop_at }
    }

    fn delays(&self) -> Vec<Duration> {
        self.delays.lock().map(|delays| delays.clone()).unwrap_or_default()
    }
}

impl Pause for CountedPause {
    fn pause(&mut self, delay: Duration) -> impl Future<Output = bool> + Send {
        let count = self.delays.lock().map(|mut delays| {
            delays.push(delay);
            delays.len()
        });
        ready(count.is_ok_and(|n| n < self.stop_at))
    }
}

/// Fait mourir la tâche courante comme une panique (déroulement de la pile), sans message sur la sortie d'erreur.
fn die() -> ! {
    std::panic::resume_unwind(Box::new("panique d'essai"))
}

/// Tâche d'essai : rend les issues de `script` l'une après l'autre (`None` = panique), puis `Exit::Stopped`.
fn scripted(
    script: Vec<Option<Exit>>,
    starts: Arc<AtomicUsize>,
) -> impl FnMut() -> std::pin::Pin<Box<dyn Future<Output = Exit> + Send>> {
    move || {
        let run = starts.fetch_add(1, Ordering::SeqCst);
        let step = script.get(run).copied();
        Box::pin(async move {
            match step {
                Some(Some(exit)) => exit,
                Some(None) => die(),
                None => Exit::Stopped,
            }
        })
    }
}

#[tokio::test]
async fn ac_p1_t18_panicking_task_is_restarted() {
    let starts = Arc::new(AtomicUsize::new(0));
    let pause = CountedPause::new(usize::MAX);
    supervise("essai", scripted(vec![None, None], starts.clone()), pause.clone()).await;
    assert_eq!(starts.load(Ordering::SeqCst), 3, "deux paniques, puis le lancement qui s'arrête sur demande");
    assert_eq!(pause.delays(), [limits::TASK_RESTART_DELAY; 2], "une attente fixe avant chaque relance");
}

#[tokio::test]
async fn ac_p1_t18_failed_task_is_restarted() {
    let starts = Arc::new(AtomicUsize::new(0));
    let pause = CountedPause::new(usize::MAX);
    supervise("essai", scripted(vec![Some(Exit::Failed)], starts.clone()), pause.clone()).await;
    assert_eq!(starts.load(Ordering::SeqCst), 2);
    assert_eq!(pause.delays(), [limits::TASK_RESTART_DELAY]);
}

#[tokio::test]
async fn ac_p1_t18_disabled_task_is_not_restarted() {
    let starts = Arc::new(AtomicUsize::new(0));
    let pause = CountedPause::new(usize::MAX);
    supervise("essai", scripted(vec![Some(Exit::Disabled), None], starts.clone()), pause.clone()).await;
    assert_eq!(starts.load(Ordering::SeqCst), 1, "une tâche sans objet n'est pas relancée");
    assert_eq!(pause.delays(), [], "aucune attente");
}

#[tokio::test]
async fn ac_p1_t18_stop_during_restart_delay_ends_supervision() {
    let starts = Arc::new(AtomicUsize::new(0));
    let pause = CountedPause::new(1);
    supervise("essai", scripted(vec![None, None, None], starts.clone()), pause.clone()).await;
    assert_eq!(starts.load(Ordering::SeqCst), 1, "arrêt demandé pendant l'attente : plus aucune relance");
}

#[tokio::test]
async fn ac_p1_t18_stopped_task_ends_supervision_without_pause() {
    let starts = Arc::new(AtomicUsize::new(0));
    let pause = CountedPause::new(1);
    supervise("essai", scripted(vec![Some(Exit::Stopped), None], starts.clone()), pause.clone()).await;
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    assert_eq!(pause.delays(), [], "aucune attente après un arrêt demandé");
}

#[tokio::test]
async fn ac_p1_t18_guard_passes_the_value_through() {
    let value = unless_panic(async {
        tokio::task::yield_now().await;
        7
    });
    assert_eq!(value.await, Some(7));
}

/// Une panique au milieu d'un traitement (après une attente) s'arrête à la garde : l'appelant continue.
#[tokio::test]
async fn ac_p1_t18_guard_contains_a_panic() {
    let crashed = unless_panic(async {
        tokio::task::yield_now().await;
        die()
    });
    assert_eq!(crashed.await, None::<()>);
    assert_eq!(unless_panic(async { 1 }).await, Some(1), "la garde suivante n'est pas touchée");
}

/// Source dont la relève panique : le défaut imprévu d'une bibliothèque, pour une seule boîte.
struct PanickingSource;

impl InboundMailSource for PanickingSource {
    async fn fetch(&mut self, _: MailFolder, _: Option<MailCursor>) -> Result<FetchBatch, SourceError> {
        die()
    }

    async fn mark_seen(&mut self, _: MailFolder, _: UidValidity, _: ImapUid) -> Result<(), SourceError> {
        Ok(())
    }

    async fn wait_for_new(&mut self, _: MailFolder) -> Result<(), SourceError> {
        Ok(())
    }
}

/// Dossiers jetables de l'essai : blobs (0700) et identifiants, avec le secret `mailbox-support` en 0400.
fn dirs(test: &str) -> Result<(FsBlobStore, std::path::PathBuf), Box<dyn std::error::Error>> {
    use std::os::unix::fs::PermissionsExt;
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("supervise").join(test);
    let _ = std::fs::remove_dir_all(&root);
    let (blobs, credentials) = (root.join("blobs"), root.join("credentials"));
    for dir in [&blobs, &credentials] {
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    std::fs::write(credentials.join("mailbox-support"), "aaaa")?;
    std::fs::set_permissions(credentials.join("mailbox-support"), std::fs::Permissions::from_mode(0o400))?;
    Ok((FsBlobStore::open(&blobs)?, credentials))
}

async fn enable_mailbox(pool: &PgPool) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('support@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-support')",
    )
    .execute(pool)
    .await
    .map(drop)
}

/// Avant : la panique de la relève d'une boîte était avalée, et cette boîte n'était plus jamais relevée, sans témoin.
#[tokio::test]
async fn ac_p1_t18_mailbox_panic_fails_the_ingestion() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    enable_mailbox(&pool).await?;
    let (blobs, credentials) = dirs("panic")?;
    let connect = |_: &MailboxConfig, _| Ok(PanickingSource);
    let exit =
        ingest_all(&pool, Some(blobs), Some(&credentials), connect, &Default::default(), CountedPause::new(usize::MAX))
            .await;
    assert_eq!(exit, Exit::Failed, "la surveillance relancera la relève de toutes les boîtes");
    Ok(())
}

/// Une boîte désactivée pendant que son alerte est levée ne la garde pas levée après la relance de la relève.
#[tokio::test]
async fn ac_p1_t2_missing_junk_alert_forgets_disabled_mailbox() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (blobs, credentials) = dirs("forgotten")?;
    let missing = Arc::new(jobs::reception::Verdict::default());
    missing.set(domain::MailboxId::parse("00000000-0000-7000-8000-000000000001")?, true);
    let connect = |_: &MailboxConfig, _| Ok(PanickingSource);
    let exit = ingest_all(&pool, Some(blobs), Some(&credentials), connect, &missing, CountedPause::new(1)).await;
    assert_eq!(exit, Exit::Stopped);
    assert!(!missing.raised());
    Ok(())
}

/// Sans boîte, la relève attend la première ajoutée à l'écran (P2-T38c), jusqu'à l'arrêt.
#[tokio::test]
async fn ac_p1_t18_ingestion_without_mailbox_waits() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (blobs, credentials) = dirs("disabled")?;
    let connect = |_: &MailboxConfig, _| Ok(PanickingSource);
    let pause = CountedPause::new(2);
    let exit = ingest_all(&pool, Some(blobs), Some(&credentials), connect, &Default::default(), pause.clone()).await;
    assert_eq!(exit, Exit::Stopped);
    assert_eq!(pause.delays(), [limits::MAILBOX_RELOAD_INTERVAL; 2]);
    Ok(())
}

/// Toutes les boîtes activées ont un secret refusé : rien n'est relevé. Ce n'est pas un arrêt demandé : la relève est
/// réessayée, et un secret corrigé est repris sans redémarrage.
#[tokio::test]
async fn ac_p1_t18_ingestion_with_every_secret_refused_fails() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    enable_mailbox(&pool).await?;
    let (blobs, credentials) = dirs("refused")?;
    std::fs::remove_file(credentials.join("mailbox-support"))?;
    let connect = |_: &MailboxConfig, _| Ok(PanickingSource);
    let exit =
        ingest_all(&pool, Some(blobs), Some(&credentials), connect, &Default::default(), CountedPause::new(usize::MAX))
            .await;
    assert_eq!(exit, Exit::Failed);
    Ok(())
}

/// Boîte activée mais dossier des bruts absent : erreur de configuration, réessayée (et journalisée) plutôt qu'un
/// abandon définitif et silencieux.
#[tokio::test]
async fn ac_p1_t18_ingestion_without_blob_dir_fails() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    enable_mailbox(&pool).await?;
    let (_, credentials) = dirs("noblobs")?;
    let connect = |_: &MailboxConfig, _| Ok(PanickingSource);
    let exit = ingest_all(
        &pool,
        None::<FsBlobStore>,
        Some(&credentials),
        connect,
        &Default::default(),
        CountedPause::new(usize::MAX),
    )
    .await;
    assert_eq!(exit, Exit::Failed);
    Ok(())
}

/// Une tâche à rythme fixe fait un passage, se repose le temps demandé, et recommence jusqu'à l'arrêt : le passage a
/// lieu avant la première pause, et l'arrêt demandé pendant une pause termine la boucle sans passage de plus.
#[tokio::test]
async fn ac_p1_t18_fixed_rhythm_task_repeats_until_stopped() -> TestResult {
    let mut pause = CountedPause::new(3);
    let passes = AtomicUsize::new(0);
    let rest = Duration::from_secs(7);
    every(&mut pause, rest, || async {
        passes.fetch_add(1, Ordering::SeqCst);
    })
    .await;
    assert_eq!(passes.load(Ordering::SeqCst), 3, "un passage avant chaque pause, aucun après l'arrêt");
    assert_eq!(pause.delays(), [rest; 3]);
    Ok(())
}
