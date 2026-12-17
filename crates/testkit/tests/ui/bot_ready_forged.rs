// P5-T1b : `Ready` ne se fabrique pas hors de `domain::bot::ready` (champs privés, aucun constructeur public).
use domain::Locale;
use domain::bot::{Outline, Ready};

fn forge(outline: Outline, served: Vec<Locale>) -> Ready {
    Ready { outline, served }
}

fn main() {}
