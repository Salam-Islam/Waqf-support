//! P1-T7a (partie 2) : rangement des pièces jointes à la réception et purge 90 jours après. Emails et fichiers
//! synthétiques, vrai stockage disque, base jetable.

mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use domain::ids::MailboxId;
use domain::mailbox::{MailFolder, UidValidity};
use domain::ports::{BlobError, BlobStore, RawSha256};
use domain::service_settings::Lasting;
use domain::timestamp::Timestamp;
use domain::{ConversationPrefix, limits};
use jobs::attachments::{purge_batch, purge_reply_files};
use jobs::processing::{Settings, process_batch};
use jobs::reception::ingest_once;
use jobs::render::render_batch;
use mail::MemorySource;
use sqlx::PgPool;
use store::blobs::FsBlobStore;
use store::mailboxes::MailboxConfig;

type Error = Box<dyn std::error::Error>;
type TestResult = Result<(), Error>;

const DAY: Duration = Duration::from_hours(24);
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR-synthetic";
const PDF: &[u8] = b"%PDF-1.4\n% synthetic test file\n";
const EXE: &[u8] = b"MZ\x90\x00synthetic-program";
const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUi1zeW50aGV0aWM=";
const PDF_B64: &str = "JVBERi0xLjQKJSBzeW50aGV0aWMgdGVzdCBmaWxlCg==";
const EXE_B64: &str = "TVqQAHN5bnRoZXRpYy1wcm9ncmFt";

fn now() -> Result<Timestamp, Error> {
    let micros = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_micros();
    Ok(Timestamp::from_unix_micros(i64::try_from(micros)?)?)
}

struct Fixture {
    pool: PgPool,
    id: MailboxId,
    config: MailboxConfig,
    source: MemorySource,
    blobs: FsBlobStore,
}

impl Fixture {
    async fn new(pool: PgPool, test: &str) -> Result<Self, Error> {
        let id: String = sqlx::query_scalar(
            "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
             VALUES ('support@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-support') RETURNING id::text",
        )
        .fetch_one(&pool)
        .await?;
        let id = MailboxId::parse(&id)?;
        let config = MailboxConfig {
            id,
            secret_ref: domain::mailbox::SecretName::parse("mailbox-support")?,
            send_secret: None,
            junk_folder: None,
            sent_folder: None,
            imap_host: "imap".into(),
            imap_port: 993,
            login: "support@example.org".into(),
            authserv_id: None,
            reply_domain: "example.org".into(),
            plus_addressing: false,
        };
        let dir: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR")).join("attachments").join(test);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        let blobs = FsBlobStore::open(&dir)?;
        let source = MemorySource::new(UidValidity::new(7).ok_or("UIDVALIDITY nulle")?);
        Ok(Self { pool, id, config, source, blobs })
    }

    async fn receive(&mut self, raw: String) -> Result<(), Error> {
        self.source.deliver(MailFolder::Inbox, raw.into_bytes())?;
        ingest_once(&mut self.source, &self.blobs, &self.pool, self.id, MailFolder::Inbox).await?;
        let prefix = ConversationPrefix::parse("WS")?;
        let settings = Settings {
            prefix: &prefix,
            keys: None,
            acks: store::ack::AutoAcks::Off,
            flood: &jobs::ack::FloodAlert::default(),
        };
        process_batch(&self.pool, &self.blobs, std::slice::from_ref(&self.config), settings, now()?, || false).await?;
        Ok(())
    }

    async fn purge(&self, after: Duration) -> Result<usize, Error> {
        Ok(purge_batch(&self.pool, &self.blobs, now()?.checked_add(after)?).await?)
    }

    fn present(&self, content: &[u8]) -> Result<bool, Error> {
        use sha2::{Digest, Sha256};
        Ok(self.blobs.get(RawSha256::from_bytes(Sha256::digest(content).into()))?.is_some())
    }
}

fn with_files(id: &str, files: &[(&str, &str, &str)]) -> String {
    let mut raw = format!(
        "From: Nadia <nadia@example.net>\r\nTo: support@example.org\r\nSubject: Photo de l'écran\r\nMessage-ID: <{id}>\r\n\
         Date: Fri, 04 Dec 2026 10:00:00 +0000\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
         --b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nVoici.\r\n"
    );
    for (name, mime, b64) in files {
        raw.push_str(&format!(
            "--b\r\nContent-Type: {mime}; name=\"{name}\"\r\nContent-Disposition: attachment; filename=\"{name}\"\r\n\
             Content-Transfer-Encoding: base64\r\n\r\n{b64}\r\n"
        ));
    }
    raw.push_str("--b--\r\n");
    raw
}

type Row = (String, String, i64, String, bool);

async fn rows(pool: &PgPool) -> Result<Vec<Row>, Error> {
    Ok(sqlx::query_as(
        "SELECT filename, sniffed_mime, size_bytes, scan::text, purged_at IS NOT NULL FROM attachments ORDER BY filename",
    )
    .fetch_all(pool)
    .await?)
}

/// Chaque fichier est rangé (contenu relisible par son empreinte), typé par son contenu et non par le type annoncé ;
/// un format hors liste est marqué refusé ; la date de purge est la réception plus 90 jours.
#[tokio::test]
async fn ac_p1_t7_files_stored_typed_and_dated() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "stored").await?;
    f.receive(with_files(
        "a@example.net",
        &[
            ("ecran.png", "image/jpeg", PNG_B64),
            ("recu.pdf", "application/pdf", PDF_B64),
            ("x.pdf", "application/pdf", EXE_B64),
        ],
    ))
    .await?;
    let png_len = i64::try_from(PNG.len())?;
    assert_eq!(
        rows(&f.pool).await?,
        vec![
            ("ecran.png".into(), "image/png".into(), png_len, "pending".into(), false),
            ("recu.pdf".into(), "application/pdf".into(), i64::try_from(PDF.len())?, "pending".into(), false),
            ("x.pdf".into(), "application/octet-stream".into(), i64::try_from(EXE.len())?, "rejected".into(), false),
        ]
    );
    assert!(f.present(PNG)? && f.present(PDF)? && f.present(EXE)?);
    let days: i64 = sqlx::query_scalar(
        "SELECT min(round(extract(epoch FROM a.expires_at - e.received_at) / 86400)::bigint)
         FROM attachments a JOIN email_meta e ON e.message_id_pk = a.message_id",
    )
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(days, 90);
    Ok(())
}

/// Un doublon d'email (même identifiant de message) ne range aucune pièce de plus.
#[tokio::test]
async fn ac_p1_t7_duplicate_email_adds_no_file() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "duplicate").await?;
    f.receive(with_files("d@example.net", &[("ecran.png", "image/png", PNG_B64)])).await?;
    f.receive(with_files("d@example.net", &[("ecran.png", "image/png", PNG_B64)])).await?;
    assert_eq!(rows(&f.pool).await?.len(), 1);
    Ok(())
}

