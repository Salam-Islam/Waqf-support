//! Adaptateur de production du port `SecretRng` : l'aléa du système d'exploitation (`getrandom`), jamais une graine.

use domain::ports::{SecretRng, SecretRngError};

pub(crate) struct OsSecretRng;

impl SecretRng for OsSecretRng {
    fn fill_secret(&mut self, buf: &mut [u8]) -> Result<(), SecretRngError> {
        getrandom::fill(buf).map_err(|_| SecretRngError::Unavailable)
    }
}
