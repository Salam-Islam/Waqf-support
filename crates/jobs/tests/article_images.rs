//! P4-T1e : copie des images du centre d'aide par le service `render` simulé, dans la tâche des pièces jointes.

mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use domain::limits;
use domain::timestamp::Timestamp;
use jobs::article_images::copy_batch;
use jobs::render::RenderJobError;
use sqlx::PgPool;
use store::blobs::FsBlobStore;

type Error = Box<dyn std::error::Error>;
type R<T = ()> = Result<T, Error>;

const NOW: i64 = 1_798_000_000_000_001;
const WAIT: Duration = Duration::from_secs(5);
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x03\0\0\0\x02";

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

fn dir(name: &str) -> R<PathBuf> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("article-images").join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(dir)
}

/// `count` images en attente ; leur contenu est leur numéro.
async fn images(pool: &PgPool, count: i32) -> R {
    sqlx::query(
        "WITH author AS (INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'A', 'agent') RETURNING id)
         INSERT INTO article_images (source, author_id, created_at)
         SELECT convert_to(n::text, 'UTF8'), author.id, now() FROM author, generate_series(1, $1) AS n ORDER BY n",
    )
    .bind(count)
    .execute(pool)
    .await?;
    Ok(())
}

/// (état, raison du refus, essais) de chaque image, dans l'ordre d'envoi.
async fn states(pool: &PgPool) -> R<Vec<(String, Option<String>, i16)>> {
    let sql = "SELECT state::text, refusal::text, attempts FROM article_images ORDER BY id";
    Ok(sqlx::query_as(sql).fetch_all(pool).await?)
}

fn state(name: &str, refusal: Option<&str>, attempts: i16) -> (String, Option<String>, i16) {
    (name.to_owned(), refusal.map(str::to_owned), attempts)
}

/// Le service, simulé : prend `requests` requêtes et répond à chacune ce que rend `answer(contenu)` (extension et
/// contenu), ou rien.
fn service(
    dir: &Path,
    requests: usize,
    answer: impl Fn(&[u8]) -> Option<(&'static str, Vec<u8>)> + Send + 'static,
) -> std::thread::JoinHandle<()> {
    let dir = dir.to_path_buf();
    std::thread::spawn(move || {
        let mut left = requests;
        for _ in 0..1_000 {
            for path in std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|entry| entry.path()) {
                if path.extension().is_none_or(|extension| extension != "req") {
                    continue;
                }
                let content = std::fs::read(&path).unwrap_or_default();
                let _ = std::fs::remove_file(&path);
                if let Some((extension, body)) = answer(&content) {
                    let part = path.with_extension("tmp");
                    let _ = std::fs::write(&part, body)
                        .and_then(|()| std::fs::rename(&part, path.with_extension(extension)));
                }
                left -= 1;
            }
            if left == 0 {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    })
}

/// Copie gardée, refus du service, copie trop lourde et copie sans dimensions : chacune a sa suite, l'original part.
#[tokio::test]
async fn ac_p4_t1e_each_answer_settles_its_image() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    images(&pool, 4).await?;
    let dir = dir("answers")?;
    let service = service(&dir, 4, |content| {
        let mut heavy = PNG.to_vec();
        heavy.resize(limits::ARTICLE_IMAGE_COPY_MAX_BYTES + 1, 0);
        Some(match content {
            b"1" => ("png", PNG.to_vec()),
            b"2" => ("err", b"corrupt".to_vec()),
            b"3" => ("png", heavy),
            _ => ("png", b"\x89PNG\r\n\x1a\n".to_vec()),
        })
    });
    assert_eq!(copy_batch(&pool, &dir, now()?, WAIT, || false).await?, (4, false));
    service.join().map_err(|_| "service")?;
    assert_eq!(
        states(&pool).await?,
        [
            state("ready", None, 0),
            state("refused", Some("unreadable"), 0),
            state("refused", Some("too_heavy"), 0),
            state("refused", Some("unreadable"), 0)
        ]
    );
    let copy: (Vec<u8>, i32, i32) =
        sqlx::query_as("SELECT png, width, height FROM article_images WHERE state = 'ready'").fetch_one(&pool).await?;
    assert_eq!(copy, (PNG.to_vec(), 3, 2));
    assert_eq!(std::fs::read_dir(&dir)?.count(), 0, "rien ne reste dans le dossier d'échange");
    assert_eq!(copy_batch(&pool, &dir, now()?, WAIT, || false).await?, (0, false));
    Ok(())
}

/// Requête prise sans réponse : l'image est peut-être en cause, un essai est compté. Service arrêté ou dossier absent :
/// aucune image n'est en cause, le passage s'arrête.
#[tokio::test]
async fn ac_p4_t1e_outage_condemns_no_image() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    images(&pool, 2).await?;
    let dir = dir("outage")?;
    let short = Duration::from_millis(200);
    let down = copy_batch(&pool, &dir, now()?, short, || false).await;
    assert!(matches!(down, Err(RenderJobError::ServiceDown)), "{down:?}");
    let missing = copy_batch(&pool, &dir.join("absent"), now()?, short, || false).await;
    assert!(matches!(missing, Err(RenderJobError::NotPosted)), "{missing:?}");
    assert_eq!(states(&pool).await?, [state("pending", None, 0), state("pending", None, 0)]);
    let service = service(&dir, 1, |_| None);
    // Le délai d'une image use aussi celui du lot : la seconde attend le passage suivant, demandé sans pause.
    assert_eq!(copy_batch(&pool, &dir, now()?, short, || false).await?, (1, true));
    service.join().map_err(|_| "service")?;
    assert_eq!(states(&pool).await?, [state("pending", None, 1), state("pending", None, 0)]);
    // Base perdue en cours de lot : le passage s'arrête aussi.
    let close = || {
        drop(pool.close());
        false
    };
    let lost = copy_batch(&pool, &dir, now()?, short, close).await;
    assert!(matches!(&lost, Err(RenderJobError::Store(error)) if error.is_outage()), "{lost:?}");
    Ok(())
}

