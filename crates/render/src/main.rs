//! Service `render` : lit les requêtes du dossier d'échange (seul argument), répond par une copie ou un code. Aucun
//! réseau, aucun secret. Un arrêt du processus compte comme « image illisible » (voir `exchange`).

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use render::exchange;

fn main() -> ExitCode {
    let Some(dir) = std::env::args_os().nth(1).map(PathBuf::from).filter(|d| d.is_dir()) else {
        eprintln!("render : le dossier d'échange (seul argument) est absent");
        return ExitCode::FAILURE;
    };
    if let Err(error) = exchange::recover(&dir) {
        eprintln!("render : reprise impossible : {error}");
        return ExitCode::FAILURE;
    }
    loop {
        // Aucun contenu dans les messages : seulement le genre d'erreur.
        if let Err(error) = exchange::serve_pending(&dir) {
            eprintln!("render : arrêt : {error}");
            return ExitCode::FAILURE;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}