/// Avant 90 jours rien n'est purgé ; après, le fichier disparaît du disque, la ligne garde nom et taille, le message
/// et sa copie brute restent.
#[tokio::test]
async fn ac_p1_t7_purge_after_90_days_keeps_message_and_raw() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "purge").await?;
    f.receive(with_files("p@example.net", &[("ecran.png", "image/png", PNG_B64)])).await?;
    assert_eq!(f.purge(89 * DAY).await?, 0);
    assert!(f.present(PNG)?);
    assert_eq!(f.purge(91 * DAY).await?, 1);
    assert!(!f.present(PNG)?);
    assert_eq!(f.purge(92 * DAY).await?, 0, "déjà purgé : rien à refaire");
    let row = &rows(&f.pool).await?[0];
    assert_eq!((row.0.as_str(), row.2, row.4), ("ecran.png", i64::try_from(PNG.len())?, true));
    let raw: Option<Vec<u8>> = sqlx::query_scalar("SELECT raw_blob_sha256 FROM messages").fetch_one(&f.pool).await?;
    let raw = RawSha256::from_bytes(raw.ok_or("brut absent")?.try_into().map_err(|_| "empreinte")?);
    assert!(f.blobs.get(raw)?.is_some(), "la copie brute n'est jamais purgée");
    Ok(())
}

/// Le même fichier reçu dans deux messages : le contenu reste tant que l'un des deux n'a pas expiré.
#[tokio::test]
async fn ac_p1_t7_shared_file_kept_until_last_expiry() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "shared").await?;
    f.receive(with_files("s1@example.net", &[("a.png", "image/png", PNG_B64)])).await?;
    f.receive(with_files("s2@example.net", &[("b.png", "image/png", PNG_B64)])).await?;
    sqlx::query("UPDATE attachments SET expires_at = expires_at + interval '60 days' WHERE filename = 'b.png'")
        .execute(&f.pool)
        .await?;
    assert_eq!(f.purge(91 * DAY).await?, 1);
    assert!(f.present(PNG)?, "b.png n'a pas expiré");
    assert_eq!(f.purge(151 * DAY).await?, 1);
    assert!(!f.present(PNG)?);
    Ok(())
}

/// P2-T40b : la durée réglée vaut pour les pièces déjà là comme pour les suivantes ; « jamais » les garde toutes ; une pièce déjà
/// supprimée ne revient pas, et l'application n'écrit toujours pas l'échéance elle-même.
#[tokio::test]
async fn ac_p2_t40_received_files_follow_the_setting() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "kept").await?;
    let set = async |pool: &PgPool, days: i32| -> TestResult {
        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL ROLE app_rw").execute(&mut *tx).await?;
        sqlx::query("UPDATE service_settings SET received_file_days = $1").bind(days).execute(&mut *tx).await?;
        Ok(tx.commit().await?)
    };
    let kept = |days| -> Result<_, Error> { Ok(Lasting::from_values([0, 0, 0, days, 1, 1, 30, 30, 0, 0])?.kept()) };
    let due = async |f: &Fixture, days, after| -> Result<i64, Error> {
        let [files, ..] = store::retention::due_kept(&f.pool, kept(days)?, now()?.checked_add(after)?).await?;
        Ok(files)
    };
    f.receive(with_files("k1@example.net", &[("a.png", "image/png", PNG_B64)])).await?;
    assert_eq!((due(&f, 30, 29 * DAY).await?, due(&f, 30, 31 * DAY).await?), (0, 1), "annoncé avant d'enregistrer");
    assert_eq!(due(&f, 0, 4_000 * DAY).await?, 0);
    set(&f.pool, 0).await?;
    f.receive(with_files("k2@example.net", &[("b.png", "image/png", PNG_B64)])).await?;
    assert_eq!(f.purge(4_000 * DAY).await?, 0, "jamais");
    set(&f.pool, 30).await?;
    assert_eq!((f.purge(29 * DAY).await?, f.purge(31 * DAY).await?), (0, 2));
    assert_eq!(due(&f, 30, 31 * DAY).await?, 0, "déjà supprimées");
    let ends =
        "SELECT count(*) FROM attachments WHERE purged_at IS NOT NULL AND expires_at < now() + interval '31 days'";
    let mut app = f.pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *app).await?;
    let same = sqlx::query("UPDATE attachments SET expires_at = expires_at WHERE purged_at IS NOT NULL");
    assert!(same.execute(&mut *app).await.is_err(), "une pièce supprimée ne bouge plus");
    sqlx::query("RESET ROLE").execute(&mut *app).await?;
    drop(app);
    set(&f.pool, 365).await?;
    assert_eq!(sqlx::query_scalar::<_, i64>(ends).fetch_one(&f.pool).await?, 2);
    f.receive(with_files("k3@example.net", &[("c.png", "image/png", PNG_B64)])).await?;
    let mut app = f.pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *app).await?;
    for (value, admitted) in [("expires_at", true), ("expires_at + interval '1 second'", false), ("'-infinity'", false)]
    {
        let sql = format!("UPDATE attachments SET expires_at = {value} WHERE purged_at IS NULL");
        assert_eq!(sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&mut *app).await.is_ok(), admitted, "{value}");
    }
    sqlx::query("RESET ROLE").execute(&mut *app).await?;
    drop(app);
    assert_eq!((f.purge(364 * DAY).await?, f.purge(366 * DAY).await?), (0, 1));
    Ok(())
}

/// Un fichier dont le contenu est celui d'une copie brute ne la supprime jamais.
#[tokio::test]
async fn ac_p1_t7_purge_never_removes_a_raw_copy() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "rawguard").await?;
    f.receive(with_files("r@example.net", &[("ecran.png", "image/png", PNG_B64)])).await?;
    sqlx::query("UPDATE attachments SET blob_sha256 = (SELECT raw_blob_sha256 FROM messages LIMIT 1)")
        .execute(&f.pool)
        .await?;
    assert_eq!(f.purge(91 * DAY).await?, 1);
    let raw: Vec<u8> = sqlx::query_scalar("SELECT raw_blob_sha256 FROM messages").fetch_one(&f.pool).await?;
    assert!(f.blobs.get(RawSha256::from_bytes(raw.try_into().map_err(|_| "empreinte")?))?.is_some());
    Ok(())
}

/// Droits SQL : l'application range et marque la purge, sans rien modifier d'autre ni supprimer ; l'ancre en lecture
/// ne voit pas les noms de fichier.
#[tokio::test]
async fn ac_p1_t7_attachment_rights() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "rights").await?;
    f.receive(with_files("g@example.net", &[("ecran.png", "image/png", PNG_B64)])).await?;
    let mut conn = f.pool.acquire().await?;
    for (role, sql, denied) in [
        ("app_rw", "UPDATE attachments SET purged_at = now()", false),
        ("app_rw", "UPDATE attachments SET filename = 'autre'", true),
        ("app_rw", "UPDATE attachments SET expires_at = now()", true),
        ("app_rw", "INSERT INTO attachments (message_id, blob_sha256, filename, sniffed_mime, size_bytes, expires_at, purged_at)
                    SELECT message_id, blob_sha256, 'x', 'image/png', 1, now(), now() FROM attachments", true),
        ("app_rw", "DELETE FROM attachments", true),
        ("app_ro", "SELECT filename FROM attachments", true),
    ] {
        let state = sqlx::query("SELECT set_config('role', $1, false)").bind(role).execute(&mut *conn).await;
        state?;
        let result = sqlx::query(sql).execute(&mut *conn).await;
        sqlx::query("RESET ROLE").execute(&mut *conn).await?;
        assert_eq!(result.is_err(), denied, "{role} : {sql}");
    }
    Ok(())
}

