//! Purge des pièces jointes (P1-T7a) : passé la durée réglée (90 jours après la réception, sans réglage), le contenu est supprimé du stockage ; la ligne
//! (nom, taille) reste pour afficher « pièce jointe expirée ». Le message, son texte et la copie brute ne sont pas
//! touchés. Les journaux ne citent que le nombre de fichiers.

use domain::limits;
use domain::ports::Clock;
use domain::ports::{BlobError, BlobStore, RawSha256};
use domain::timestamp::Timestamp;
use store::article_images;
use store::attachments::{self, Expired};
use store::conversation::RepoError;
use store::reply_files;

use crate::pass_log::{self, Task};
use crate::reception::Pause;

#[derive(Debug, thiserror::Error)]
pub enum PurgeError {
    #[error(transparent)]
    Blob(#[from] BlobError),
    #[error(transparent)]
    Store(#[from] RepoError),
}

/// Purge au plus `ATTACHMENT_PURGE_BATCH_MAX` pièces expirées à `now` et renvoie leur nombre. Chaque pièce est traitée
/// sous le verrou de son contenu (`store::attachments::purge_one`) : le contenu est supprimé avant que la ligne soit
/// marquée, dans une transaction. Un contenu encore référencé par une autre pièce pas encore purgée, ou copie brute d'un email, reste
/// sur le disque. Une pièce en erreur est journalisée et la suivante est tentée : la purge ne se bloque pas sur elle.
pub async fn purge_batch<B: BlobStore + Clone + Send + 'static>(
    pool: &sqlx::PgPool,
    blobs: &B,
    now: Timestamp,
) -> Result<usize, PurgeError> {
    let mut purged = 0;
    for file in attachments::due(pool, now, limits::ATTACHMENT_PURGE_BATCH_MAX).await? {
        // La copie reconstruite part d'abord (sous son propre verrou) ; si l'original échoue ensuite, la ligne reste à purger.
        if let Some(copy) = file.rendered {
            let removed = attachments::purge_rendered_one(pool, &file, now, async || {
                remove_sha(blobs, copy).await.map_err(PurgeError::from)
            })
            .await;
            if let Err(error) = removed {
                tracing::warn!(%error, "copie d'une pièce expirée non purgée, nouvel essai au prochain passage");
                continue;
            }
        }
        match attachments::purge_one(pool, &file, now, async || remove(blobs, &file).await.map_err(PurgeError::from))
            .await
        {
            Ok(()) => purged += 1,
            Err(PurgeError::Store(error)) if error.is_outage() => return Err(error.into()),
            Err(error) => tracing::warn!(%error, "pièce jointe expirée non purgée, nouvel essai au prochain passage"),
        }
    }
    Ok(purged)
}

/// Fichiers joints aux réponses (P1-T7d2) : efface les brouillons jamais envoyés après `REPLY_FILE_DRAFT_RETENTION`,
/// puis vérifie au plus `ATTACHMENT_PURGE_BATCH_MAX` contenus dus (brouillons effacés, retraits, effacements en
/// cascade, contenus rangés sans ligne) : chacun est supprimé s'il ne sert plus. Rend le nombre de contenus vérifiés.
/// Un contenu en erreur est journalisé (sans empreinte) et repris au passage suivant ; une base injoignable arrête le
/// passage dès la lecture des contenus dus.
pub async fn purge_reply_files<B: BlobStore + Clone + Send + 'static>(
    pool: &sqlx::PgPool,
    blobs: &B,
    now: Timestamp,
) -> Result<usize, PurgeError> {
    reply_files::expire_drafts(pool, now).await?;
    let mut checked = 0;
    for cleanup in reply_files::due_cleanups(pool, now).await? {
        // Une vérification en échec reste due : elle est reprise au passage suivant, les autres continuent.
        match reply_files::clean_one(pool, &cleanup, async |sha| remove_sha(blobs, sha).await.map_err(PurgeError::from))
            .await
        {
            Ok(()) => checked += 1,
            Err(error) => {
                tracing::warn!(%error, "contenu d'un fichier joint non vérifié, nouvel essai au prochain passage")
            }
        }
    }
    Ok(checked)
}

async fn remove<B: BlobStore + Clone + Send + 'static>(blobs: &B, file: &Expired) -> Result<(), BlobError> {
    remove_sha(blobs, file.sha).await
}

async fn remove_sha<B: BlobStore + Clone + Send + 'static>(blobs: &B, sha: RawSha256) -> Result<(), BlobError> {
    let blobs = blobs.clone();
    tokio::task::spawn_blocking(move || blobs.delete(sha)).await.unwrap_or(Err(BlobError::Unavailable))
}

/// Un passage par `ATTACHMENT_PURGE_INTERVAL` (sans pause, tant que le lot est plein), jusqu'à l'arrêt.
pub async fn run<B, C, P>(pool: &sqlx::PgPool, blobs: &B, clock: &C, pause: &mut P)
where
    B: BlobStore + Clone + Send + 'static,
    C: Clock,
    P: Pause,
{
    loop {
        let now = clock.now();
        let (timed, purged) = pass_log::watch(Task::AttachmentPurge, async {
            let count = purge_batch(pool, blobs, now).await?;
            let files = purge_reply_files(pool, blobs, now).await?;
            // Images du centre d'aide que rien ne cite (P4-T1e) : un lot par passage, sans fichier sur le disque.
            // Un échec se dit à part : il ne cache ni le compte des pièces purgées, ni un lot plein à poursuivre.
            let images = article_images::purge_unused(pool, now).await.unwrap_or_else(|error| {
                tracing::warn!(%error, "purge des images du centre d'aide interrompue, nouvel essai au prochain passage");
                0
            });
            Ok::<_, PurgeError>((count, pass_log::count(files).saturating_add(images)))
        })
        .await;
        let full = match purged {
            Ok((count, others)) => {
                timed.done(pass_log::count(count).saturating_add(others));
                // Seules les pièces reçues relancent un passage sans pause : le reste attend le suivant.
                count >= usize::from(limits::ATTACHMENT_PURGE_BATCH_MAX)
            }
            Err(error) => {
                tracing::warn!(%error, "purge des pièces jointes interrompue, nouvel essai");
                timed.failed(0);
                false
            }
        };
        let delay = if full { std::time::Duration::ZERO } else { limits::ATTACHMENT_PURGE_INTERVAL };
        if !pause.pause(delay).await {
            return;
        }
    }
}
