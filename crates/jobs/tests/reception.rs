//! P1-T2 : job de réception (relever → bornes → blob → COMMIT → `\Seen`), sur `MemorySource` et une base jetable.

#[path = "support/capture.rs"]
mod capture;

use std::collections::BTreeSet;
use std::future::{Future, ready};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use domain::ids::MailboxId;
use domain::limits;
use domain::mailbox::{FetchBatch, Fetched, ImapUid, MailCursor, MailFolder, SourceError, UidValidity};
use domain::ports::{InboundMailSource, Rng};
use jobs::reception::{Pause, Verdict, ingest_all, ingest_once, ingest_reloading, run};
use mail::MemorySource;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use store::blobs::FsBlobStore;
use store::mailboxes::MailboxConfig;
use testkit::SeededRng;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Error = Box<dyn std::error::Error>;

/// Source qui compte ses relèves et peut refuser `\Seen` (panne entre le COMMIT et `\Seen`).
struct Probe {
    inner: MemorySource,
    fetches: usize,
    fail_seen: bool,
}

impl InboundMailSource for Probe {
    fn fetch(
        &mut self,
        folder: MailFolder,
        after: Option<MailCursor>,
    ) -> impl Future<Output = Result<FetchBatch, SourceError>> + Send {
        self.fetches += 1;
        self.inner.fetch(folder, after)
    }
    fn mark_seen(
        &mut self,
        folder: MailFolder,
        uid_validity: UidValidity,
        uid: ImapUid,
    ) -> impl Future<Output = Result<(), SourceError>> + Send {
        let fail = self.fail_seen;
        let inner = self.inner.mark_seen(folder, uid_validity, uid);
        async move { if fail { Err(SourceError::Unavailable) } else { inner.await } }
    }
    fn wait_for_new(&mut self, folder: MailFolder) -> impl Future<Output = Result<(), SourceError>> + Send {
        self.inner.wait_for_new(folder)
    }
}

fn probe(validity: u32) -> Result<Probe, Error> {
    Ok(Probe {
        inner: MemorySource::new(UidValidity::new(validity).ok_or("UIDVALIDITY nulle")?),
        fetches: 0,
        fail_seen: false,
    })
}

/// Pause simulée : note les délais demandés, et demande l'arrêt après `stop_after` pauses (aucun sommeil réel).
#[derive(Clone)]
struct FakePause {
    delays: Vec<Duration>,
    stop_after: usize,
}

impl Pause for FakePause {
    fn pause(&mut self, delay: Duration) -> impl Future<Output = bool> + Send {
        self.delays.push(delay);
        ready(self.delays.len() < self.stop_after)
    }
}

fn blob_dir(test: &str) -> Result<(PathBuf, FsBlobStore), Error> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("reception").join(test);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    let blobs = FsBlobStore::open(&dir)?;
    Ok((dir, blobs))
}

/// Nombre de blobs écrits sous `dir`.
fn blob_count(dir: &Path) -> Result<usize, Error> {
    let mut count = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(folder) = stack.pop() {
        for entry in std::fs::read_dir(folder)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() { stack.push(entry.path()) } else { count += 1 }
        }
    }
    Ok(count)
}

async fn mailbox(pool: &PgPool) -> Result<MailboxId, Error> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('support@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-support') RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    Ok(MailboxId::parse(&id)?)
}

fn config(id: MailboxId, junk: Option<&str>) -> Result<MailboxConfig, Error> {
    Ok(MailboxConfig {
        id,
        secret_ref: domain::mailbox::SecretName::parse("mailbox-support")?,
        send_secret: None,
        junk_folder: junk.map(str::to_owned),
        sent_folder: None,
        imap_host: "imap".into(),
        imap_port: 993,
        login: "support@example.org".into(),
        authserv_id: None,
        reply_domain: "example.org".into(),
        plus_addressing: false,
    })
}

/// Empreintes des emails stockés au registre.
async fn stored(pool: &PgPool) -> sqlx::Result<BTreeSet<Vec<u8>>> {
    let rows: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT raw_sha256 FROM inbound_emails WHERE status = 'stored'").fetch_all(pool).await?;
    Ok(rows.into_iter().collect())
}

fn sha(raw: &[u8]) -> Vec<u8> {
    Sha256::digest(raw).to_vec()
}