/// Un doublon d'email (même identifiant) dont la pièce diffère ne laisse aucun contenu orphelin sur le disque.
#[tokio::test]
async fn ac_p1_t7_duplicate_email_leaves_no_orphan_content() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "orphan").await?;
    f.receive(with_files("o@example.net", &[("ecran.png", "image/png", PNG_B64)])).await?;
    f.receive(with_files("o@example.net", &[("recu.pdf", "application/pdf", PDF_B64)])).await?;
    assert!(f.present(PNG)? && !f.present(PDF)?);
    Ok(())
}

// ---- P1-T7b2b : copie reconstruite (appel du service `render`, migration 0023, purge de la copie) ----

const COPY: &[u8] = b"\x89PNG\r\n\x1a\nsynthetic-rendered-copy";

fn exchange_dir(test: &str) -> Result<PathBuf, Error> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("render-exchange").join(test);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Le service `render`, simulé : répond à chaque requête par ce que fait `answer(id, dossier)`.
fn responder(dir: &Path, answer: fn(&str, &Path), requests: usize) -> std::thread::JoinHandle<()> {
    let dir = dir.to_path_buf();
    std::thread::spawn(move || {
        let mut left = requests;
        for _ in 0..200 {
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if let Some(id) = name.strip_suffix(".req") {
                        let _ = std::fs::remove_file(entry.path());
                        answer(id, &dir);
                        left -= 1;
                        if left == 0 {
                            return;
                        }
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    })
}

type Answerer = fn(&str, &Path);

/// Dépose une réponse comme le vrai service (`render::exchange::answer`) : écrite sous un nom ignoré, puis renommée.
/// Écrite sous son nom définitif, elle serait parfois lue vide par `app`, donc refusée pour de bon.
fn deposit(dir: &Path, name: &str, content: &[u8]) {
    let temporary = dir.join(format!("{name}.tmp"));
    let _ = std::fs::write(&temporary, content).and_then(|()| std::fs::rename(&temporary, dir.join(name)));
}

fn answer_copy(id: &str, dir: &Path) {
    deposit(dir, &format!("{id}.png"), COPY);
}

const THUMBNAIL: &[u8] = b"\xFF\xD8\xFF\xE0-synthetic-thumbnail";

/// Comme le vrai service : la vignette d'abord, la copie ensuite.
fn answer_both(id: &str, dir: &Path) {
    deposit(dir, &format!("{id}.thumb"), THUMBNAIL);
    answer_copy(id, dir);
}

fn answer_thumbnail_not_a_jpeg(id: &str, dir: &Path) {
    deposit(dir, &format!("{id}.thumb"), b"<html>pas une image</html>");
    answer_copy(id, dir);
}

fn answer_thumbnail_too_big(id: &str, dir: &Path) {
    let mut content = THUMBNAIL.to_vec();
    content.resize(limits::RENDER_THUMBNAIL_MAX_BYTES + 1, 0);
    deposit(dir, &format!("{id}.thumb"), &content);
    answer_copy(id, dir);
}

fn answer_thumbnail_symlink(id: &str, dir: &Path) {
    let target = dir.join("secret.txt");
    let _ = std::fs::write(&target, THUMBNAIL);
    let _ = std::os::unix::fs::symlink(&target, dir.join(format!("{id}.thumb")));
    answer_copy(id, dir);
}

/// Une vignette sans copie : la réponse reste un refus.
fn answer_thumbnail_then_corrupt(id: &str, dir: &Path) {
    deposit(dir, &format!("{id}.thumb"), THUMBNAIL);
    answer_corrupt(id, dir);
}

async fn thumbnail(pool: &PgPool, name: &str) -> Result<Option<Vec<u8>>, Error> {
    Ok(sqlx::query_scalar("SELECT thumbnail FROM attachments WHERE filename = $1").bind(name).fetch_one(pool).await?)
}

fn answer_corrupt(id: &str, dir: &Path) {
    deposit(dir, &format!("{id}.err"), b"corrupt");
}

fn answer_not_a_png(id: &str, dir: &Path) {
    deposit(dir, &format!("{id}.png"), b"<html>pas une image</html>");
}

fn answer_fifo(id: &str, dir: &Path) {
    let _ = std::process::Command::new("mkfifo").arg(dir.join(format!("{id}.png"))).status();
}

fn answer_directory(id: &str, dir: &Path) {
    let _ = std::fs::create_dir(dir.join(format!("{id}.png")));
}

fn answer_huge(id: &str, dir: &Path) {
    if let Ok(file) = std::fs::File::create(dir.join(format!("{id}.png"))) {
        let _ = std::io::Write::write_all(&mut &file, b"\x89PNG\r\n\x1a\n");
        let _ = file.set_len(domain::limits::RENDER_ANSWER_MAX_BYTES as u64 + 1);
    }
}

fn answer_symlink(id: &str, dir: &Path) {
    let target = dir.join("secret.txt");
    let _ = std::fs::write(&target, b"\x89PNG\r\n\x1a\nSECRET-OUTSIDE-THE-EXCHANGE");
    let _ = std::os::unix::fs::symlink(&target, dir.join(format!("{id}.png")));
}

async fn scan_and_copy(pool: &PgPool, name: &str) -> Result<(String, Option<Vec<u8>>), Error> {
    Ok(sqlx::query_as("SELECT scan::text, rendered_sha256 FROM attachments WHERE filename = $1")
        .bind(name)
        .fetch_one(pool)
        .await?)
}

#[tokio::test]
async fn ac_p1_t7_render_job_stores_copy_and_marks_clean() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "render-ok").await?;
    f.receive(with_files("r1@example.net", &[("ecran.png", "image/png", PNG_B64)])).await?;
    let dir = exchange_dir("ok")?;
    let service = responder(&dir, answer_copy, 1);
    assert_eq!(
        render_batch(&f.pool, &f.blobs, &dir, now()?, Duration::from_secs(5), &mut Vec::new(), || false).await?,
        1
    );
    service.join().map_err(|_| "responder")?;
    let (scan, copy) = scan_and_copy(&f.pool, "ecran.png").await?;
    assert_eq!(scan, "clean");
    assert!(copy.is_some() && f.present(COPY)?, "copie rangée et rattachée");
    assert!(f.present(PNG)?, "l'original reste rangé");
    let left: Vec<_> = std::fs::read_dir(&dir)?.flatten().map(|e| e.file_name()).collect();
    assert!(left.is_empty(), "réponse et requête supprimées : {left:?}");
    assert_eq!(
        render_batch(&f.pool, &f.blobs, &dir, now()?, Duration::from_secs(1), &mut Vec::new(), || false).await?,
        0,
        "rien à refaire"
    );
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

/// P2-T19 : le passage qui purge un fichier expiré écrit sa ligne ; un lot non plein est suivi de la pause normale.
#[tokio::test]
async fn ac_p2_t19_purge_pass_writes_its_line() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "purge-ligne").await?;
    f.receive(with_files("p9@example.net", &[("ecran.png", "image/png", PNG_B64)])).await?;
    let clock = testkit::FakeClock::new(now()?.checked_add(91 * DAY)?);
    let (capture, _guard) = support::Capture::install();
    let mut pause = StopAtFirst(Vec::new());
    jobs::attachments::run(&f.pool, &f.blobs, &clock, &mut pause).await;
    assert_eq!(capture.passes(), [support::pass_line("INFO", "ok", 1, "purge_pieces_jointes")]);
    assert_eq!(pause.0, [domain::limits::ATTACHMENT_PURGE_INTERVAL]);
    assert!(!f.present(PNG)?);
    Ok(())
}