#[tokio::test]
async fn ac_p4_t1e_batch_bounded_and_stops_on_request() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let batch = limits::RENDER_BATCH_MAX;
    images(&pool, i32::from(batch) + 1).await?;
    let dir = dir("batch")?;
    assert_eq!(copy_batch(&pool, &dir, now()?, WAIT, || true).await?, (0, false));
    let service = service(&dir, usize::from(batch) + 1, |_| Some(("png", PNG.to_vec())));
    assert_eq!(copy_batch(&pool, &dir, now()?, WAIT, || false).await?, (usize::from(batch), true));
    assert_eq!(copy_batch(&pool, &dir, now()?, WAIT, || false).await?, (1, false));
    service.join().map_err(|_| "service")?;
    Ok(())
}

/// Un déclencheur refuse avec ce code SQLSTATE la copie large de 3 pixels, celle de la première image ; le service répond
/// à `requests` requêtes.
async fn refusing(pool: &PgPool, name: &str, code: &str, requests: usize) -> R<(PathBuf, std::thread::JoinHandle<()>)> {
    images(pool, 2).await?;
    sqlx::raw_sql(
        "CREATE FUNCTION refuse_copy() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'refus' USING ERRCODE = (SELECT display_name FROM agents); END $$;
         CREATE TRIGGER refuse_copy BEFORE UPDATE ON article_images FOR EACH ROW WHEN (NEW.width = 3)
         EXECUTE FUNCTION refuse_copy()",
    )
    .execute(pool)
    .await?;
    sqlx::query("UPDATE agents SET display_name = $1").bind(code).execute(pool).await?;
    let dir = dir(name)?;
    let service = service(&dir, requests, |content| {
        let mut png = PNG.to_vec();
        if let (b"2", Some(width)) = (content, png.get_mut(19)) {
            *width = 4;
        }
        Some(("png", png))
    });
    Ok((dir, service))
}

/// Même tri des erreurs que les pièces jointes. La base refuse toujours cette copie : l'essai est compté, la suivante
/// est copiée ; au deuxième passage, une image neuve passe devant ; au troisième, l'image est refusée.
#[tokio::test]
async fn ac_p4_t1e_refused_write_leaves_the_head_of_the_queue() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (dir, service) = refusing(&pool, "refused-write", "23514", 5).await?;
    assert_eq!(copy_batch(&pool, &dir, now()?, WAIT, || false).await?, (1, false));
    assert_eq!(states(&pool).await?, [state("pending", None, 1), state("ready", None, 0)]);
    sqlx::query("INSERT INTO article_images (source, author_id, created_at) SELECT '2', id, now() FROM agents")
        .execute(&pool)
        .await?;
    let queue = store::article_images::pending(&pool).await?;
    let first: String = sqlx::query_scalar("SELECT min(id::text) FROM article_images").fetch_one(&pool).await?;
    assert_eq!(queue.iter().map(|id| id.as_uuid().to_string() == first).collect::<Vec<_>>(), [false, true]);
    for (attempt, left) in [(2, state("pending", None, 2)), (3, state("refused", Some("unreadable"), 3))] {
        let later = now()?.checked_add(Duration::from_secs(attempt))?;
        copy_batch(&pool, &dir, later, WAIT, || false).await?;
        assert_eq!(states(&pool).await?, [left, state("ready", None, 0), state("ready", None, 0)]);
    }
    service.join().map_err(|_| "service")?;
    Ok(())
}

