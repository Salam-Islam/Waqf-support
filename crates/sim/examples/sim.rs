//! `just sim SEED=…` : rejoue exactement le scénario d'une graine et dit s'il respecte les invariants.

use std::process::ExitCode;

fn main() -> ExitCode {
    let Some(seed) = std::env::args().nth(1).and_then(|s| sim::world::parse_seed(&s)) else {
        eprintln!("usage : sim <graine> ou sim SEED=<graine>");
        return ExitCode::FAILURE;
    };
    match sim::world::run(seed, sim::world::Config::default(), testkit::active_principal) {
        Ok(report) => {
            println!("graine {seed} : invariants respectés ({report:?})");
            ExitCode::SUCCESS
        }
        Err(violation) => {
            eprintln!("{violation}");
            ExitCode::FAILURE
        }
    }
}