/// Panne au COMMIT (contrainte différée qui échoue tant que `crash.on`) : ni ligne, ni curseur, ni `\Seen`.
async fn arm_commit_crash(pool: &PgPool) -> sqlx::Result<()> {
    for sql in [
        "CREATE TABLE crash (on_commit boolean NOT NULL)",
        "INSERT INTO crash VALUES (false)",
        "CREATE FUNCTION crash() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
           IF (SELECT on_commit FROM crash) THEN RAISE EXCEPTION 'panne simulée'; END IF; RETURN NULL; END $$",
        "CREATE CONSTRAINT TRIGGER crash AFTER INSERT ON inbound_emails DEFERRABLE INITIALLY DEFERRED
           FOR EACH ROW EXECUTE FUNCTION crash()",
    ] {
        sqlx::query(sql).execute(pool).await?;
    }
    Ok(())
}

async fn set_crash(pool: &PgPool, on: bool) -> sqlx::Result<()> {
    sqlx::query("UPDATE crash SET on_commit = $1").bind(on).execute(pool).await.map(|_| ())
}

#[tokio::test]
async fn ac_p1_t2_seen_only_after_commit() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = mailbox(&pool).await?;
    let (_, blobs) = blob_dir("seen-after-commit")?;
    let mut source = probe(7)?;
    let uid = source.inner.deliver(MailFolder::Inbox, b"Subject: a\r\n\r\nx".to_vec())?;
    arm_commit_crash(&pool).await?;
    set_crash(&pool, true).await?;
    assert!(ingest_once(&mut source, &blobs, &pool, id, MailFolder::Inbox).await.is_err());
    assert_eq!(source.inner.is_seen(MailFolder::Inbox, uid), Some(false));
    assert_eq!(store::inbound::cursor(&pool, id, MailFolder::Inbox).await?, None);
    assert!(stored(&pool).await?.is_empty());
    // Relance : l'email est relu, inscrit, puis marqué lu.
    set_crash(&pool, false).await?;
    assert_eq!(ingest_once(&mut source, &blobs, &pool, id, MailFolder::Inbox).await?.fetched, 1);
    assert_eq!(source.inner.is_seen(MailFolder::Inbox, uid), Some(true));
    assert_eq!(stored(&pool).await?, BTreeSet::from([sha(b"Subject: a\r\n\r\nx")]));
    Ok(())
}

/// AC-MAIL-IN-2 : deux relèves en parallèle du même email (deux instances, par erreur) : une seule ligne.
#[tokio::test]
async fn ac_p1_t2_parallel_ingest_single_message() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = mailbox(&pool).await?;
    let (dir, blobs) = blob_dir("parallel")?;
    let (mut a, mut b) = (probe(7)?, probe(7)?);
    for source in [&mut a, &mut b] {
        source.inner.deliver(MailFolder::Inbox, b"Subject: parallel\r\n\r\nx".to_vec())?;
    }
    let (ra, rb) = tokio::join!(
        ingest_once(&mut a, &blobs, &pool, id, MailFolder::Inbox),
        ingest_once(&mut b, &blobs, &pool, id, MailFolder::Inbox)
    );
    assert_eq!(ra?.recorded + rb?.recorded, 1);
    assert_eq!(stored(&pool).await?.len(), 1);
    assert_eq!(blob_count(&dir)?, 1);
    Ok(())
}

/// AC-MAIL-IN-4 : un email de 30 Mio est rejeté proprement (ligne `rejected`, aucun blob, laissé non lu) ; de même
/// pour des en-têtes de plus de 1 Mio. Les suivants sont reçus normalement.
#[tokio::test]
async fn ac_p1_t2_oversized_email_rejected() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = mailbox(&pool).await?;
    let (dir, blobs) = blob_dir("oversized")?;
    let mut source = probe(7)?;
    let big = source.inner.deliver(MailFolder::Inbox, vec![b'a'; 30 * limits::MIB])?;
    let headers = source.inner.deliver(MailFolder::Inbox, vec![b'h'; limits::MAX_HEADERS_BYTES + 1])?;
    let fine = source.inner.deliver(MailFolder::Inbox, b"Subject: ok\r\n\r\nx".to_vec())?;
    assert_eq!(ingest_once(&mut source, &blobs, &pool, id, MailFolder::Inbox).await?.recorded, 3);
    let rows: Vec<(i64, String, Option<String>, i64)> =
        sqlx::query_as("SELECT uid, status, reject_reason, size_bytes FROM inbound_emails ORDER BY uid")
            .fetch_all(&pool)
            .await?;
    let over = i64::try_from(30 * limits::MIB)?;
    let header_size = i64::try_from(limits::MAX_HEADERS_BYTES + 1)?;
    assert_eq!(
        rows,
        [
            (1, "rejected".to_owned(), Some("too_large".to_owned()), over),
            (2, "rejected".to_owned(), Some("headers_too_large".to_owned()), header_size),
            (3, "stored".to_owned(), None, 16),
        ]
    );
    assert_eq!(blob_count(&dir)?, 1);
    for (uid, seen) in [(big, false), (headers, false), (fine, true)] {
        assert_eq!(source.inner.is_seen(MailFolder::Inbox, uid), Some(seen));
    }
    Ok(())
}