/// P4-T1e : la purge des images du centre d'aide échoue (table absente) ; les pièces jointes purgées restent comptées, et
/// un lot plein est suivi d'un autre sans pause.
#[tokio::test]
async fn ac_p4_t1e_failed_image_purge_keeps_the_attachment_pass() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "purge-images").await?;
    let batch = usize::from(domain::limits::ATTACHMENT_PURGE_BATCH_MAX);
    f.receive(with_files("p10@example.net", &vec![("ecran.png", "image/png", PNG_B64); batch])).await?;
    sqlx::query("ALTER TABLE article_images RENAME TO article_images_absent").execute(&f.pool).await?;
    let clock = testkit::FakeClock::new(now()?.checked_add(91 * DAY)?);
    let (capture, _guard) = support::Capture::install();
    let mut pause = StopAtFirst(Vec::new());
    jobs::attachments::run(&f.pool, &f.blobs, &clock, &mut pause).await;
    assert_eq!(capture.passes(), [support::pass_line("INFO", "ok", 100, "purge_pieces_jointes")]);
    assert_eq!(pause.0, [Duration::ZERO]);
    Ok(())
}

/// P2-T19 : le passage qui reconstruit une image écrit sa ligne ; un lot non plein est suivi de la pause normale.
#[tokio::test]
async fn ac_p2_t19_render_pass_writes_its_line() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "render-ligne").await?;
    f.receive(with_files("r9@example.net", &[("ecran.png", "image/png", PNG_B64)])).await?;
    let dir = exchange_dir("ligne")?;
    let service = responder(&dir, answer_copy, 1);
    let clock = testkit::FakeClock::new(now()?);
    let (capture, _guard) = support::Capture::install();
    let mut pause = StopAtFirst(Vec::new());
    jobs::render::run(&f.pool, &f.blobs, &dir, &clock, &mut pause).await;
    service.join().map_err(|_| "responder")?;
    assert_eq!(capture.passes(), [support::pass_line("INFO", "ok", 1, "copie_images")]);
    assert_eq!(pause.0, [domain::limits::RENDER_JOB_INTERVAL]);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t7_render_job_unreadable_image_marked_error() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "render-corrupt").await?;
    f.receive(with_files("r2@example.net", &[("ecran.png", "image/png", PNG_B64)])).await?;
    let dir = exchange_dir("corrupt")?;
    let service = responder(&dir, answer_corrupt, 1);
    assert_eq!(
        render_batch(&f.pool, &f.blobs, &dir, now()?, Duration::from_secs(5), &mut Vec::new(), || false).await?,
        1
    );
    service.join().map_err(|_| "responder")?;
    assert_eq!(scan_and_copy(&f.pool, "ecran.png").await?, ("error".into(), None));
    Ok(())
}

/// Le service a pris la requête sans jamais y répondre : l'image est en cause. Elle est retentée ; après trois essais,
/// `error` (une image qui échoue toujours ne bloque pas la file).
#[tokio::test]
async fn ac_p1_t7_render_job_silent_service_retried_then_fails_closed() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "render-silent").await?;
    f.receive(with_files("r3@example.net", &[("ecran.png", "image/png", PNG_B64)])).await?;
    let dir = exchange_dir("silent")?;
    for attempt in 1..=3 {
        let service = responder(&dir, |_, _| {}, 1);
        assert_eq!(
            render_batch(&f.pool, &f.blobs, &dir, now()?, Duration::from_millis(500), &mut Vec::new(), || false)
                .await?,
            1
        );
        service.join().map_err(|_| "responder")?;
        assert_eq!(std::fs::read_dir(&dir)?.count(), 0);
        let expected = if attempt < 3 { "pending" } else { "error" };
        assert_eq!(scan_and_copy(&f.pool, "ecran.png").await?, (expected.into(), None), "essai {attempt}");
    }
    assert_eq!(
        render_batch(&f.pool, &f.blobs, &dir, now()?, Duration::from_millis(100), &mut Vec::new(), || false).await?,
        0
    );
    Ok(())
}

/// (statut, essais comptés) de chaque pièce, par nom de fichier.
async fn attempts(pool: &PgPool) -> Result<Vec<(String, i16)>, Error> {
    Ok(sqlx::query_as("SELECT scan::text, render_attempts FROM attachments ORDER BY filename").fetch_all(pool).await?)
}

fn pending(count: i16) -> (String, i16) {
    ("pending".to_owned(), count)
}

/// Audit du 22 déc. 2026 (R1) : `render` arrêté ne prend aucune requête. Ce n'est la faute d'aucune image : rien n'est
/// compté, le passage s'arrête à la première en erreur, et toutes sont copiées au retour du service.
#[tokio::test]
async fn ac_p1_t7_render_service_down_condemns_no_image() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "render-down").await?;
    f.receive(with_files("d1@example.net", &[("a.png", "image/png", PNG_B64), ("b.png", "image/png", PNG_B64)]))
        .await?;
    let dir = exchange_dir("down")?;
    for pass in 1..=4 {
        let outcome =
            render_batch(&f.pool, &f.blobs, &dir, now()?, Duration::from_millis(100), &mut Vec::new(), || false).await;
        assert_eq!(attempts(&f.pool).await?, [pending(0), pending(0)], "passage {pass}");
        assert!(matches!(outcome, Err(jobs::render::RenderJobError::ServiceDown)), "{outcome:?}");
        assert_eq!(std::fs::read_dir(&dir)?.count(), 0, "requête retirée : le service ne la traitera pas plus tard");
    }
    let service = responder(&dir, answer_copy, 2);
    assert_eq!(
        render_batch(&f.pool, &f.blobs, &dir, now()?, Duration::from_secs(5), &mut Vec::new(), || false).await?,
        2
    );
    service.join().map_err(|_| "responder")?;
    assert_eq!(attempts(&f.pool).await?, [("clean".to_owned(), 0), ("clean".to_owned(), 0)]);
    Ok(())
}

/// Audit du 22 déc. 2026 (R1) : un passage où le service ne peut rien recevoir s'écrit en avertissement, jamais « ok ».
#[tokio::test]
async fn ac_p1_t7_render_service_down_is_logged_as_failed() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "render-journal").await?;
    f.receive(with_files("d2@example.net", &[("a.png", "image/png", PNG_B64)])).await?;
    let missing = exchange_dir("journal")?.join("absent");
    let clock = testkit::FakeClock::new(now()?);
    let (capture, _guard) = support::Capture::install();
    let mut pause = StopAtFirst(Vec::new());
    jobs::render::run(&f.pool, &f.blobs, &missing, &clock, &mut pause).await;
    assert_eq!(capture.passes(), [support::pass_line("WARN", "failed", 0, "copie_images")]);
    assert_eq!(pause.0, [domain::limits::RENDER_JOB_INTERVAL]);
    assert_eq!(attempts(&f.pool).await?, [pending(0)]);
    Ok(())
}

