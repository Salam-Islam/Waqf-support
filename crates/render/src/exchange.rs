//! Dossier d'échange entre `app` et le service `render`, qui n'a aucun réseau (P1-T7b2a). Une requête est un fichier
//! `<id>.req` (les octets de la pièce jointe), déposé par `app` ; la réponse est `<id>.thumb` (la vignette) puis `<id>.png` (la copie), ou `<id>.err`
//! (`unsupported`, `too_large` ou `corrupt` : un code, jamais du contenu). `app` lit puis supprime la réponse.
//! Le service marque la requête en cours `<id>.processing` : un fichier qui y reste après un arrêt du processus
//! (mémoire épuisée, plantage, délai dépassé) est une image illisible, jamais rejouée.

use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use domain::attachment::FileKind;
use domain::limits;

use crate::{RenderError, Rendered, render_image};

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
    deadline: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ExchangeError> {
    let (sender, receiver) = mpsc::channel();
    // Pile large : le décodage d'images imbriquées ne doit pas dépendre des 2 Mio par défaut.
    thread::Builder::new().stack_size(limits::RENDER_WORKER_STACK_BYTES).spawn(move || {
        let _ = sender.send(work());
    })?;
    receiver.recv_timeout(deadline).map_err(|e| match e {
        mpsc::RecvTimeoutError::Timeout => ExchangeError::TimedOut,
        mpsc::RecvTimeoutError::Disconnected => ExchangeError::WorkerDied,
    })
}

/// Fichiers `<id>.<extension>` du dossier : au plus `RENDER_EXCHANGE_MAX_SCAN` entrées parcourues, au plus
/// `RENDER_EXCHANGE_MAX_ENTRIES` retenues ; noms invalides ignorés.
fn entries(dir: &Path, extension: &str) -> Result<Vec<String>, ExchangeError> {
    let mut ids = Vec::new();
    for entry in fs::read_dir(dir)?.take(limits::RENDER_EXCHANGE_MAX_SCAN) {
        let name = entry?.file_name();
        let Some((id, ext)) = name.to_str().and_then(|n| n.split_once('.')) else { continue };
        if ext == extension && is_valid_id(id) {
            ids.push(id.to_owned());
        }
    }
    ids.sort();
    ids.truncate(limits::RENDER_EXCHANGE_MAX_ENTRIES);
    Ok(ids)
}

/// Supprime un fichier, un lien (jamais sa cible) ou un dossier ; une erreur est sans suite (rien n'est rejoué).
fn discard(path: &Path) {
    let is_dir = fs::symlink_metadata(path).map(|m| m.is_dir()).unwrap_or(false);
    let _ = if is_dir { fs::remove_dir_all(path) } else { fs::remove_file(path) };
}

