//! P1-T7c2 : contrôle des pièces jointes par l'antivirus. `clamd` est simulé derrière un vrai socket Unix, avec les réponses
//! relevées sur la version 1.5.5 ; le vrai est essayé par `testkit::image`. Fichiers synthétiques, base jetable.

mod support;

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use domain::ports::{BlobError, BlobStore, RawSha256};
use domain::{Timestamp, limits};
use jobs::antivirus::{AntivirusError, run, scan_batch};
use sqlx::PgPool;
use store::blobs::FsBlobStore;

type Error = Box<dyn std::error::Error>;
type TestResult = Result<(), Error>;

/// Réponse du faux `clamd` à un fichier ; rien : il se tait.
type Answer = fn(&[u8]) -> Option<Vec<u8>>;

/// 30 déc. 2026, deux jours après les signatures annoncées par le faux `clamd`.
const NOW: i64 = 1_798_600_000_000_000;
const DAY_US: i64 = 86_400_000_000;
const VERSION: &str = "ClamAV 1.5.5/28224/Mon Dec 28 06:25:39 2026";
const DEADLINE: Duration = Duration::from_millis(400);

fn now() -> Result<Timestamp, Error> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

struct Clamd {
    socket: PathBuf,
    /// Contenus reçus en entier, dans l'ordre.
    seen: Arc<Mutex<Vec<Vec<u8>>>>,
}

/// Lit un envoi `zINSTREAM` : morceaux précédés de leur taille, jusqu'à la taille nulle.
fn stream(conn: &mut UnixStream) -> std::io::Result<Vec<u8>> {
    let mut content = Vec::new();
    loop {
        let mut size = [0; 4];
        conn.read_exact(&mut size)?;
        let size = u32::from_be_bytes(size) as usize;
        if size == 0 {
            return Ok(content);
        }
        assert!(size <= limits::ANTIVIRUS_CHUNK_BYTES);
        let mut chunk = vec![0; size];
        conn.read_exact(&mut chunk)?;
        content.extend(chunk);
    }
}

/// `answer` : octets rendus pour un contenu ; `None` : la connexion reste ouverte, sans réponse.
fn clamd(name: &str, version: &'static str, answer: fn(&[u8]) -> Option<Vec<u8>>) -> Result<Clamd, Error> {
    let socket = std::env::temp_dir().join(format!("waqf-av-{name}-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket)?;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let kept = seen.clone();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { return };
            let mut command = Vec::new();
            let mut byte = [0];
            while conn.read_exact(&mut byte).is_ok() && byte != [0] {
                command.extend(byte);
            }
            let reply = match command.as_slice() {
                b"zVERSION" => Some(format!("{version}\0").into_bytes()),
                b"zINSTREAM" => {
                    let Ok(content) = stream(&mut conn) else { continue };
                    let reply = answer(&content);
                    if let Ok(mut seen) = kept.lock() {
                        seen.push(content);
                    }
                    reply
                }
                _ => Some(b"UNKNOWN COMMAND\0".to_vec()),
            };
            match reply {
                Some(reply) => {
                    // En deux fois : une réponse peut arriver par morceaux.
                    let (first, rest) = reply.split_at(reply.len() / 2);
                    let _ = conn.write_all(first);
                    std::thread::sleep(Duration::from_millis(20));
                    let _ = conn.write_all(rest);
                }
                None => held.push(conn),
            }
        }
    });
    Ok(Clamd { socket, seen })
}

/// Comme le vrai : un contenu qui porte la marque est refusé, tout autre est sain.
fn honest(content: &[u8]) -> Option<Vec<u8>> {
    let marked = content.windows(5).any(|w| w == b"VIRUS");
    Some(if marked { b"stream: Eicar-Test-Signature FOUND\0".to_vec() } else { b"stream: OK\0".to_vec() })
}

struct Fixture {
    pool: PgPool,
    blobs: FsBlobStore,
    message: String,
}

