//! Dossier d'échange entre `app` et le service `render`, qui n'a aucun réseau (P1-T7b2a). Une requête est un fichier
//! `<id>.req` (les octets de la pièce jointe), déposé par `app` ; la réponse est `<id>.png` (la copie) ou `<id>.err`
//! (`unsupported`, `too_large` ou `corrupt` : un code, jamais du contenu). `app` lit puis supprime la réponse.
//! Le service marque la requête en cours `<id>.processing` : un fichier qui y reste après un arrêt du processus
//! (mémoire épuisée, plantage, délai dépassé) est une image illisible, jamais rejouée.

use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::mpsc;
use std::thread;

use domain::attachment::FileKind;
use domain::limits;

use crate::{RenderError, render_image};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ExchangeError {
    #[error("erreur de fichier : {0:?}")]
    Io(std::io::ErrorKind),
    /// Le traitement a dépassé son délai : le processus doit s'arrêter (le fil de travail ne peut pas être tué).
    #[error("délai dépassé")]
    TimedOut,
    /// Le fil de travail s'est arrêté sans réponse (plantage du décodeur).
    #[error("traitement interrompu")]
    WorkerDied,
}

impl From<std::io::Error> for ExchangeError {
    fn from(error: std::io::Error) -> Self {
        ExchangeError::Io(error.kind())
    }
}

/// Identifiant admis dans un nom de fichier : minuscules, chiffres et tirets, 1 à 64 caractères. Rien d'autre
/// (ni `/`, ni `.`) : le nom ne peut pas sortir du dossier.
pub fn is_valid_id(id: &str) -> bool {
    (1..=limits::RENDER_ID_MAX_CHARS).contains(&id.len())
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Exécute `work` dans un fil avec un délai. Le fil lancé n'est pas arrêtable : à `TimedOut`, l'appelant quitte le processus.
pub fn with_deadline<T: Send + 'static>(
    deadline: std::time::Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ExchangeError> {
    let (sender, receiver) = mpsc::channel();
    // Pile large : le décodage d'images imbriquées ne doit pas dépendre des 2 Mio par défaut.
    thread::Builder::new().stack_size(16 * 1024 * 1024).spawn(move || {
        let _ = sender.send(work());
    })?;
    receiver.recv_timeout(deadline).map_err(|e| match e {
        mpsc::RecvTimeoutError::Timeout => ExchangeError::TimedOut,
        mpsc::RecvTimeoutError::Disconnected => ExchangeError::WorkerDied,
    })
}

/// Fichiers `<id>.<extension>` du dossier : au plus `RENDER_EXCHANGE_MAX_ENTRIES` examinés, noms invalides ignorés.
fn entries(dir: &Path, extension: &str) -> Result<Vec<String>, ExchangeError> {
    let mut ids = Vec::new();
    for entry in fs::read_dir(dir)?.take(limits::RENDER_EXCHANGE_MAX_ENTRIES) {
        let name = entry?.file_name();
        let Some((id, ext)) = name.to_str().and_then(|n| n.split_once('.')) else { continue };
        if ext == extension && is_valid_id(id) {
            ids.push(id.to_owned());
        }
    }
    ids.sort();
    Ok(ids)
}

fn answer(dir: &Path, id: &str, extension: &str, body: &[u8]) -> Result<(), ExchangeError> {
    // Écrit sous un nom ignoré puis renommé : `app` ne lit jamais une réponse à moitié écrite.
    let temporary = dir.join(format!("{id}.tmp"));
    fs::write(&temporary, body)?;
    fs::rename(&temporary, dir.join(format!("{id}.{extension}")))?;
    Ok(())
}

fn refuse(dir: &Path, id: &str, error: RenderError) -> Result<(), ExchangeError> {
    let code = match error {
        RenderError::Unsupported => "unsupported",
        RenderError::TooLarge => "too_large",
        RenderError::Corrupt => "corrupt",
    };
    answer(dir, id, "err", code.as_bytes())
}

/// Au démarrage : toute requête restée en cours est une image illisible. Les fichiers temporaires sont supprimés.
pub fn recover(dir: &Path) -> Result<(), ExchangeError> {
    for id in entries(dir, "processing")? {
        let work = dir.join(format!("{id}.processing"));
        let answered = dir.join(format!("{id}.png")).exists() || dir.join(format!("{id}.err")).exists();
        if !answered {
            refuse(dir, &id, RenderError::Corrupt)?;
        }
        fs::remove_file(work)?;
    }
    for id in entries(dir, "tmp")? {
        fs::remove_file(dir.join(format!("{id}.tmp")))?;
    }
    Ok(())
}

/// Lit la requête déjà marquée en cours : un fichier ordinaire de `MAX_RAW_EMAIL_BYTES` au plus.
fn read_request(work: &Path) -> Result<Result<Vec<u8>, RenderError>, ExchangeError> {
    if !fs::symlink_metadata(work)?.is_file() {
        return Ok(Err(RenderError::Corrupt));
    }
    let limit = limits::MAX_RAW_EMAIL_BYTES as u64;
    let mut content = Vec::new();
    fs::File::open(work)?.take(limit + 1).read_to_end(&mut content)?;
    Ok(if content.len() as u64 > limit { Err(RenderError::TooLarge) } else { Ok(content) })
}

fn handle(dir: &Path, id: &str) -> Result<(), ExchangeError> {
    let work = dir.join(format!("{id}.processing"));
    // Le renommage déplace le fichier (ou le lien, jamais sa cible) : le contrôle porte sur `work`.
    fs::rename(dir.join(format!("{id}.req")), &work)?;
    let outcome = match read_request(&work)? {
        Err(error) => Err(error),
        Ok(content) => {
            match with_deadline(limits::RENDER_TIMEOUT, move || render_image(&content, FileKind::sniff(&content))) {
                Ok(result) => result,
                Err(ExchangeError::WorkerDied) => Err(RenderError::Corrupt),
                Err(other) => return Err(other),
            }
        }
    };
    match outcome {
        Ok(rendered) => answer(dir, id, "png", &rendered.png)?,
        Err(error) => refuse(dir, id, error)?,
    }
    fs::remove_file(work)?;
    Ok(())
}

/// Traite les requêtes en attente, une à la fois ; renvoie leur nombre. Un dossier nommé `<id>.req` est ignoré.
pub fn serve_pending(dir: &Path) -> Result<usize, ExchangeError> {
    let mut served = 0;
    for id in entries(dir, "req")? {
        if fs::symlink_metadata(dir.join(format!("{id}.req")))?.is_dir() {
            continue;
        }
        handle(dir, &id)?;
        served += 1;
    }
    Ok(served)
}
