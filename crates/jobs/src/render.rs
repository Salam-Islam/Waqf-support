//! Copie reconstruite des images reçues (P1-T7b2b) : pour chaque image rangée, `app` dépose une requête dans le dossier
//! d'échange du service `render` (sans réseau, T7b2a), attend sa réponse, range la copie PNG et marque la pièce `clean`.
//! Image illisible ou réponse suspecte : `error`, sans relance ; requête prise sans réponse ou contenu absent : trois
//! essais. Un service arrêté ou un stockage en panne ne condamne aucune image : l'essai n'est pas compté et le passage
//! est en erreur. Le service est tenu pour hostile : sa réponse
//! n'est lue que si c'est un fichier ordinaire (jamais un lien) de taille bornée qui commence comme un PNG. Sa vignette
//! (audit du 22 déc. 2026, R3) est lue avec les mêmes précautions ; absente ou suspecte, elle est ignorée. Les journaux
//! ne citent ni nom de fichier ni contenu.

use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use domain::attachment::FileKind;
use domain::limits;
use domain::ports::{BlobError, BlobStore, Clock};
use domain::timestamp::Timestamp;
use store::attachments::{self, PendingImage};
use store::conversation::RepoError;

use crate::article_images;
use crate::pass_log::{self, Task};
use crate::reception::Pause;