/// Une source qui rend la main tout de suite ne fait pas tourner la boucle à vide : une relève par pause d'au moins
/// `INGEST_MIN_POLL_INTERVAL` ; les indésirables sont relevés si la boîte en a.
#[tokio::test]
async fn ac_p1_t2_poll_interval_respected() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = mailbox(&pool).await?;
    let (_, blobs) = blob_dir("interval")?;
    let mut source = probe(7)?;
    let junk = source.inner.deliver(MailFolder::Junk, b"Subject: spam\r\n\r\nx".to_vec())?;
    let config = config(id, Some("Junk"))?;
    let mut pause = FakePause { delays: Vec::new(), stop_after: 3 };
    run(&mut source, &blobs, &pool, &config, &Verdict::default(), &mut pause).await;
    assert_eq!(pause.delays, [limits::INGEST_MIN_POLL_INTERVAL; 3]);
    // Par cycle : réception vide (1 relève), indésirables (1 lot au premier cycle, puis 1 relève vide).
    assert_eq!(source.fetches, 3 * 2 + 1);
    assert_eq!(source.inner.is_seen(MailFolder::Junk, junk), Some(true));
    Ok(())
}

/// Une seule relève par boîte : tant qu'une autre relève tient le verrou, celle-ci attend sans rien relever.
#[tokio::test]
async fn ac_p1_t2_single_ingest_per_mailbox() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = mailbox(&pool).await?;
    let (_, blobs) = blob_dir("single")?;
    let mut source = probe(7)?;
    source.inner.deliver(MailFolder::Inbox, b"Subject: a\r\n\r\nx".to_vec())?;
    let config = config(id, None)?;
    let other = store::inbound::try_lock_ingest(&pool, id).await?.ok_or("verrou non pris")?;
    assert!(store::inbound::try_lock_ingest(&pool, id).await?.is_none());
    let mut pause = FakePause { delays: Vec::new(), stop_after: 2 };
    run(&mut source, &blobs, &pool, &config, &Verdict::default(), &mut pause).await;
    assert_eq!((source.fetches, pause.delays.len()), (0, 2));
    other.release().await?;
    let mut pause = FakePause { delays: Vec::new(), stop_after: 1 };
    run(&mut source, &blobs, &pool, &config, &Verdict::default(), &mut pause).await;
    assert_eq!(stored(&pool).await?.len(), 1);
    Ok(())
}

/// Pause qui note si le verrou de la boîte est libre, et à la première tue la connexion qui le tient (PostgreSQL
/// redémarré, par exemple).
struct KillLock {
    pool: PgPool,
    id: MailboxId,
    free: Vec<bool>,
}

impl Pause for KillLock {
    async fn pause(&mut self, _: Duration) -> bool {
        let free = match store::inbound::try_lock_ingest(&self.pool, self.id).await {
            Ok(Some(lock)) => lock.release().await.is_ok(),
            _ => false,
        };
        self.free.push(free);
        if self.free.len() == 1 {
            // Seulement dans la base de ce test : les tests voisins (migrations comprises) prennent aussi des verrous.
            let kill = "SELECT pg_terminate_backend(pid) FROM pg_locks WHERE locktype = 'advisory' AND granted
                AND database = (SELECT oid FROM pg_database WHERE datname = current_database())";
            let _ = sqlx::query(kill).execute(&self.pool).await;
            let gone = "SELECT NOT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory'
                AND database = (SELECT oid FROM pg_database WHERE datname = current_database())), pg_sleep(0.05)::text";
            for _ in 0..100 {
                if sqlx::query_scalar::<_, bool>(gone).fetch_one(&self.pool).await.unwrap_or(false) {
                    break;
                }
            }
        }
        self.free.len() < 2
    }
}