fn answer(dir: &Path, id: &str, extension: &str, body: &[u8]) -> Result<(), ExchangeError> {
    // Écrit sous un nom ignoré puis renommé : `app` ne lit jamais une réponse à moitié écrite. `create_new` ne suit
    // jamais un lien déposé à cet endroit.
    let temporary = dir.join(format!("{id}.tmp"));
    discard(&temporary);
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
    if let Err(error) = file.write_all(body) {
        discard(&temporary);
        return Err(error.into());
    }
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

fn answered(dir: &Path, id: &str) -> bool {
    ["png", "err"].iter().any(|e| dir.join(format!("{id}.{e}")).exists())
}

/// Demande d'arrêt (P2-T53). Premier processus de son conteneur, le service ne reçoit pas SIGTERM : sans elle, un cluster
/// attendrait le délai d'arrêt entier (5 min) à chaque mise à jour, site coupé.
const STOP: &str = "stop";

/// Demande au service qui lit ce dossier de s'arrêter après la requête en cours.
pub fn ask_stop(dir: &Path) -> Result<(), ExchangeError> {
    fs::File::create(dir.join(STOP))?;
    Ok(())
}

pub fn stop_asked(dir: &Path) -> bool {
    dir.join(STOP).exists()
}

/// Au démarrage : une demande d'arrêt déjà servie est oubliée ; toute requête restée en cours est une image illisible.
/// Les fichiers temporaires sont supprimés d'abord (ils libèrent la place). Une entrée qui résiste (dossier plein, nom piégé) est supprimée et journalisée
/// sans arrêter le service : un redémarrage ne doit jamais boucler sur le même état.
pub fn recover(dir: &Path) -> Result<(), ExchangeError> {
    discard(&dir.join(STOP));
    for id in entries(dir, "tmp")? {
        discard(&dir.join(format!("{id}.tmp")));
    }
    for id in entries(dir, "processing")? {
        let work = dir.join(format!("{id}.processing"));
        if !answered(dir, &id) && refuse(dir, &id, RenderError::Corrupt).is_err() {
            // Plus de place ou nom inutilisable : libérer l'entrée puis réessayer une fois.
            discard(&work);
            if refuse(dir, &id, RenderError::Corrupt).is_err() {
                eprintln!("render : reprise d'une requête impossible");
            }
        }
        discard(&work);
    }
    Ok(())
}

/// `O_NONBLOCK` (Linux, x86_64 et aarch64) : l'ouverture d'un tube nommé n'attend pas un écrivain.
const O_NONBLOCK: i32 = 0o4000;

/// Lit la requête déjà marquée en cours : un fichier ordinaire de `MAX_RAW_EMAIL_BYTES` au plus, qui est bien celui
/// que `symlink_metadata` voit (même inode). Le type est contrôlé avant l'ouverture, puis l'inode ouvert est comparé :
/// un lien ou un tube nommé n'est jamais lu, même s'il apparaît entre-temps, et l'ouvrir ne bloque pas.
fn read_request(work: &Path) -> Result<Result<Vec<u8>, RenderError>, ExchangeError> {
    let on_disk = fs::symlink_metadata(work)?;
    if !on_disk.is_file() {
        return Ok(Err(RenderError::Corrupt));
    }
    let mut file = fs::OpenOptions::new().read(true).custom_flags(O_NONBLOCK).open(work)?;
    let opened = file.metadata()?;
    if (opened.is_file(), opened.ino(), opened.dev()) != (true, on_disk.ino(), on_disk.dev()) {
        return Ok(Err(RenderError::Corrupt));
    }
    let limit = limits::MAX_RAW_EMAIL_BYTES as u64;
    let mut content = Vec::new();
    (&mut file).take(limit + 1).read_to_end(&mut content)?;
    Ok(if content.len() as u64 > limit { Err(RenderError::TooLarge) } else { Ok(content) })
}

type Work = fn(Vec<u8>) -> Result<Rendered, RenderError>;

fn decode(content: Vec<u8>) -> Result<Rendered, RenderError> {
    render_image(&content, FileKind::sniff(&content))
}

/// Le temps laissé à ce contenu : `deadline`, moins pour un PDF.
fn allowed(content: &[u8], deadline: Duration) -> Duration {
    if FileKind::sniff(content) == FileKind::Pdf { deadline.min(limits::RENDER_PDF_TIMEOUT) } else { deadline }
}

fn handle(dir: &Path, id: &str, deadline: Duration, work_fn: Work) -> Result<(), ExchangeError> {
    let request = dir.join(format!("{id}.req"));
    let work = dir.join(format!("{id}.processing"));
    // Identifiant déjà utilisé (réponse ou traitement en cours) : jamais de réponse contradictoire, la demande est jetée.
    if answered(dir, id) || work.exists() {
        discard(&request);
        return Ok(());
    }
    // Le renommage déplace le fichier (ou le lien, jamais sa cible) : le contrôle porte sur `work`.
    fs::rename(&request, &work)?;
    let outcome = match read_request(&work)? {
        Err(error) => Err(error),
        Ok(content) => match with_deadline(allowed(&content, deadline), move || work_fn(content)) {
            Ok(result) => result,
            Err(ExchangeError::WorkerDied) => Err(RenderError::Corrupt),
            // Le fichier reste `.processing` : le redémarrage répondra `corrupt`.
            Err(other) => return Err(other),
        },
    };
    match outcome {
        // La vignette d'abord : `app` lit tout dès que la copie paraît.
        Ok(rendered) => {
            answer(dir, id, "thumb", &rendered.thumbnail)?;
            answer(dir, id, "png", &rendered.png)?;
        }
        Err(error) => refuse(dir, id, error)?,
    }
    discard(&work);
    Ok(())
}

/// Traite les requêtes en attente, une à la fois ; renvoie le nombre de celles qui ont reçu une réponse. Un dossier
/// nommé `<id>.req` est ignoré. Seul le délai dépassé est une erreur (le processus doit alors s'arrêter) : une requête
/// qui échoue autrement (fichier retiré par `app`, dossier plein) est supprimée et `app` voit un délai, jamais un rejeu.
pub fn serve_pending(dir: &Path) -> Result<usize, ExchangeError> {
    serve_pending_with(dir, limits::RENDER_TIMEOUT, decode)
}

pub fn serve_pending_with(dir: &Path, deadline: Duration, work: Work) -> Result<usize, ExchangeError> {
    let mut served = 0;
    for id in entries(dir, "req")? {
        let request = dir.join(format!("{id}.req"));
        if fs::symlink_metadata(&request).map(|m| m.is_dir()).unwrap_or(true) {
            continue;
        }
        match handle(dir, &id, deadline, work) {
            Ok(()) => served += 1,
            Err(ExchangeError::TimedOut) => return Err(ExchangeError::TimedOut),
            Err(error) => {
                eprintln!("render : requête abandonnée : {error}");
                discard(&request);
                discard(&dir.join(format!("{id}.processing")));
            }
        }
    }
    Ok(served)
}
