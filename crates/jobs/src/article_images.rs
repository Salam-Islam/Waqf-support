//! Copie des images du centre d'aide (P4-T1e) : même service `render`, même dossier d'échange et mêmes contrôles que les
//! pièces jointes (`jobs::render`), qui appelle ce passage après chaque lot. Seules la file et la base changent
//! (`store::article_images`). Service arrêté ou dossier plein : aucune image n'est en cause, le passage s'arrête.

use std::path::Path;
use std::time::{Duration, Instant};

use domain::article_image::{ImageCopy, Refusal};
use domain::timestamp::Timestamp;
use domain::{ArticleImageId, limits};
use store::article_images as store_images;

use crate::pass_log::{self, Task};
use crate::render::{Answer, RenderJobError, blocking, exchange};

/// Fait copier au plus `RENDER_BATCH_MAX` images, une à la fois ; rend leur nombre, et vrai s'il en reste peut-être.
/// Après `deadline`, le reste attend : les pièces jointes repassent d'abord. `stop` est lu avant chaque image.
pub async fn copy_batch(
    pool: &sqlx::PgPool,
    dir: &Path,
    now: Timestamp,
    deadline: Duration,
    stop: impl Fn() -> bool,
) -> Result<(usize, bool), RenderJobError> {
    let images = store_images::pending(pool).await?;
    let start = Instant::now();
    let mut handled = 0;
    for image in &images {
        if stop() || start.elapsed() >= deadline {
            return Ok((handled, handled > 0));
        }
        match copy_one(pool, dir, *image, now, deadline).await {
            Ok(()) => handled += 1,
            Err(RenderJobError::Store(error)) if error.is_contention() => {
                tracing::warn!(%error, "copie d'une image du centre d'aide gênée par un verrou ou un délai, nouvel essai au prochain passage");
            }
            Err(RenderJobError::Store(error)) if !error.is_outage() => {
                // Refus de la base : compté, pour qu'une image qui échoue toujours ne bloque pas la file.
                tracing::warn!(%error, "copie d'une image du centre d'aide non gardée, nouvel essai au prochain passage");
                store_images::note_attempt(pool, *image, now).await?;
            }
            Err(error) => return Err(error),
        }
    }
    Ok((handled, handled == usize::from(limits::RENDER_BATCH_MAX)))
}

async fn copy_one(
    pool: &sqlx::PgPool,
    dir: &Path,
    image: ArticleImageId,
    now: Timestamp,
    deadline: Duration,
) -> Result<(), RenderJobError> {
    // Effacée ou traitée depuis la lecture de la file : plus rien à faire.
    let Some(source) = store_images::source(pool, image).await? else { return Ok(()) };
    // Un identifiant par essai : le service jette toute demande dont l'identifiant a déjà servi.
    let id = format!("{}-{:x}", image.as_uuid(), now.as_unix_micros().unsigned_abs());
    let dir = dir.to_path_buf();
    let outcome = match blocking(move || exchange(&dir, &id, &source, deadline)).await.unwrap_or(Answer::Silent) {
        Answer::Copy { png, .. } => ImageCopy::parse(png),
        Answer::Refused => Err(Refusal::Unreadable),
        Answer::Silent => return Ok(store_images::note_attempt(pool, image, now).await?),
        Answer::NotTaken => return Err(RenderJobError::ServiceDown),
        Answer::NotPosted => return Err(RenderJobError::NotPosted),
    };
    Ok(store_images::settle(pool, image, &outcome, now).await?)
}

/// Un lot et sa ligne « passage » ; vrai s'il en reste peut-être. Une panne ici n'arrête pas les pièces jointes.
pub(crate) async fn pass(pool: &sqlx::PgPool, dir: &Path, now: Timestamp, stop: impl Fn() -> bool) -> bool {
    let batch = copy_batch(pool, dir, now, limits::RENDER_REQUEST_DEADLINE, stop);
    let (timed, copied) = pass_log::watch(Task::ImageCopy, batch).await;
    match copied {
        Ok((count, more)) => {
            timed.done(pass_log::count(count));
            more
        }
        Err(error) => {
            tracing::warn!(%error, "copie des images du centre d'aide interrompue, nouvel essai");
            timed.failed(0);
            false
        }
    }
}