/// Connexion du verrou coupée entre deux cycles : le cycle suivant le voit et le reprend avant de relever.
#[tokio::test]
async fn ac_p1_t1_lost_lock_retaken() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = mailbox(&pool).await?;
    let (_, blobs) = blob_dir("lost-lock")?;
    let mut source = probe(7)?;
    let mut pause = KillLock { pool: pool.clone(), id, free: Vec::new() };
    run(&mut source, &blobs, &pool, &config(id, None)?, &Verdict::default(), &mut pause).await;
    assert_eq!((pause.free, source.fetches), (vec![false, false], 2));
    Ok(())
}

/// Une boîte dont la réception commence par un email que le serveur ne rend pas : une erreur tant que `passed` est faux,
/// puis cet email dépassé et le suivant rendu. Les indésirables viennent de `inner`.
struct Stuck {
    inner: MemorySource,
    passed: bool,
    waits: usize,
}

impl InboundMailSource for Stuck {
    async fn fetch(&mut self, folder: MailFolder, after: Option<MailCursor>) -> Result<FetchBatch, SourceError> {
        if folder == MailFolder::Junk {
            return self.inner.fetch(folder, after).await;
        }
        let mut batch = FetchBatch::new(UidValidity::new(7).ok_or(SourceError::Protocol)?);
        if !self.passed {
            return Err(SourceError::Unreadable);
        }
        if after.is_none() {
            let (first, second) = (ImapUid::new(1), ImapUid::new(2));
            let (first, second) = first.zip(second).ok_or(SourceError::Protocol)?;
            for item in [Fetched::Unreadable { uid: first }, Fetched::Message { uid: second, raw: b"\r\nx".to_vec() }] {
                batch.push(item).map_err(|_| SourceError::Protocol)?;
            }
        }
        Ok(batch)
    }
    async fn mark_seen(&mut self, _: MailFolder, _: UidValidity, _: ImapUid) -> Result<(), SourceError> {
        Ok(())
    }
    async fn wait_for_new(&mut self, _: MailFolder) -> Result<(), SourceError> {
        self.waits += 1;
        Ok(())
    }
}

/// Audit du 22 déc. 2026 (E3) : un email que le serveur ne rend pas n'arrête que son dossier, et sans avancer. Dépassé
/// plus tard, il compte comme écart au rapprochement quotidien.
#[tokio::test]
async fn ac_p1_t2_unreadable_email_never_silent() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = mailbox(&pool).await?;
    let (_, blobs) = blob_dir("unreadable")?;
    let validity = UidValidity::new(7).ok_or("nulle")?;
    let mut source = Stuck { inner: MemorySource::new(validity), passed: false, waits: 0 };
    source.inner.deliver(MailFolder::Junk, b"Subject: spam\r\n\r\nx".to_vec())?;
    let config = config(id, Some("Junk"))?;
    let mut pause = FakePause { delays: Vec::new(), stop_after: 3 };
    run(&mut source, &blobs, &pool, &config, &Verdict::default(), &mut pause).await;
    assert_eq!(stored(&pool).await?.len(), 1, "indésirables relevés");
    // Le serveur répond : la relève attend du nouveau (IDLE), sans l'attente croissante d'une panne.
    assert_eq!((pause.delays, source.waits), (vec![Duration::from_secs(5); 3], 3));
    assert_eq!(store::inbound::cursor(&pool, id, MailFolder::Inbox).await?, None);

    source.passed = true;
    let progress = ingest_once(&mut source, &blobs, &pool, id, MailFolder::Inbox).await?;
    assert_eq!((progress.fetched, progress.recorded, stored(&pool).await?.len()), (2, 1, 2));
    let cursor = store::inbound::cursor(&pool, id, MailFolder::Inbox).await?;
    assert_eq!(cursor, Some(MailCursor { uid_validity: validity, last_uid: 2 }));
    let present = [1, 2].into_iter().filter_map(ImapUid::new).map(|uid| (uid, None, None)).collect();
    let listing = domain::reconcile::Listing { uid_validity: validity, last_uid: None, emails: present };
    let compared = store::reconcile::compare_folder(&pool, id, MailFolder::Inbox, &listing).await?;
    assert_eq!(compared.missing, [ImapUid::new(1).ok_or("nul")?]);
    Ok(())
}

/// Une boîte dont le dossier `missing` n'existe plus chez le fournisseur ; l'autre vient de `inner`.
struct NoFolder {
    inner: MemorySource,
    missing: Option<MailFolder>,
    waits: usize,
}