/// Stockage en panne à la lecture (`get`) ou à l'écriture (`put`) d'un contenu, avec l'erreur donnée.
#[derive(Clone)]
struct Faulty {
    inner: FsBlobStore,
    get: Option<(RawSha256, BlobError)>,
    put: Option<BlobError>,
}

impl BlobStore for Faulty {
    fn put(&self, raw: &[u8]) -> Result<RawSha256, BlobError> {
        self.put.map_or_else(|| self.inner.put(raw), Err)
    }
    fn get(&self, key: RawSha256) -> Result<Option<Vec<u8>>, BlobError> {
        match self.get {
            Some((bad, error)) if bad == key => Err(error),
            _ => self.inner.get(key),
        }
    }
    fn delete(&self, key: RawSha256) -> Result<(), BlobError> {
        self.inner.delete(key)
    }
}

const OTHER_PNG: &[u8] = b"\x89PNG\r\n\x1a\nother";
const OTHER_PNG_B64: &str = "iVBORw0KGgpvdGhlcg==";

/// Audit du 22 déc. 2026 (R1) : le stockage en panne (disque plein ou illisible) ne condamne aucune image, et n'empêche
/// pas les suivantes ; le passage est en erreur. Un contenu abîmé, lui, est compté : c'est l'image qui est en cause.
#[tokio::test]
async fn ac_p1_t7_render_storage_outage_condemns_no_image() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "render-stockage").await?;
    f.receive(with_files("d3@example.net", &[("a.png", "image/png", PNG_B64), ("b.png", "image/png", OTHER_PNG_B64)]))
        .await?;
    assert!(f.present(OTHER_PNG)?);
    let dir = exchange_dir("stockage")?;
    let sha = store::blobs::sha256(PNG);
    let full = Faulty { inner: f.blobs.clone(), get: None, put: Some(BlobError::Unavailable) };
    for pass in 1..=4 {
        let service = responder(&dir, answer_copy, 2);
        let outcome =
            render_batch(&f.pool, &full, &dir, now()?, Duration::from_secs(5), &mut Vec::new(), || false).await;
        assert_eq!(attempts(&f.pool).await?, [pending(0), pending(0)], "disque plein, passage {pass}");
        assert!(outcome.is_err(), "le passage est en erreur");
        service.join().map_err(|_| "responder")?;
    }
    let unreadable = Faulty { inner: f.blobs.clone(), get: Some((sha, BlobError::Unavailable)), put: None };
    let service = responder(&dir, answer_copy, 1);
    assert!(
        render_batch(&f.pool, &unreadable, &dir, now()?, Duration::from_secs(5), &mut Vec::new(), || false)
            .await
            .is_err()
    );
    service.join().map_err(|_| "responder")?;
    assert_eq!(attempts(&f.pool).await?, [pending(0), ("clean".to_owned(), 0)], "la suivante est copiée");
    let corrupted = Faulty { inner: f.blobs.clone(), get: Some((sha, BlobError::Corrupted)), put: None };
    assert_eq!(
        render_batch(&f.pool, &corrupted, &dir, now()?, Duration::from_secs(5), &mut Vec::new(), || false).await?,
        0
    );
    assert_eq!(attempts(&f.pool).await?.first(), Some(&pending(1)));
    Ok(())
}

/// Stockage illisible pour un contenu, jusqu'à la fin du deuxième passage ; la boucle s'arrête après le troisième.
struct HealAfterTwo {
    down: std::sync::Arc<std::sync::atomic::AtomicBool>,
    passes: usize,
}

impl jobs::reception::Pause for HealAfterTwo {
    fn pause(&mut self, _: Duration) -> impl std::future::Future<Output = bool> + Send {
        self.passes += 1;
        if self.passes == 2 {
            self.down.store(false, std::sync::atomic::Ordering::SeqCst);
        }
        std::future::ready(self.passes < 3)
    }
}

/// `Faulty` dont la panne de lecture peut cesser.
#[derive(Clone)]
struct Healing(Faulty, std::sync::Arc<std::sync::atomic::AtomicBool>);

impl BlobStore for Healing {
    fn put(&self, raw: &[u8]) -> Result<RawSha256, BlobError> {
        self.0.put(raw)
    }
    fn get(&self, key: RawSha256) -> Result<Option<Vec<u8>>, BlobError> {
        if self.1.load(std::sync::atomic::Ordering::SeqCst) { self.0.get(key) } else { self.0.inner.get(key) }
    }
    fn delete(&self, key: RawSha256) -> Result<(), BlobError> {
        self.0.delete(key)
    }
}

/// Relecture de la PR 300 : un lot entier d'images anciennes au contenu illisible ne bloque pas la file. La plus récente
/// est copiée dès le premier passage (à tour de rôle), le deuxième finit la file, puis elles passent dès que le disque répond.
#[tokio::test]
async fn ac_p1_t7_render_unreadable_images_do_not_block_the_queue() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "render-file").await?;
    let old: Vec<String> = (0..domain::limits::RENDER_BATCH_MAX).map(|n| format!("a{n:02}.png")).collect();
    let files: Vec<_> = old.iter().map(|name| (name.as_str(), "image/png", PNG_B64)).collect();
    f.receive(with_files("d6@example.net", &files)).await?;
    f.receive(with_files("d7@example.net", &[("z.png", "image/png", OTHER_PNG_B64)])).await?;
    let dir = exchange_dir("file")?;
    let down = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let faulty =
        Faulty { inner: f.blobs.clone(), get: Some((store::blobs::sha256(PNG), BlobError::Unavailable)), put: None };
    let blobs = Healing(faulty, down.clone());
    let _service = responder(&dir, answer_copy, 21);
    let clock = testkit::FakeClock::new(now()?);
    let (capture, _guard) = support::Capture::install();
    jobs::render::run(&f.pool, &blobs, &dir, &clock, &mut HealAfterTwo { down, passes: 0 }).await;
    let failed = support::pass_line("WARN", "failed", 0, "copie_images");
    let ok = |items| support::pass_line("INFO", "ok", items, "copie_images");
    assert_eq!(capture.passes(), [failed.clone(), failed, ok(20)]);
    assert_eq!(attempts(&f.pool).await?, vec![("clean".to_owned(), 0); 21]);
    Ok(())
}

/// Un service lent.
fn answer_slowly(id: &str, dir: &Path) {
    std::thread::sleep(Duration::from_millis(300));
    answer_copy(id, dir);
}

async fn copied(pool: &PgPool) -> Result<Vec<String>, Error> {
    let sql = "SELECT filename FROM attachments WHERE scan = 'clean' ORDER BY filename";
    Ok(sqlx::query_scalar(sql).fetch_all(pool).await?)
}

