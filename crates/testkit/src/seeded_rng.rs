//! Aléa reproductible pour les tests et la simulation. **Jamais** pour un secret : il n'implémente que `Rng`,
//! pas `SecretRng`, et le compilateur le refuse là où un secret est exigé.

use domain::ports::Rng;

/// SplitMix64 : 64 bits d'état, suite entièrement déterminée par la graine.
pub struct SeededRng {
    state: u64,
}

impl SeededRng {
    #[must_use]
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }
}

impl Rng for SeededRng {
    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}