/// Un verrou ne compte aucun essai et n'arrête pas le lot ; une panne de la base l'arrête.
#[tokio::test]
async fn ac_p4_t1e_lock_or_outage_counts_no_attempt() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (dir, service) = refusing(&pool, "lock", "55P03", 2).await?;
    assert_eq!(copy_batch(&pool, &dir, now()?, WAIT, || false).await?, (1, false));
    service.join().map_err(|_| "service")?;
    assert_eq!(states(&pool).await?, [state("pending", None, 0), state("ready", None, 0)]);

    let (pool, _other) = testkit::db::fresh().await?;
    let (dir, service) = refusing(&pool, "disk-full", "53100", 1).await?;
    let full = copy_batch(&pool, &dir, now()?, WAIT, || false).await;
    assert!(matches!(&full, Err(RenderJobError::Store(error)) if error.is_outage()), "{full:?}");
    service.join().map_err(|_| "service")?;
    assert_eq!(states(&pool).await?, [state("pending", None, 0), state("pending", None, 0)]);
    Ok(())
}

/// Note chaque délai demandé, et arrête la boucle au `last`-ième.
struct Pauses {
    asked: Vec<Duration>,
    last: usize,
}

impl jobs::reception::Pause for Pauses {
    fn pause(&mut self, delay: Duration) -> impl std::future::Future<Output = bool> + Send {
        self.asked.push(delay);
        std::future::ready(self.asked.len() < self.last)
    }
}

/// La tâche des pièces jointes copie aussi ces images, même si son propre lot échoue, et revient sans pause tant qu'il
/// en reste.
#[tokio::test]
async fn ac_p4_t1e_copied_by_the_render_task_even_if_attachments_fail() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    images(&pool, i32::from(limits::RENDER_BATCH_MAX) + 1).await?;
    sqlx::query("ALTER TABLE attachments RENAME TO attachments_absent").execute(&pool).await?;
    let (dir, blobs) = (dir("task")?, FsBlobStore::open(&dir("task-blobs")?)?);
    let service = service(&dir, usize::from(limits::RENDER_BATCH_MAX) + 1, |_| Some(("png", PNG.to_vec())));
    let (capture, _guard) = support::Capture::install();
    let mut pause = Pauses { asked: Vec::new(), last: 2 };
    jobs::render::run(&pool, &blobs, &dir, &testkit::FakeClock::new(now()?), &mut pause).await;
    service.join().map_err(|_| "service")?;
    let failed = support::pass_line("WARN", "failed", 0, "copie_images");
    let copied = |count| support::pass_line("INFO", "ok", count, "copie_images");
    assert_eq!(capture.passes(), [failed.clone(), copied(20), failed, copied(1)]);
    assert_eq!(pause.asked, [Duration::ZERO, limits::RENDER_JOB_INTERVAL]);
    Ok(())
}

#[tokio::test]
async fn ac_p4_t1e_outage_logged_and_retried_after_the_pause() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    images(&pool, 1).await?;
    let (dir, blobs) = (dir("log")?, FsBlobStore::open(&dir("log-blobs")?)?);
    let (capture, _guard) = support::Capture::install();
    let mut pause = Pauses { asked: Vec::new(), last: 1 };
    jobs::render::run(&pool, &blobs, &dir.join("absent"), &testkit::FakeClock::new(now()?), &mut pause).await;
    assert_eq!(capture.passes(), [support::pass_line("WARN", "failed", 0, "copie_images")]);
    assert_eq!(pause.asked, [limits::RENDER_JOB_INTERVAL]);
    Ok(())
}

/// La purge horaire efface les images que rien ne cite et les compte dans sa ligne.
#[tokio::test]
async fn ac_p4_t1e_unused_images_purged_by_the_hourly_task() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    images(&pool, 2).await?;
    let blobs = FsBlobStore::open(&dir("purge-blobs")?)?;
    // Envoyées à l'heure de la base : un an plus tard, elles sont dues.
    let micros = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_micros();
    let later = Timestamp::from_unix_micros(i64::try_from(micros)?)?.checked_add(Duration::from_hours(365 * 24))?;
    let (capture, _guard) = support::Capture::install();
    let mut pause = Pauses { asked: Vec::new(), last: 1 };
    jobs::attachments::run(&pool, &blobs, &testkit::FakeClock::new(later), &mut pause).await;
    assert_eq!(capture.passes(), [support::pass_line("INFO", "ok", 2, "purge_pieces_jointes")]);
    assert_eq!(states(&pool).await?, []);
    Ok(())
}