impl InboundMailSource for NoFolder {
    async fn fetch(&mut self, folder: MailFolder, after: Option<MailCursor>) -> Result<FetchBatch, SourceError> {
        if Some(folder) == self.missing {
            return Err(SourceError::FolderMissing);
        }
        self.inner.fetch(folder, after).await
    }
    async fn mark_seen(&mut self, folder: MailFolder, v: UidValidity, uid: ImapUid) -> Result<(), SourceError> {
        self.inner.mark_seen(folder, v, uid).await
    }
    async fn wait_for_new(&mut self, _: MailFolder) -> Result<(), SourceError> {
        self.waits += 1;
        Ok(())
    }
}

/// Audit du 22 déc. 2026 (07, E7) : le dossier des indésirables renommé ne ralentit pas la réception. Elle attend
/// toujours le nouveau (IDLE), sans l'attente croissante d'une panne.
#[tokio::test]
async fn ac_p1_t2_missing_junk_never_slows_the_inbox() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = mailbox(&pool).await?;
    let (_, blobs) = blob_dir("no-junk")?;
    let inner = MemorySource::new(UidValidity::new(7).ok_or("nulle")?);
    let mut source = NoFolder { inner, missing: Some(MailFolder::Junk), waits: 0 };
    source.inner.deliver(MailFolder::Inbox, b"Subject: a\r\n\r\nx".to_vec())?;
    let mut pause = FakePause { delays: Vec::new(), stop_after: 3 };
    let (capture, _guard) = capture::Capture::install();
    let health = jobs::health::Health::default();
    let missing = std::sync::Arc::clone(&health.reception);
    run(&mut source, &blobs, &pool, &config(id, Some("Junk"))?, &missing, &mut pause).await;
    assert_eq!(stored(&pool).await?.len(), 1);
    // L'alerte sort : une seule ligne `ERROR` pour trois cycles, et la sonde interne la nomme.
    let lines = capture.messages("dossier non relevé : vérifier son nom chez l'hébergeur");
    let levels: Vec<_> = lines.iter().filter_map(|line| line.get("level")).collect();
    assert_eq!(levels, ["ERROR"]);
    let now = domain::Timestamp::EPOCH;
    assert_eq!(domain::ports::TaskHealth::stalled(&health, now), ["indesirables_introuvables"]);
    assert_eq!((pause.delays, source.waits), (vec![Duration::from_secs(5); 3], 3));
    // La réception refusée, elle, reste une panne : attente croissante.
    source.missing = Some(MailFolder::Inbox);
    let mut pause = FakePause { delays: Vec::new(), stop_after: 3 };
    run(&mut source, &blobs, &pool, &config(id, Some("Junk"))?, &Verdict::default(), &mut pause).await;
    assert_eq!((pause.delays, source.waits), ([5, 10, 20].map(Duration::from_secs).to_vec(), 3));
    Ok(())
}

/// Le témoin nomme la situation tant qu'une boîte au moins la vit : la relève d'une autre boîte ne l'efface pas, et il
/// cesse seul au retour du dossier.
#[tokio::test]
async fn ac_p1_t2_missing_junk_alarm_ends_with_the_folder() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = mailbox(&pool).await?;
    let (_, blobs) = blob_dir("junk-back")?;
    let inner = MemorySource::new(UidValidity::new(7).ok_or("nulle")?);
    let mut source = NoFolder { inner, missing: Some(MailFolder::Junk), waits: 0 };
    let (config, missing) = (config(id, Some("Junk"))?, Verdict::default());
    let other = MailboxId::parse("0190a8f0-0000-7000-8000-0000000000b2")?;
    let pause = || FakePause { delays: Vec::new(), stop_after: 1 };
    missing.set(other, true);
    run(&mut source, &blobs, &pool, &config, &missing, &mut pause()).await;
    missing.set(other, false);
    assert!(missing.raised(), "la boîte relevée n'a toujours pas son dossier");
    missing.set(other, true);
    source.missing = None;
    run(&mut source, &blobs, &pool, &config, &missing, &mut pause()).await;
    assert!(missing.raised(), "l'autre boîte attend toujours le sien");
    missing.set(other, false);
    assert!(!missing.raised());
    // Une autre instance relève la boîte : ce qu'elle voit ne se sait pas d'ici, l'alerte ancienne ne reste pas.
    missing.set(id, true);
    let held = store::inbound::try_lock_ingest(&pool, id).await?.ok_or("verrou libre attendu")?;
    run(&mut source, &blobs, &pool, &config, &missing, &mut pause()).await;
    assert!(!missing.raised());
    held.release().await?;
    Ok(())
}