impl Fixture {
    async fn new(pool: PgPool, test: &str) -> Result<Self, Error> {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("antivirus").join(test);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        let message = message(&pool).await?;
        Ok(Self { pool, blobs: FsBlobStore::open(&dir)?, message })
    }

    /// Une pièce reçue, son contenu rangé.
    async fn file(&self, name: &str, content: &[u8]) -> Result<RawSha256, Error> {
        let sha = self.blobs.put(content)?;
        row(&self.pool, &self.message, name, sha, "pending").await?;
        Ok(sha)
    }

    async fn scan(&self, clamd: &Clamd) -> Result<usize, AntivirusError> {
        let now = now().map_err(|_| AntivirusError::Down)?;
        scan_batch(&self.pool, &self.blobs, &clamd.socket, now, DEADLINE, || false).await
    }

    /// Nom, avis et essais comptés, par ordre de nom.
    async fn said(&self) -> Result<Vec<(String, String, i16)>, Error> {
        let sql = "SELECT filename, antivirus::text, antivirus_attempts FROM attachments ORDER BY filename";
        Ok(sqlx::query_as(sql).fetch_all(&self.pool).await?)
    }
}

async fn message(pool: &PgPool) -> Result<String, Error> {
    Ok(sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id),
              v AS (INSERT INTO conversations (contact_id, channel, status, status_since)
                    SELECT c.id, 'email', 'open', now() FROM c RETURNING id, contact_id)
         INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
         SELECT v.id, 'inbound', v.contact_id, 'Bonjour' FROM v RETURNING id::text",
    )
    .fetch_one(pool)
    .await?)
}

async fn row(pool: &PgPool, message: &str, name: &str, sha: RawSha256, scan: &str) -> TestResult {
    sqlx::query(
        "INSERT INTO attachments (message_id, blob_sha256, filename, sniffed_mime, size_bytes, scan, expires_at)
         VALUES ($1::uuid, $2, $3, 'application/pdf', 10, $4::scan_status, 'epoch'::timestamptz + $5 * interval '1 microsecond')",
    )
    .bind(message)
    .bind(&sha.as_bytes()[..])
    .bind(name)
    .bind(scan)
    .bind(NOW + DAY_US)
    .execute(pool)
    .await?;
    Ok(())
}

fn line(name: &str, status: &str, attempts: i16) -> (String, String, i16) {
    (name.to_owned(), status.to_owned(), attempts)
}

/// Le contenu exact part, même plus gros qu'un morceau ; chacun reçoit son avis, une seule fois.
#[tokio::test]
async fn ac_p1_t7_antivirus_judges_each_file_once() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = Fixture::new(pool, "juge").await?;
    let big = vec![b'%'; limits::ANTIVIRUS_CHUNK_BYTES * 2 + 7];
    f.file("a.pdf", &big).await?;
    f.file("b.pdf", b"%PDF VIRUS").await?;
    let clamd = clamd("juge", VERSION, honest)?;
    assert_eq!(f.scan(&clamd).await?, 2);
    assert_eq!(f.said().await?, [line("a.pdf", "clean", 0), line("b.pdf", "infected", 0)]);
    assert_eq!(f.scan(&clamd).await?, 0, "plus rien à demander");
    let seen = clamd.seen.lock().map_err(|_| "verrou")?.clone();
    assert_eq!(seen, [big, b"%PDF VIRUS".to_vec()]);
    Ok(())
}

