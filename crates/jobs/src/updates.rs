//! Versions plus récentes, dans un cluster (P2-T53e). L'application n'y sort pas vers le Web et aucune minuterie de serveur n'y passe : un
//! pod à part dépose chaque jour la liste des versions dans un fichier. Elle est lue ici, puis traitée comme sur une machine
//! (`app update-seen`) : montrée à l'écran, et dite une fois aux propriétaires. Rien ne s'installe.

use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use domain::ports::Clock;
use domain::updates::{ListError, Release, read_list};
use domain::{Timestamp, limits};
use sqlx::PgPool;
use store::conversation::RepoError;
use store::service_settings::updates;

use crate::reception::Pause;
use crate::supervise::every;

/// `O_NONBLOCK` de Linux.
const OPEN_WITHOUT_WAITING: i32 = 0o4000;

#[derive(Debug, thiserror::Error)]
pub enum CheckError {
    #[error("fichier des versions illisible : {0}")]
    File(#[from] io::Error),
    #[error("fichier des versions trop grand, ou pas un fichier")]
    Shape,
    #[error(transparent)]
    List(#[from] ListError),
    #[error(transparent)]
    Repo(#[from] RepoError),
}

/// Un regard au fichier par `UPDATE_LIST_INTERVAL`, jusqu'à l'arrêt.
pub async fn run<C: Clock, P: Pause>(pool: &PgPool, path: &Path, running: Option<Release>, clock: &C, pause: &mut P) {
    every(pause, limits::UPDATE_LIST_INTERVAL, || async {
        match pass(pool, path, running, clock.now()).await {
            Ok(true) => tracing::info!("liste des versions lue"),
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, "liste des versions pas lue, nouvel essai au prochain passage"),
        }
    })
    .await;
}

/// Lit le fichier s'il est plus récent que la dernière vérification connue. Rend `true` s'il a été lu.
pub async fn pass(pool: &PgPool, path: &Path, running: Option<Release>, now: Timestamp) -> Result<bool, CheckError> {
    let owned = path.to_owned();
    let read = tokio::task::spawn_blocking(move || read(owned)).await.map_err(io::Error::other)?;
    let Some((written, text)) = read? else { return Ok(false) };
    let mut conn = pool.acquire().await.map_err(RepoError::from)?;
    let checked = updates::seen(&mut conn).await?.checked_at;
    // Trop vieux : la vérification ne passe plus. Le lire dirait le contraire (base restaurée).
    let age = now.as_unix_micros().saturating_sub(written.as_unix_micros());
    let late = u128::try_from(age).is_ok_and(|age| age > limits::UPDATE_CHECK_LATE_AFTER.as_micros());
    if late || checked.is_some_and(|checked| checked >= written) {
        return Ok(false);
    }
    updates::record(&mut conn, read_list(&text, running)?, now).await?;
    Ok(true)
}

/// `None` : aucune vérification n'a encore eu lieu.
fn read(path: PathBuf) -> Result<Option<(Timestamp, String)>, CheckError> {
    // L'autre pod écrit dans ce dossier : ni lien, ni tube, ni fichier sans fin.
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
        Ok(meta) if !meta.is_file() => return Err(CheckError::Shape),
        Ok(_) => {}
    }
    // Remplacé entre-temps : c'est le fichier ouvert qui est contrôlé et daté, sans attendre s'il est devenu un tube.
    let file = fs::File::options().read(true).custom_flags(OPEN_WITHOUT_WAITING).open(&path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(CheckError::Shape);
    }
    let since = meta.modified()?.duration_since(UNIX_EPOCH).map_err(io::Error::other)?;
    let written = i64::try_from(since.as_micros()).ok().and_then(|at| Timestamp::from_unix_micros(at).ok());
    let written = written.ok_or(CheckError::Shape)?;
    let mut text = String::new();
    file.take(limits::UPDATE_LIST_MAX_BYTES.saturating_add(1)).read_to_string(&mut text)?;
    if u64::try_from(text.len()).is_ok_and(|len| len > limits::UPDATE_LIST_MAX_BYTES) {
        return Err(CheckError::Shape);
    }
    Ok(Some((written, text)))
}