/// En panne, l'attente double à partir du délai minimal, sans dépasser `INGEST_MAX_BACKOFF`.
#[tokio::test]
async fn ac_p1_t2_backoff_bounded() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = mailbox(&pool).await?;
    let (_, blobs) = blob_dir("backoff")?;
    let mut source = probe(7)?;
    source.inner.set_unavailable(true);
    let config = config(id, None)?;
    let mut pause = FakePause { delays: Vec::new(), stop_after: 9 };
    run(&mut source, &blobs, &pool, &config, &Verdict::default(), &mut pause).await;
    let seconds: Vec<u64> = pause.delays.iter().map(Duration::as_secs).collect();
    assert_eq!(seconds, [5, 10, 20, 40, 80, 160, 300, 300, 300]);
    Ok(())
}

/// Suites aléatoires de dépôts (parfois en double), relèves, pannes au COMMIT ou avant `\Seen`, renumérotations :
/// chaque contenu déposé est inscrit exactement une fois, aucun n'est perdu, aucun `\Seen` sans ligne en base.
#[tokio::test]
async fn prop_ingest_idempotent() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = mailbox(&pool).await?;
    arm_commit_crash(&pool).await?;
    for seed in 0..24u64 {
        sqlx::query("DELETE FROM inbound_copies").execute(&pool).await?;
        sqlx::query("DELETE FROM inbound_emails").execute(&pool).await?;
        sqlx::query("UPDATE mailboxes SET uid_validity = NULL, last_uid = NULL").execute(&pool).await?;
        let (_, blobs) = blob_dir(&format!("prop-{seed}"))?;
        let mut rng = SeededRng::new(seed);
        let mut source = probe(1)?;
        // Le i-ème email déposé porte l'UID i + 1, avant comme après une renumérotation (l'ordre est gardé).
        let mut delivered: Vec<Vec<u8>> = Vec::new();
        let mut validity = 1;
        for _ in 0..30 {
            match rng.next_u64() % 6 {
                0 | 1 => {
                    let n = rng.next_u64() % 8; // contenus répétés : même brut déposé deux fois
                    let raw = format!("Subject: {n}\r\n\r\ncorps").into_bytes();
                    source.inner.deliver(MailFolder::Inbox, raw.clone())?;
                    delivered.push(raw);
                }
                2 => {
                    validity += 1;
                    source.inner.renumber(MailFolder::Inbox, UidValidity::new(validity).ok_or("nulle")?);
                }
                3 => {
                    set_crash(&pool, true).await?;
                    let _ = ingest_once(&mut source, &blobs, &pool, id, MailFolder::Inbox).await;
                    set_crash(&pool, false).await?;
                }
                4 => {
                    source.fail_seen = true;
                    ingest_once(&mut source, &blobs, &pool, id, MailFolder::Inbox).await?;
                    source.fail_seen = false;
                }
                _ => {
                    ingest_once(&mut source, &blobs, &pool, id, MailFolder::Inbox).await?;
                }
            }
            // Aucun `\Seen` sans ligne en base.
            let recorded = stored(&pool).await?;
            for (n, raw) in delivered.iter().enumerate() {
                let uid = ImapUid::new(u32::try_from(n + 1)?).ok_or("UID nul")?;
                if source.inner.is_seen(MailFolder::Inbox, uid) == Some(true) {
                    assert!(recorded.contains(&sha(raw)), "graine {seed}");
                }
            }
        }
        while ingest_once(&mut source, &blobs, &pool, id, MailFolder::Inbox).await?.fetched > 0 {}
        let expected: BTreeSet<Vec<u8>> = delivered.iter().map(|raw| sha(raw)).collect();
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM inbound_emails").fetch_one(&pool).await?;
        assert_eq!(stored(&pool).await?, expected, "graine {seed}");
        assert_eq!(usize::try_from(rows)?, expected.len(), "graine {seed}");
    }
    Ok(())
}