/// Format refusé, pièce expirée ou purgée : jamais envoyés. Les messages passent à tour de rôle.
#[tokio::test]
async fn ac_p1_t7_antivirus_skips_what_never_opens() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = Fixture::new(pool, "ignore").await?;
    let sha = f.file("1.pdf", b"%PDF 1").await?;
    f.file("2.pdf", b"%PDF 2").await?;
    let other = message(&f.pool).await?;
    row(&f.pool, &other, "3.pdf", f.blobs.put(b"%PDF 3")?, "pending").await?;
    row(&f.pool, &other, "refuse.exe", sha, "rejected").await?;
    for name in ["expire.pdf", "purge.pdf"] {
        row(&f.pool, &other, name, sha, "pending").await?;
    }
    sqlx::query("ALTER TABLE attachments DISABLE TRIGGER USER").execute(&f.pool).await?;
    let ended = "UPDATE attachments SET expires_at = 'epoch'::timestamptz + $1 * interval '1 microsecond' WHERE filename = 'expire.pdf'";
    sqlx::query(ended).bind(NOW).execute(&f.pool).await?;
    sqlx::query("UPDATE attachments SET purged_at = now() WHERE filename = 'purge.pdf'").execute(&f.pool).await?;
    let clamd = clamd("ignore", VERSION, honest)?;
    assert_eq!(f.scan(&clamd).await?, 3);
    let seen = clamd.seen.lock().map_err(|_| "verrou")?.clone();
    assert_eq!(seen, [b"%PDF 1".to_vec(), b"%PDF 3".to_vec(), b"%PDF 2".to_vec()]);
    let left: Vec<_> = f.said().await?.into_iter().filter(|(_, status, _)| status == "pending").map(|l| l.0).collect();
    assert_eq!(left, ["expire.pdf", "purge.pdf", "refuse.exe"]);
    Ok(())
}

/// F-MAIL-IN-8, AC du plan : antivirus arrêté, tout reste en attente, donc fermé, et aucun essai n'est compté.
#[tokio::test]
async fn ac_p1_t7_clamd_down_fails_closed() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = Fixture::new(pool, "arret").await?;
    f.file("a.pdf", b"%PDF").await?;
    let down = Clamd { socket: "/nonexistent/waqf-clamd.sock".into(), seen: Arc::default() };
    for _ in 0..4 {
        assert!(matches!(f.scan(&down).await, Err(AntivirusError::Down)));
    }
    assert_eq!(f.said().await?, [line("a.pdf", "pending", 0)]);
    Ok(())
}

/// Signatures absentes ou vieilles de plus de sept jours : plus aucun avis n'est demandé.
#[tokio::test]
async fn ac_p1_t7_outdated_signatures_fail_closed() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = Fixture::new(pool, "vieux").await?;
    f.file("a.pdf", b"%PDF").await?;
    for (name, version) in
        [("vieux", "ClamAV 1.5.5/28200/Mon Dec 21 06:25:39 2026"), ("vide", "ClamAV 1.5.5"), ("autre", "\u{feff}")]
    {
        let clamd = clamd(name, version, honest)?;
        assert!(matches!(f.scan(&clamd).await, Err(AntivirusError::Outdated)), "{version}");
        assert!(clamd.seen.lock().map_err(|_| "verrou")?.is_empty());
    }
    assert_eq!(f.said().await?, [line("a.pdf", "pending", 0)]);
    Ok(())
}

/// Une erreur de `clamd` sur un fichier est comptée et laisse passer les autres ; au troisième essai, elle est définitive.
#[tokio::test]
async fn ac_p1_t7_antivirus_error_is_never_clean() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = Fixture::new(pool, "erreur").await?;
    f.file("a.pdf", b"%PDF casse").await?;
    f.file("b.pdf", b"%PDF sain").await?;
    f.file("c.pdf", b"%PDF bavard").await?;
    let clamd = clamd("erreur", VERSION, |content| {
        if content.ends_with(b"casse") {
            Some(b"INSTREAM: Can't write to temporary file. ERROR\0".to_vec())
        } else if content.ends_with(b"bavard") {
            // La plus longue réponse encore lue : inconnue, elle ne compte que contre ce fichier.
            Some([vec![b'x'; limits::ANTIVIRUS_REPLY_MAX_BYTES], b"\0".to_vec()].concat())
        } else {
            honest(content)
        }
    })?;
    assert_eq!(f.scan(&clamd).await?, 1);
    assert_eq!(f.said().await?, [line("a.pdf", "pending", 1), line("b.pdf", "clean", 0), line("c.pdf", "pending", 1)]);
    assert_eq!((f.scan(&clamd).await?, f.scan(&clamd).await?), (0, 0));
    assert_eq!(f.said().await?, [line("a.pdf", "error", 3), line("b.pdf", "clean", 0), line("c.pdf", "error", 3)]);
    Ok(())
}

