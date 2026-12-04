//! Doit NE PAS compiler : un générateur à graine n'est pas une source de secrets.

use domain::ports::SecretRng;
use testkit::SeededRng;

fn make_token(_source: &mut impl SecretRng) {}

fn main() {
    let mut rng = SeededRng::new(42);
    make_token(&mut rng);
}