/// P1-T1d : deux boîtes activées, dont une sans secret valide. Seule la boîte au secret vérifié est relevée, et la
/// relève s'arrête quand la pause le demande.
#[tokio::test]
async fn ac_p1_t1_ingests_only_checked_mailboxes() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let checked = mailbox(&pool).await?;
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('other@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-absent')",
    )
    .execute(&pool)
    .await?;
    let (dir, blobs) = blob_dir("checked")?;
    // Dossier repris à neuf : un secret en 0400 laissé par une exécution précédente (cache de target/ en CI) ne
    // peut pas être réécrit.
    let credentials = dir.with_extension("credentials");
    let _ = std::fs::remove_dir_all(&credentials);
    std::fs::create_dir_all(&credentials)?;
    std::fs::write(credentials.join("mailbox-support"), "aaaa")?;
    std::fs::set_permissions(credentials.join("mailbox-support"), std::os::unix::fs::PermissionsExt::from_mode(0o400))?;
    let connect = |_: &MailboxConfig, _| {
        let mut source = MemorySource::new(UidValidity::new(7).ok_or(SourceError::Protocol)?);
        source.deliver(MailFolder::Inbox, b"Subject: a\r\n\r\nx".to_vec()).map_err(|_| SourceError::Protocol)?;
        Ok(source)
    };
    let pause = FakePause { delays: Vec::new(), stop_after: 1 };
    let exit = ingest_all(&pool, Some(blobs), Some(&credentials), connect, &Default::default(), pause).await;
    assert_eq!(exit, jobs::supervise::Exit::Stopped);
    let ingested: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT mailbox_id::text FROM inbound_emails").fetch_all(&pool).await?;
    assert_eq!(ingested, [checked.to_string()]);
    Ok(())
}

/// Pause qui pose le secret manquant dès que la relève attend une boîte refusée, puis laisse quelques cycles se faire.
#[derive(Clone)]
struct RepairPause {
    secret: PathBuf,
    after: Arc<std::sync::atomic::AtomicUsize>,
}

impl Pause for RepairPause {
    async fn pause(&mut self, delay: Duration) -> bool {
        use std::sync::atomic::Ordering;
        if delay == limits::INGEST_MAX_BACKOFF && !self.secret.exists() {
            let _ = std::fs::write(&self.secret, "aaaa");
            let _ = std::fs::set_permissions(&self.secret, std::os::unix::fs::PermissionsExt::from_mode(0o400));
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        !self.secret.exists() || self.after.fetch_add(1, Ordering::Relaxed) < 50
    }
}

/// Audit du 22 déc. 2026 (08, T16) : parmi plusieurs boîtes, celle dont le secret est refusé est réessayée ; corrigé, ses
/// emails sont relevés sans redémarrer, et les autres boîtes n'ont pas été arrêtées.
#[tokio::test]
async fn ac_p1_t18_refused_mailbox_ingested_once_its_secret_is_fixed() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('other@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-late')",
    )
    .execute(&pool)
    .await?;
    let (dir, blobs) = blob_dir("late")?;
    let credentials = dir.with_extension("credentials");
    let _ = std::fs::remove_dir_all(&credentials);
    std::fs::create_dir_all(&credentials)?;
    std::fs::write(credentials.join("mailbox-support"), "aaaa")?;
    std::fs::set_permissions(credentials.join("mailbox-support"), std::os::unix::fs::PermissionsExt::from_mode(0o400))?;
    let opened = Mutex::new(Vec::new());
    let connect = |mailbox: &MailboxConfig, _| {
        opened.lock().map_err(|_| SourceError::Protocol)?.push(mailbox.login.clone());
        let mut source = MemorySource::new(UidValidity::new(7).ok_or(SourceError::Protocol)?);
        let raw = format!("Subject: a\r\n\r\n{}", mailbox.login).into_bytes();
        source.deliver(MailFolder::Inbox, raw).map_err(|_| SourceError::Protocol)?;
        Ok(source)
    };
    let pause = RepairPause { secret: credentials.join("mailbox-late"), after: Arc::default() };
    let missing = Default::default();
    let (capture, _guard) = capture::Capture::install();
    let ingestion = ingest_all(&pool, Some(blobs), Some(&credentials), connect, &missing, pause);
    let exit = tokio::time::timeout(Duration::from_secs(30), ingestion).await?;
    assert_eq!(exit, jobs::supervise::Exit::Stopped);
    let ingested: i64 =
        sqlx::query_scalar("SELECT count(DISTINCT mailbox_id) FROM inbound_emails").fetch_one(&pool).await?;
    assert_eq!(ingested, 2);
    let mut opened = opened.into_inner()?;
    opened.sort();
    assert_eq!(opened, ["other@example.org", "support@example.org"], "chaque boîte ouverte une seule fois");
    assert_eq!(capture.messages("secret ou source refusés : boîte non relevée, réessayée").len(), 1);
    Ok(())
}

