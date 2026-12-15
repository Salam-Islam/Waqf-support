//! Purge des pièces jointes (P1-T7a) : 90 jours après la réception, le contenu est supprimé du stockage ; la ligne
//! (nom, taille) reste pour afficher « pièce jointe expirée ». Le message, son texte et la copie brute ne sont pas
//! touchés. Les journaux ne citent que le nombre de fichiers.

use domain::limits;
use domain::ports::Clock;
use domain::ports::{BlobError, BlobStore, RawSha256};
use domain::timestamp::Timestamp;
use store::attachments::{self, Expired};
use store::conversation::RepoError;

use crate::pass_log;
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
/// marquée, dans une transaction. Un contenu encore référencé par une pièce non expirée, ou copie brute d'un email, reste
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
            let removed = attachments::purge_rendered_one(pool, &file, async || {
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
        let timed = pass_log::start("purge_pieces_jointes");
        let full = match purge_batch(pool, blobs, clock.now()).await {
            Ok(count) => {
                timed.done(pass_log::count(count));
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