/// `count` fichiers `a00.png`, `a01.png`… d'un même email.
fn many(count: usize) -> Vec<String> {
    (0..count).map(|n| format!("a{n:02}.png")).collect()
}

/// Audit du 22 déc. 2026 (R2) : un email chargé d'images lentes ne retarde pas les aperçus des autres. Le passage
/// s'arrête à l'échéance sans finir son lot, et une image arrivée entre-temps passe dès le suivant.
#[tokio::test]
async fn ac_p1_t7_render_one_email_does_not_hold_the_queue() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "render-equite").await?;
    let names = many(19);
    let files: Vec<_> = names.iter().map(|name| (name.as_str(), "image/png", PNG_B64)).collect();
    f.receive(with_files("e1@example.net", &files)).await?;
    let dir = exchange_dir("equite")?;
    let _service = responder(&dir, answer_slowly, 20);
    let deadline = Duration::from_secs(2);
    let mut tried = Vec::new();
    let first = render_batch(&f.pool, &f.blobs, &dir, now()?, deadline, &mut tried, || false).await?;
    assert!((1..19).contains(&first), "lot écourté : {first}");
    assert_eq!(tried.len(), first, "la file n'est pas finie");
    f.receive(with_files("e2@example.net", &[("z.png", "image/png", PNG_B64)])).await?;
    render_batch(&f.pool, &f.blobs, &dir, now()?, deadline, &mut tried, || false).await?;
    assert!(copied(&f.pool).await?.contains(&"z.png".to_owned()));
    // Une image encore en attente mais déjà essayée dans ce tour n'est pas reprise ; la file finie, le tour recommence.
    let waiting: Vec<String> =
        sqlx::query_scalar("SELECT id::text FROM attachments WHERE scan = 'pending'").fetch_all(&f.pool).await?;
    assert!(!waiting.is_empty());
    tried.extend(waiting);
    assert_eq!(render_batch(&f.pool, &f.blobs, &dir, now()?, deadline, &mut tried, || false).await?, 0);
    assert!(tried.is_empty());
    Ok(())
}

/// Prend la requête et ne répond jamais.
fn answer_nothing(_: &str, _: &Path) {}

/// Relecture de la PR 332 (C1) : des images sans réponse, qui prennent chacune tout le passage, ne retiennent pas
/// l'image d'un autre email : elle est essayée dès le deuxième passage.
#[tokio::test]
async fn ac_p1_t7_render_silent_images_do_not_hold_the_queue() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "render-muet").await?;
    let names = many(5);
    let files: Vec<_> = names.iter().map(|name| (name.as_str(), "image/png", PNG_B64)).collect();
    f.receive(with_files("e4@example.net", &files)).await?;
    f.receive(with_files("e5@example.net", &[("z.png", "image/png", PNG_B64)])).await?;
    let dir = exchange_dir("muet")?;
    let _service = responder(&dir, answer_nothing, 2);
    let deadline = Duration::from_millis(500);
    let mut tried = Vec::new();
    for _ in 0..2 {
        assert_eq!(render_batch(&f.pool, &f.blobs, &dir, now()?, deadline, &mut tried, || false).await?, 1);
    }
    let asked: Vec<String> =
        sqlx::query_scalar("SELECT filename FROM attachments WHERE render_attempts > 0 ORDER BY filename")
            .fetch_all(&f.pool)
            .await?;
    assert_eq!(asked, ["a00.png", "z.png"]);
    Ok(())
}

/// Note les pauses demandées et arrête la boucle à la deuxième.
struct StopAtSecond(Vec<Duration>);

impl jobs::reception::Pause for StopAtSecond {
    fn pause(&mut self, delay: Duration) -> impl std::future::Future<Output = bool> + Send {
        self.0.push(delay);
        std::future::ready(self.0.len() < 2)
    }
}

/// Audit du 22 déc. 2026 (R2) : pas de pause tant que la file n'est pas finie, puis la pause normale.
#[tokio::test]
async fn ac_p1_t7_render_pauses_only_when_the_queue_is_done() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "render-tour").await?;
    let names = many(usize::from(domain::limits::RENDER_BATCH_MAX) + 1);
    let files: Vec<_> = names.iter().map(|name| (name.as_str(), "image/png", PNG_B64)).collect();
    f.receive(with_files("e3@example.net", &files)).await?;
    let dir = exchange_dir("tour")?;
    let _service = responder(&dir, answer_copy, names.len());
    let mut pause = StopAtSecond(Vec::new());
    jobs::render::run(&f.pool, &f.blobs, &dir, &testkit::FakeClock::new(now()?), &mut pause).await;
    assert_eq!(pause.0, [Duration::ZERO, domain::limits::RENDER_JOB_INTERVAL]);
    assert_eq!(copied(&f.pool).await?, names);
    Ok(())
}

/// Pause simulée : l'arrêt est demandé pendant la première image.
struct StopDuringFirst(std::sync::atomic::AtomicUsize);

impl jobs::reception::Pause for StopDuringFirst {
    fn pause(&mut self, _: Duration) -> impl std::future::Future<Output = bool> + Send {
        std::future::ready(false)
    }
    fn stopping(&self) -> bool {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0
    }
}

/// Audit du 22 déc. 2026 (T3) : l'arrêt demandé pendant une copie la laisse finir, sans demander la suivante.
#[tokio::test]
async fn ac_p1_t7_render_stop_ends_the_batch_between_two_images() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "render-arret").await?;
    f.receive(with_files("d8@example.net", &[("a.png", "image/png", PNG_B64), ("b.png", "image/png", PNG_B64)]))
        .await?;
    let dir = exchange_dir("arret")?;
    let _service = responder(&dir, answer_copy, 2);
    let clock = testkit::FakeClock::new(now()?);
    jobs::render::run(&f.pool, &f.blobs, &dir, &clock, &mut StopDuringFirst(Default::default())).await;
    assert_eq!(attempts(&f.pool).await?, [("clean".to_owned(), 0), pending(0)]);
    Ok(())
}

/// Audit du 22 déc. 2026 (B3) : les contenus sont rangés après le COMMIT du message ; un passage qui tombe entre les deux
/// attend le contenu au lieu de condamner l'image. Un contenu qui n'arrive jamais finit en `error` après trois essais.
#[tokio::test]
async fn ac_p1_t7_render_waits_for_content_not_stored_yet() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "render-attente").await?;
    f.receive(with_files("d4@example.net", &[("a.png", "image/png", PNG_B64), ("b.png", "image/png", OTHER_PNG_B64)]))
        .await?;
    for content in [PNG, OTHER_PNG] {
        f.blobs.delete(store::blobs::sha256(content))?;
    }
    let dir = exchange_dir("attente")?;
    let deadline = Duration::from_secs(5);
    assert_eq!(render_batch(&f.pool, &f.blobs, &dir, now()?, deadline, &mut Vec::new(), || false).await?, 0);
    assert_eq!(attempts(&f.pool).await?, [pending(1), pending(1)]);
    f.blobs.put(PNG)?;
    let service = responder(&dir, answer_copy, 1);
    assert_eq!(render_batch(&f.pool, &f.blobs, &dir, now()?, deadline, &mut Vec::new(), || false).await?, 1);
    service.join().map_err(|_| "responder")?;
    assert_eq!(attempts(&f.pool).await?, [("clean".to_owned(), 1), pending(2)]);
    assert_eq!(render_batch(&f.pool, &f.blobs, &dir, now()?, deadline, &mut Vec::new(), || false).await?, 0);
    assert_eq!(attempts(&f.pool).await?.last(), Some(&("error".to_owned(), 3)));
    Ok(())
}