/// Pause courte et sans fin, jusqu'à l'arrêt demandé.
#[derive(Clone)]
struct ShortPause(Arc<std::sync::atomic::AtomicBool>);

impl Pause for ShortPause {
    async fn pause(&mut self, _delay: Duration) -> bool {
        tokio::time::sleep(Duration::from_millis(10)).await;
        !self.0.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// P2-T38c : partie sans boîte, la relève prend celle qu'on ajoute, suit son nouveau serveur, puis l'arrêt de la boîte, sans
/// redémarrer ; une base muette ou un réglage inchangé ne la recommencent pas.
#[tokio::test]
async fn ac_p2_t38_reception_follows_the_screen() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (dir, blobs) = blob_dir("ecran")?;
    let credentials = dir.with_extension("credentials");
    let _ = std::fs::remove_dir_all(&credentials);
    std::fs::create_dir_all(&credentials)?;
    std::fs::write(credentials.join("mailbox-support"), "aaaa")?;
    std::fs::set_permissions(credentials.join("mailbox-support"), std::os::unix::fs::PermissionsExt::from_mode(0o400))?;
    let opened = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let task = {
        let (pool, opened, pause) = (pool.clone(), Arc::clone(&opened), ShortPause(Arc::clone(&stop)));
        tokio::spawn(async move {
            let connect = |mailbox: &MailboxConfig, _| {
                opened.lock().map_err(|_| SourceError::Protocol)?.push(mailbox.imap_host.clone());
                Ok(MemorySource::new(UidValidity::new(7).ok_or(SourceError::Protocol)?))
            };
            let missing = Default::default();
            let every = Duration::from_millis(30);
            ingest_reloading(&pool, Some(blobs), Some(&credentials), connect, &missing, pause, every).await
        })
    };
    let hosts = || opened.lock().map(|hosts| hosts.clone()).unwrap_or_default();
    let until = async |count: usize| {
        for _ in 0..500 {
            if hosts().len() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    mailbox(&pool).await?;
    until(1).await;
    // Un geste sans rapport avec la relève ne la recommence pas.
    sqlx::query("UPDATE mailboxes SET setup_version = setup_version + 1").execute(&pool).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(hosts().len(), 1);
    sqlx::query("UPDATE mailboxes SET imap_host = 'nouveau.example.org'").execute(&pool).await?;
    until(2).await;
    assert_eq!(hosts().get(1).map(String::as_str), Some("nouveau.example.org"));
    sqlx::query("UPDATE mailboxes SET enabled = false").execute(&pool).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    sqlx::query("UPDATE mailboxes SET enabled = true").execute(&pool).await?;
    until(3).await;
    assert_eq!(hosts().len(), 3, "arrêtée puis remise en service");
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(tokio::time::timeout(Duration::from_secs(10), task).await??, jobs::supervise::Exit::Stopped);
    Ok(())
}

/// Base injoignable au démarrage : la relève attend (délai croissant borné) au lieu de partir sans vérifier les boîtes.
#[tokio::test]
async fn ac_p1_t1_ingest_waits_for_database() -> TestResult {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(500))
        .connect_lazy("postgres://nobody@127.0.0.1:1/absent")?;
    let delays = Arc::new(Mutex::new(Vec::new()));
    let connect = |_: &MailboxConfig, _| Err::<MemorySource, _>(SourceError::Unavailable);
    let exit =
        ingest_all(&pool, None::<FsBlobStore>, None, connect, &Default::default(), SharedPause(delays.clone())).await;
    assert_eq!(exit, jobs::supervise::Exit::Stopped);
    let seconds: Vec<u64> = delays.lock().map_err(|_| "verrou")?.iter().map(Duration::as_secs).collect();
    assert_eq!(seconds, [5, 10, 20]);
    Ok(())
}

/// Pause partagée entre clones : note les délais, demande l'arrêt à la troisième.
#[derive(Clone)]
struct SharedPause(Arc<Mutex<Vec<Duration>>>);

impl Pause for SharedPause {
    fn pause(&mut self, delay: Duration) -> impl Future<Output = bool> + Send {
        let count = self.0.lock().map(|mut delays| {
            delays.push(delay);
            delays.len()
        });
        ready(count.is_ok_and(|n| n < 3))
    }
}