/// Muet, coupé, trop long ou illisible : le passage s'arrête et un seul fichier est compté, jamais dit sain.
#[tokio::test]
async fn ac_p1_t7_silent_antivirus_condemns_one_file_at_most() -> TestResult {
    let answers: [(&str, Answer); 4] = [
        ("muet", |_| None),
        ("coupe", |_| Some(b"stream: OK".to_vec())),
        ("long", |_| Some([vec![b'x'; limits::ANTIVIRUS_REPLY_MAX_BYTES + 1024], b"\0".to_vec()].concat())),
        ("octets", |_| Some(b"stream: \xff\xff FOUND\0".to_vec())),
    ];
    for (name, answer) in answers {
        let (pool, _db) = testkit::db::fresh().await?;
        let f = Fixture::new(pool, name).await?;
        f.file("a.pdf", b"%PDF 1").await?;
        f.file("b.pdf", b"%PDF 2").await?;
        let clamd = clamd(name, VERSION, answer)?;
        assert!(matches!(f.scan(&clamd).await, Err(AntivirusError::Silent)), "{name}");
        assert_eq!(f.said().await?, [line("a.pdf", "pending", 1), line("b.pdf", "pending", 0)], "{name}");
    }
    Ok(())
}

/// Un service qui lit goutte à goutte ne retient pas la tâche plus longtemps que l'attente prévue.
#[tokio::test]
async fn ac_p1_t7_antivirus_that_drips_is_cut() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = Fixture::new(pool, "goutte").await?;
    f.file("a.pdf", &vec![b'%'; 8 * limits::MIB]).await?;
    let socket = std::env::temp_dir().join(format!("waqf-av-goutte-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket)?;
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { return };
            let mut command = [0; 9];
            if conn.read_exact(&mut command).is_ok() && &command == b"zVERSION\0" {
                let _ = conn.write_all(format!("{VERSION}\0").as_bytes());
                continue;
            }
            let mut drop = vec![0; limits::ANTIVIRUS_CHUNK_BYTES];
            while conn.read(&mut drop).is_ok_and(|read| read > 0) {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    });
    let start = std::time::Instant::now();
    let clamd = Clamd { socket, seen: Arc::default() };
    assert!(matches!(f.scan(&clamd).await, Err(AntivirusError::Silent)));
    assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
    assert_eq!(f.said().await?, [line("a.pdf", "pending", 1)]);
    Ok(())
}

/// Contenu pas encore rangé : essai compté, les autres passent. Stockage en panne : rien n'est compté.
#[tokio::test]
async fn ac_p1_t7_antivirus_missing_content_does_not_hold_the_queue() -> TestResult {
    #[derive(Clone)]
    struct Broken;
    impl BlobStore for Broken {
        fn put(&self, _: &[u8]) -> Result<RawSha256, BlobError> {
            Err(BlobError::Unavailable)
        }
        fn get(&self, _: RawSha256) -> Result<Option<Vec<u8>>, BlobError> {
            Err(BlobError::Unavailable)
        }
        fn delete(&self, _: RawSha256) -> Result<(), BlobError> {
            Err(BlobError::Unavailable)
        }
    }
    let (pool, _db) = testkit::db::fresh().await?;
    let f = Fixture::new(pool, "absent").await?;
    row(&f.pool, &f.message, "a.pdf", RawSha256::from_bytes([5; 32]), "pending").await?;
    f.file("b.pdf", b"%PDF").await?;
    let clamd = clamd("absent", VERSION, honest)?;
    let broken = scan_batch(&f.pool, &Broken, &clamd.socket, now()?, DEADLINE, || false).await;
    assert!(matches!(broken, Err(AntivirusError::Blob(BlobError::Unavailable))));
    assert_eq!(f.said().await?, [line("a.pdf", "pending", 0), line("b.pdf", "pending", 0)]);
    assert_eq!(f.scan(&clamd).await?, 1);
    assert_eq!(f.said().await?, [line("a.pdf", "pending", 1), line("b.pdf", "clean", 0)]);
    Ok(())
}