/// Audit du 22 déc. 2026 (R1) : `app images-retry` remet en attente les images condamnées faute de réponse, et elles
/// seules : ni une image illisible, ni une pièce expirée ou purgée, ni un format refusé. La base réserve ce retour à
/// `migrator`, et aux images dont tous les essais sont comptés ; le rôle de l'application reste limité à `pending` → `clean` ou `error`.
#[tokio::test]
async fn ac_p1_t7_retry_reopens_only_unanswered_images() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "render-reprise").await?;
    let names = ["a-muette.png", "b-illisible.png", "c-expiree.png", "d-purgee.png"];
    let mut files: Vec<_> = names.iter().map(|name| (*name, "image/png", PNG_B64)).collect();
    files.push(("e-refusee.pdf", "application/pdf", EXE_B64));
    f.receive(with_files("d5@example.net", &files)).await?;
    let max = domain::limits::RENDER_MAX_ATTEMPTS;
    for change in [
        &format!("scan = 'error', render_attempts = {max} WHERE filename LIKE '%.png'"),
        &format!("render_attempts = {max} - 1 WHERE filename LIKE 'b-%'"),
        "expires_at = now() - interval '1 day' WHERE filename LIKE 'c-%'",
        "purged_at = now() WHERE filename LIKE 'd-%'",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE attachments SET {change}"))).execute(&f.pool).await?;
    }
    let mut conn = f.pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let refused = store::attachments::retry_unanswered(&mut conn, now()?).await;
    assert!(refused.is_err(), "app_rw ne rouvre rien : {refused:?}");
    sqlx::query("SET ROLE migrator").execute(&mut *conn).await?;
    assert_eq!(store::attachments::retry_unanswered(&mut conn, now()?).await?, 1);
    assert_eq!(store::attachments::retry_unanswered(&mut conn, now()?).await?, 0, "rejouée : rien de plus");
    for forbidden in [
        "'pending' WHERE filename LIKE 'b-%'",
        "'pending', render_attempts = 3 WHERE filename LIKE 'b-%'",
        "'clean' WHERE filename LIKE 'b-%'",
        "'pending' WHERE filename LIKE 'e-%'",
    ] {
        let update = format!("UPDATE attachments SET scan = {forbidden}");
        assert!(sqlx::query(sqlx::AssertSqlSafe(update)).execute(&mut *conn).await.is_err(), "{forbidden}");
    }
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    let error = |count| ("error".to_owned(), count);
    let wanted = [pending(0), error(max - 1), error(max), error(max), ("rejected".to_owned(), 0)];
    assert_eq!(attempts(&f.pool).await?, wanted);
    Ok(())
}

/// `render` compromis : une réponse qui n'est pas un PNG ordinaire (lien vers un autre fichier, tube nommé qui bloquerait
/// la lecture, dossier, réponse démesurée, contenu quelconque) n'est jamais rangée ni montrée, et n'attend pas le délai.
#[tokio::test]
async fn ac_p1_t7_render_job_hostile_answers_refused() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "render-hostile").await?;
    let cases: [(&str, Answerer); 5] = [
        ("h0", answer_symlink),
        ("h1", answer_not_a_png),
        ("h2", answer_fifo),
        ("h3", answer_directory),
        ("h4", answer_huge),
    ];
    for (name, answer) in cases {
        f.receive(with_files(&format!("{name}@example.net"), &[(&format!("{name}.png"), "image/png", PNG_B64)]))
            .await?;
        let dir = exchange_dir(&format!("hostile-{name}"))?;
        let service = responder(&dir, answer, 1);
        let started = std::time::Instant::now();
        assert_eq!(
            render_batch(&f.pool, &f.blobs, &dir, now()?, Duration::from_secs(5), &mut Vec::new(), || false).await?,
            1
        );
        service.join().map_err(|_| "responder")?;
        assert!(started.elapsed() < Duration::from_secs(4), "{name} : la boucle n'a pas attendu le délai");
        assert_eq!(scan_and_copy(&f.pool, &format!("{name}.png")).await?, ("error".into(), None), "{name}");
    }
    assert!(!f.present(b"\x89PNG\r\n\x1a\nSECRET-OUTSIDE-THE-EXCHANGE")?, "contenu d'un lien jamais rangé");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t7_render_job_sends_images_and_pdfs_only() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "render-kinds").await?;
    f.receive(with_files(
        "r5@example.net",
        &[("recu.pdf", "application/pdf", PDF_B64), ("x.pdf", "application/pdf", EXE_B64)],
    ))
    .await?;
    let dir = exchange_dir("kinds")?;
    let service = responder(&dir, answer_both, 1);
    render_batch(&f.pool, &f.blobs, &dir, now()?, Duration::from_secs(5), &mut Vec::new(), || false).await?;
    service.join().map_err(|_| "responder")?;
    assert_eq!(std::fs::read_dir(&dir)?.count(), 0, "aucune requête pour un format refusé");
    assert_eq!(scan_and_copy(&f.pool, "recu.pdf").await?.0, "clean");
    assert_eq!(scan_and_copy(&f.pool, "x.pdf").await?.0, "rejected");
    Ok(())
}

/// Audit du 22 déc. 2026 (R3) : la vignette est rangée avec la pièce et part avec la copie à la purge. Une vignette
/// suspecte, trop lourde ou absente (ancien `render`) est ignorée : la copie, elle, reste montrable.
#[tokio::test]
async fn ac_p1_t7_thumbnail_stored_then_purged_with_the_copy() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "render-vignette").await?;
    let cases: [(&str, Answerer, &str, Option<&[u8]>); 6] = [
        ("a.png", answer_both, "clean", Some(THUMBNAIL)),
        ("b.png", answer_copy, "clean", None),
        ("c.png", answer_thumbnail_not_a_jpeg, "clean", None),
        ("d.png", answer_thumbnail_too_big, "clean", None),
        ("e.png", answer_thumbnail_symlink, "clean", None),
        ("f.png", answer_thumbnail_then_corrupt, "error", None),
    ];
    for (name, answer, scan, expected) in cases {
        f.receive(with_files(&format!("{name}@example.net"), &[(name, "image/png", PNG_B64)])).await?;
        let dir = exchange_dir(&format!("vignette-{name}"))?;
        let service = responder(&dir, answer, 1);
        render_batch(&f.pool, &f.blobs, &dir, now()?, Duration::from_secs(5), &mut Vec::new(), || false).await?;
        service.join().map_err(|_| "responder")?;
        assert_eq!(scan_and_copy(&f.pool, name).await?.0, scan, "{name}");
        assert_eq!(thumbnail(&f.pool, name).await?.as_deref(), expected, "{name}");
        let left = std::fs::read_dir(&dir)?.flatten().filter(|e| e.file_name() != "secret.txt").count();
        assert_eq!(left, 0, "{name} : dossier vidé");
        assert_eq!(dir.join("secret.txt").exists(), name == "e.png", "la cible du lien n'est pas touchée");
    }
    f.purge(91 * DAY).await?;
    let kept: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM attachments WHERE thumbnail IS NOT NULL OR rendered_sha256 IS NOT NULL OR purged_at IS NULL",
    )
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(kept, 0, "ni vignette ni copie après 90 jours");
    Ok(())
}

