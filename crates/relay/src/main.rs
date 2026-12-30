//! Programme `relay` : adresse d'écoute, puis les noms à ajouter à la liste des services connus.

use std::process::ExitCode;

use relay::{Allowed, SystemDns, Times, serve};
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(address) = args.next() else {
        eprintln!("relay : adresse d'écoute absente (premier argument, par exemple 0.0.0.0:3128)");
        return ExitCode::FAILURE;
    };
    let allowed = match Allowed::with(&args.collect::<Vec<_>>()) {
        Ok(allowed) => allowed,
        Err(error) => {
            eprintln!("relay : {error}");
            return ExitCode::FAILURE;
        }
    };
    let (listener, mut stop) = match (TcpListener::bind(&address).await, signal(SignalKind::terminate())) {
        (Ok(listener), Ok(stop)) => (listener, stop),
        (Err(error), _) | (_, Err(error)) => {
            eprintln!("relay : démarrage impossible : {error}");
            return ExitCode::FAILURE;
        }
    };
    tokio::select! {
        _ = stop.recv() => ExitCode::SUCCESS,
        ended = serve(listener, allowed, SystemDns, Times::LIMITS) => {
            if let Err(error) = ended {
                eprintln!("relay : arrêt : {error}");
            }
            ExitCode::FAILURE
        }
    }
}