#[derive(Debug, thiserror::Error)]
pub enum RenderJobError {
    #[error(transparent)]
    Blob(#[from] BlobError),
    #[error(transparent)]
    Store(#[from] RepoError),
    /// Requête encore là à l'échéance : le service ne l'a jamais prise. Aucune image n'est en cause.
    #[error("service de copie des images arrêté")]
    ServiceDown,
    #[error("dossier d'échange des images absent ou plein")]
    NotPosted,
}

impl RenderJobError {
    /// Panne du stockage ou du dossier d'échange : l'image n'y est pour rien.
    fn storage_outage(&self) -> bool {
        matches!(self, Self::NotPosted | Self::Blob(BlobError::Unavailable))
    }
}

/// `O_NONBLOCK` (Linux, x86_64 et aarch64) : l'ouverture d'un tube nommé que le service aurait déposé ne bloque jamais.
const O_NONBLOCK: i32 = 0o4000;

pub(crate) enum Answer {
    Copy {
        png: Vec<u8>,
        thumbnail: Option<Vec<u8>>,
    },
    /// Réponse d'erreur ou suspecte : définitif.
    Refused,
    /// Requête prise sans réponse à temps : l'image sera retentée (`RENDER_MAX_ATTEMPTS`).
    Silent,
    /// Requête jamais prise : le service est arrêté.
    NotTaken,
    /// Requête non déposée : dossier d'échange absent ou plein.
    NotPosted,
}

/// Lit une réponse du service : fichier ordinaire (même inode que `symlink_metadata`), de `limit` octets au plus, qui
/// commence comme une image du format `kind`.
fn read_image(path: &Path, limit: usize, kind: FileKind) -> Option<Vec<u8>> {
    // Type contrôlé avant l'ouverture (jamais un tube, un lien ou un dossier), puis l'inode ouvert est comparé.
    let on_disk = fs::symlink_metadata(path).ok()?;
    if !on_disk.is_file() {
        return None;
    }
    let mut file = fs::OpenOptions::new().read(true).custom_flags(O_NONBLOCK).open(path).ok()?;
    let opened = file.metadata().ok()?;
    if (opened.is_file(), opened.ino(), opened.dev()) != (true, on_disk.ino(), on_disk.dev()) {
        return None;
    }
    let mut content = Vec::new();
    (&mut file).take(limit as u64 + 1).read_to_end(&mut content).ok()?;
    (content.len() <= limit && FileKind::sniff(&content) == kind).then_some(content)
}

/// Retire un fichier (ou un lien, jamais sa cible) : sans effet sur un dossier.
fn remove(path: &Path) {
    if fs::symlink_metadata(path).is_ok_and(|m| !m.is_dir()) {
        let _ = fs::remove_file(path);
    }
}

/// Réponses restées dans le dossier (arrivées après l'attente) : retirées avant chaque passage, où rien n'est en cours.
fn sweep(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten().take(limits::RENDER_EXCHANGE_MAX_SCAN) {
        let name = entry.file_name();
        if matches!(name.to_str().and_then(|n| n.rsplit_once('.')), Some((_, "png" | "thumb" | "err" | "part"))) {
            remove(&entry.path());
        }
    }
}

/// Dépose la requête (écrite sous un nom que le service ignore, puis renommée) et attend la réponse.
pub(crate) fn exchange(dir: &Path, id: &str, content: &[u8], deadline: Duration) -> Answer {
    let (part, request) = (dir.join(format!("{id}.part")), dir.join(format!("{id}.req")));
    let written =
        fs::OpenOptions::new().write(true).create_new(true).open(&part).and_then(|mut f| f.write_all(content));
    if written.and_then(|()| fs::rename(&part, &request)).is_err() {
        remove(&part);
        return Answer::NotPosted;
    }
    let [png, thumb, err] = ["png", "thumb", "err"].map(|extension| dir.join(format!("{id}.{extension}")));
    let start = Instant::now();
    loop {
        if fs::symlink_metadata(&png).is_ok() {
            // La vignette est écrite avant la copie : si elle manque ici, elle ne viendra pas.
            let thumbnail = read_image(&thumb, limits::RENDER_THUMBNAIL_MAX_BYTES, FileKind::Jpeg);
            let copy = read_image(&png, limits::RENDER_ANSWER_MAX_BYTES, FileKind::Png);
            remove(&thumb);
            remove(&png);
            return copy.map_or(Answer::Refused, |png| Answer::Copy { png, thumbnail });
        }
        if fs::symlink_metadata(&err).is_ok() {
            remove(&thumb);
            remove(&err);
            return Answer::Refused;
        }
        if start.elapsed() >= deadline {
            // Plus personne n'attend : la requête ne doit pas être traitée plus tard. Encore là, elle n'a jamais été prise
            // (le service la renomme en la prenant) : c'est lui qui est arrêté, pas l'image qui est en cause.
            return if fs::remove_file(&request).is_ok() { Answer::NotTaken } else { Answer::Silent };
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

pub(crate) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    tokio::task::spawn_blocking(work).await.ok()
}

/// Vrai si l'image a eu une suite ; faux si son contenu n'est pas (encore) rangé.
async fn render_one<B: BlobStore + Clone + Send + 'static>(
    pool: &sqlx::PgPool,
    blobs: &B,
    dir: &Path,
    image: &PendingImage,
    now: Timestamp,
    deadline: Duration,
) -> Result<bool, RenderJobError> {
    let (store, sha) = (blobs.clone(), image.sha);
    let content = blocking(move || store.get(sha)).await.unwrap_or(Err(BlobError::Unavailable))?;
    let Some(content) = content else {
        // Les contenus sont rangés après le COMMIT du message (`processing`) : celui-ci peut arriver d'ici au prochain essai.
        attachments::note_attempt(pool, &image.id).await?;
        return Ok(false);
    };
    // Un identifiant par tentative : le service jette toute demande dont l'identifiant a déjà servi.
    let id = format!("{}-{:x}", image.id, now.as_unix_micros().unsigned_abs());
    let dir: PathBuf = dir.to_path_buf();
    let answer = blocking(move || exchange(&dir, &id, &content, deadline)).await.unwrap_or(Answer::Silent);
    let (png, thumbnail) = match answer {
        Answer::Copy { png, thumbnail } => (png, thumbnail),
        Answer::Refused => return Ok(attachments::set_error(pool, &image.id).await.map(|()| true)?),
        Answer::Silent => return Ok(attachments::note_attempt(pool, &image.id).await.map(|()| true)?),
        Answer::NotTaken => return Err(RenderJobError::ServiceDown),
        Answer::NotPosted => return Err(RenderJobError::NotPosted),
    };
    let copy = store::blobs::sha256(&png);
    let store = blobs.clone();
    attachments::set_rendered(pool, &image.id, copy, thumbnail.as_deref(), now, async || {
        match blocking(move || store.put(&png)).await.unwrap_or(Err(BlobError::Unavailable))? {
            stored if stored == copy => Ok(()),
            _ => Err(RenderJobError::Blob(BlobError::Unavailable)),
        }
    })
    .await?;
    Ok(true)
}

/// Traite au plus `RENDER_BATCH_MAX` images en attente, une à la fois, et renvoie leur nombre. Service arrêté : le passage
/// s'arrête là. Stockage en panne : l'image reste en attente sans essai compté, la suivante est tentée, et le passage
/// finit en erreur.
/// `tried` : images déjà essayées dans ce tour de la file, pas reprises avant sa fin : des images que le stockage ne sait
/// pas lire, jamais comptées, ne retiennent pas les autres. Vidé quand la file est finie.
/// Des images lentes n'occupent pas tout un lot : après `deadline`, le passage s'arrête et la file est relue, pour qu'une
/// image arrivée entre-temps passe à son tour.
/// `stop`, lu avant chaque image : l'arrêt demandé laisse finir la copie en cours et n'en demande pas d'autre.
pub async fn render_batch<B: BlobStore + Clone + Send + 'static>(
    pool: &sqlx::PgPool,
    blobs: &B,
    dir: &Path,
    now: Timestamp,
    deadline: Duration,
    tried: &mut Vec<String>,
    stop: impl Fn() -> bool,
) -> Result<usize, RenderJobError> {
    // Avant tout : rien n'est en cours, les réponses arrivées trop tard (ou laissées par un plantage) sont retirées.
    let swept = dir.to_path_buf();
    blocking(move || sweep(&swept)).await;
    let images = attachments::pending_images(pool, now, tried, limits::RENDER_BATCH_MAX).await?;
    let mut handled = 0;
    let mut outage = None;
    let start = Instant::now();
    let mut cut = false;
    for image in &images {
        cut = start.elapsed() >= deadline;
        if cut || stop() {
            break;
        }
        match render_one(pool, blobs, dir, image, now, deadline).await {
            Ok(true) => handled += 1,
            Ok(false) => {}
            Err(RenderJobError::ServiceDown) => return Err(RenderJobError::ServiceDown),
            Err(RenderJobError::Store(error)) if error.is_outage() => return Err(error.into()),
            // Verrou ou délai : cette image attend le prochain passage sans essai compté, les suivantes sont tentées.
            Err(RenderJobError::Store(error)) if error.is_contention() => {
                tracing::warn!(%error, "copie d'une image gênée par un verrou ou un délai, nouvel essai au prochain passage");
            }
            Err(error) if error.storage_outage() => outage = Some(error),
            Err(error) => {
                // Contenu abîmé ou refus de la base : compté, pour qu'une image qui échoue toujours ne bloque pas la file.
                tracing::warn!(%error, "copie d'une image non faite, nouvel essai au prochain passage");
                attachments::note_attempt(pool, &image.id).await?;
            }
        }
        tried.push(image.id.clone());
    }
    // Lot plein ou écourté : il en reste peut-être. Sinon, la file est finie : le tour suivant reprend tout.
    let finished = !cut && images.len() < usize::from(limits::RENDER_BATCH_MAX);
    if finished || tried.len() >= limits::RENDER_CYCLE_MAX {
        tried.clear();
    }
    outage.map_or(Ok(handled), Err)
}

/// Un passage par `RENDER_JOB_INTERVAL` (sans pause tant que la file n'est pas finie), jusqu'à l'arrêt. Les images du
/// centre d'aide suivent chaque lot, même en erreur : une seule tâche occupe le dossier d'échange.
pub async fn run<B, C, P>(pool: &sqlx::PgPool, blobs: &B, dir: &Path, clock: &C, pause: &mut P)
where
    B: BlobStore + Clone + Send + 'static,
    C: Clock,
    P: Pause,
{
    let mut tried = Vec::new();
    loop {
        let (now, deadline) = (clock.now(), limits::RENDER_REQUEST_DEADLINE);
        let batch = render_batch(pool, blobs, dir, now, deadline, &mut tried, || pause.stopping());
        let (timed, handled) = pass_log::watch(Task::ImageCopy, batch).await;
        let more = match handled {
            Ok(count) => {
                timed.done(pass_log::count(count));
                !tried.is_empty()
            }
            Err(error) => {
                tracing::warn!(%error, "copie des images interrompue, nouvel essai");
                timed.failed(0);
                false
            }
        };
        let more = article_images::pass(pool, dir, now, || pause.stopping()).await || more;
        let delay = if more { Duration::ZERO } else { limits::RENDER_JOB_INTERVAL };
        if !pause.pause(delay).await {
            return;
        }
    }
}