/// Une vignette arrivée après l'attente est retirée au passage suivant, comme toute réponse tardive.
#[tokio::test]
async fn ac_p1_t7_late_thumbnail_is_swept() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = Fixture::new(pool, "render-vignette-tard").await?;
    let dir = exchange_dir("vignette-tard")?;
    deposit(&dir, "ancienne.thumb", THUMBNAIL);
    render_batch(&f.pool, &f.blobs, &dir, now()?, Duration::from_millis(100), &mut Vec::new(), || false).await?;
    assert_eq!(std::fs::read_dir(&dir)?.count(), 0);
    Ok(())
}

/// La copie part avec l'original (90 jours) ; partagée par deux messages, elle reste jusqu'au dernier.
#[tokio::test]
async fn ac_p1_t7_purge_removes_rendered_copy_with_original() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "render-purge").await?;
    f.receive(with_files("q1@example.net", &[("a.png", "image/png", PNG_B64)])).await?;
    f.receive(with_files("q2@example.net", &[("b.png", "image/png", PNG_B64)])).await?;
    let dir = exchange_dir("purge")?;
    let service = responder(&dir, answer_copy, 2);
    render_batch(&f.pool, &f.blobs, &dir, now()?, Duration::from_secs(5), &mut Vec::new(), || false).await?;
    service.join().map_err(|_| "responder")?;
    assert_eq!(scan_and_copy(&f.pool, "a.png").await?.0, "clean");
    assert_eq!(scan_and_copy(&f.pool, "b.png").await?.0, "clean");
    sqlx::query("UPDATE attachments SET expires_at = expires_at + interval '60 days' WHERE filename = 'b.png'")
        .execute(&f.pool)
        .await?;
    assert_eq!(f.purge(91 * DAY).await?, 1);
    assert!(f.present(COPY)?, "b.png n'a pas expiré : la copie reste");
    assert_eq!(scan_and_copy(&f.pool, "a.png").await?.1, None, "la copie de a.png est détachée");
    assert_eq!(f.purge(151 * DAY).await?, 1);
    assert!(!f.present(COPY)? && !f.present(PNG)?);
    assert_eq!(scan_and_copy(&f.pool, "b.png").await?.1, None);
    Ok(())
}

/// Une image expirée encore en attente n'est plus demandée (la purge la prend) ; le droit de modifier `scan` ne permet
/// que `pending` → `clean` ou `error`.
#[tokio::test]
async fn ac_p1_t7_render_job_skips_expired_and_scan_transitions_are_closed() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "render-expired").await?;
    f.receive(with_files("r6@example.net", &[("a.png", "image/png", PNG_B64), ("x.pdf", "application/pdf", EXE_B64)]))
        .await?;
    sqlx::query("UPDATE attachments SET expires_at = now() - interval '1 day' WHERE filename = 'a.png'")
        .execute(&f.pool)
        .await?;
    let dir = exchange_dir("expired")?;
    assert_eq!(
        render_batch(&f.pool, &f.blobs, &dir, now()?, Duration::from_millis(100), &mut Vec::new(), || false).await?,
        0
    );
    assert_eq!(std::fs::read_dir(&dir)?.count(), 0);
    for update in [
        "UPDATE attachments SET scan = 'clean' WHERE filename = 'x.pdf'",
        "UPDATE attachments SET scan = 'infected' WHERE filename = 'a.png'",
    ] {
        assert!(sqlx::query(update).execute(&f.pool).await.is_err(), "{update}");
    }
    sqlx::query("UPDATE attachments SET scan = 'error' WHERE filename = 'a.png'").execute(&f.pool).await?;
    assert!(
        sqlx::query("UPDATE attachments SET scan = 'clean' WHERE filename = 'a.png'").execute(&f.pool).await.is_err()
    );
    Ok(())
}

/// P1-T7d2 : la purge efface les fichiers joints jamais envoyés après 7 jours et supprime leur contenu du disque ; un
/// fichier parti avec sa réponse garde le sien, même s'il est plus ancien. Un contenu rangé sans ligne (orphelin) est
/// supprimé une fois le délai de grâce passé.
#[tokio::test]
async fn ac_p1_t7_reply_file_purge_removes_unused_content() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = Fixture::new(pool, "reply-files").await?;
    let orphan: &[u8] = b"%PDF-1.4\n% orphan\n";
    for content in [PNG, PDF, orphan] {
        f.blobs.put(content)?;
    }
    let sha = |content: &[u8]| -> Vec<u8> {
        use sha2::{Digest, Sha256};
        Sha256::digest(content).to_vec()
    };
    let start = now()?;
    let old = start.checked_sub(8 * DAY)?.as_unix_micros();
    sqlx::query(
        "WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'A', 'agent') RETURNING id),
              k AS (INSERT INTO contacts DEFAULT VALUES RETURNING id),
              c AS (INSERT INTO conversations (contact_id, channel, status, status_since)
                    SELECT id, 'email', 'open', now() FROM k RETURNING id),
              m AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
                    SELECT c.id, 'public_reply', a.id, 'x', 'sent' FROM c, a RETURNING id)
         INSERT INTO reply_files (conversation_id, agent_id, message_id, blob_sha256, filename, sniffed_mime, size_bytes,
                                  created_at)
         SELECT c.id, a.id, m.id, $1, 'envoye.png', 'image/png', 1, 'epoch'::timestamptz + $3 * interval '1 microsecond'
           FROM c, a, m
         UNION ALL
         SELECT c.id, a.id, NULL, $2, 'brouillon.pdf', 'application/pdf', 1,
                'epoch'::timestamptz + $3 * interval '1 microsecond' FROM c, a",
    )
    .bind(sha(PNG))
    .bind(sha(PDF))
    .bind(old)
    .execute(&f.pool)
    .await?;
    sqlx::query("INSERT INTO reply_file_cleanups (blob_sha256, not_before) VALUES ($1, 'epoch'::timestamptz + $2 * interval '1 microsecond')")
        .bind(sha(orphan))
        .bind(start.checked_add(limits::REPLY_FILE_ORPHAN_GRACE)?.as_unix_micros())
        .execute(&f.pool)
        .await?;
    assert_eq!(purge_reply_files(&f.pool, &f.blobs, start).await?, 1, "le brouillon expiré");
    assert!(f.present(PNG)? && !f.present(PDF)? && f.present(orphan)?);
    assert_eq!(purge_reply_files(&f.pool, &f.blobs, start.checked_add(limits::REPLY_FILE_ORPHAN_GRACE)?).await?, 1);
    assert!(f.present(PNG)? && !f.present(orphan)?, "orphelin supprimé, envoyé gardé");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM reply_file_cleanups").fetch_one(&f.pool).await?;
    assert_eq!(left, 0);
    Ok(())
}
