//! Service `render` : lit les requêtes du dossier d'échange (seul argument), répond par une copie ou un code. Aucun
//! réseau, aucun secret. `render --stop <dossier>` demande à celui qui lit ce dossier de s'arrêter (P2-T53).
//! Un arrêt du processus compte comme « image illisible » (voir `exchange`).

use std::path::PathBuf;
use std::process::ExitCode;

use render::exchange;

fn main() -> ExitCode {
    // Le message d'une panique d'un décodeur peut citer le fichier : il n'atteint jamais les journaux.
    std::panic::set_hook(Box::new(|_| eprintln!("render : le décodeur a échoué")));
    let mut args = std::env::args_os().skip(1).peekable();
    let stop = args.next_if(|a| a == "--stop").is_some();
    let Some(dir) = args.next().map(PathBuf::from).filter(|d| d.is_dir()) else {
        eprintln!("render : le dossier d'échange (seul argument) est absent");
        return ExitCode::FAILURE;
    };
    if stop {
        return exchange::ask_stop(&dir).map_or(ExitCode::FAILURE, |()| ExitCode::SUCCESS);
    }
    if let Err(error) = exchange::recover(&dir) {
        eprintln!("render : reprise impossible : {error}");
        return ExitCode::FAILURE;
    }
    while !exchange::stop_asked(&dir) {
        // Aucun contenu dans les messages : seulement le genre d'erreur.
        // Seul le délai dépassé arrête le processus (le fil de travail n'est pas arrêtable) ; le reste est perdu requête par requête.
        if let Err(error) = exchange::serve_pending(&dir) {
            eprintln!("render : arrêt : {error}");
            return ExitCode::FAILURE;
        }
        std::thread::sleep(domain::limits::RENDER_POLL_INTERVAL);
    }
    ExitCode::SUCCESS
}