/// L'arrêt demandé ne commence pas d'autre analyse.
#[tokio::test]
async fn ac_p1_t7_antivirus_stops_between_two_files() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = Fixture::new(pool, "stop").await?;
    f.file("a.pdf", b"%PDF 1").await?;
    f.file("b.pdf", b"%PDF 2").await?;
    let clamd = clamd("stop", VERSION, honest)?;
    let asked = std::cell::Cell::new(0);
    let stop = || asked.replace(asked.get() + 1) >= 1;
    assert_eq!(scan_batch(&f.pool, &f.blobs, &clamd.socket, now()?, DEADLINE, stop).await?, 1);
    Ok(())
}

struct StopAfter(usize, Vec<Duration>);

impl jobs::reception::Pause for StopAfter {
    async fn pause(&mut self, delay: Duration) -> bool {
        self.1.push(delay);
        self.1.len() < self.0
    }
}

/// Un lot plein est suivi d'un autre sans pause ; chaque passage écrit sa ligne, une panne aussi.
#[tokio::test]
async fn ac_p1_t7_antivirus_pass_writes_its_line() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = Fixture::new(pool, "ligne").await?;
    for n in 0..limits::ANTIVIRUS_BATCH_MAX {
        f.file(&format!("{n:02}.pdf"), format!("%PDF {n}").as_bytes()).await?;
    }
    f.file("z.pdf", b"%PDF VIRUS").await?;
    let clamd = clamd("ligne", VERSION, honest)?;
    let clock = testkit::FakeClock::new(now()?);
    let (capture, _guard) = support::Capture::install();
    let mut pause = StopAfter(2, Vec::new());
    run(&f.pool, &f.blobs, &clamd.socket, &clock, &mut pause).await;
    assert_eq!(pause.1, [Duration::ZERO, limits::ANTIVIRUS_JOB_INTERVAL]);
    f.file("zz.pdf", b"%PDF tard").await?;
    let mut pause = StopAfter(1, Vec::new());
    run(&f.pool, &f.blobs, Path::new("/nonexistent/waqf-clamd.sock"), &clock, &mut pause).await;
    assert_eq!(pause.1, [limits::ANTIVIRUS_JOB_INTERVAL]);
    let ok = |items| support::pass_line("INFO", "ok", items, "antivirus");
    assert_eq!(capture.passes(), [ok(20), ok(1), support::pass_line("WARN", "failed", 0, "antivirus")]);
    Ok(())
}

/// Un refus se voit dans le journal, sans nom ni contenu ; un fichier sain n'écrit rien.
#[tokio::test]
async fn ac_p1_t7_antivirus_refusal_is_logged() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = Fixture::new(pool, "refus").await?;
    f.file("a.pdf", b"%PDF").await?;
    f.file("b.pdf", b"%PDF VIRUS").await?;
    f.file("c.pdf", b"%PDF encore").await?;
    let clamd = clamd("refus", VERSION, honest)?;
    let (capture, _guard) = support::Capture::install();
    assert_eq!(f.scan(&clamd).await?, 3);
    assert_eq!(capture.messages("pièce jointe refusée par l'antivirus").len(), 1);
    Ok(())
}
