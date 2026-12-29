//! Adaptateur de production du port `SecretRng` : l'aléa du système d'exploitation (`getrandom`), jamais une graine.

use domain::canary::ProbeToken;
use domain::limits::{CANARY_TOKEN_BYTES, TRACKING_TOKEN_BYTES};
use domain::ports::{SecretRng, SecretRngError};
use domain::tracking::TrackingToken;

pub(crate) struct OsSecretRng;

impl SecretRng for OsSecretRng {
    fn fill_secret(&mut self, buf: &mut [u8]) -> Result<(), SecretRngError> {
        getrandom::fill(buf).map_err(|_| SecretRngError::Unavailable)
    }
}

/// Jeton neuf d'une sonde du canari (P2-T17), tiré de l'aléa du système : la tâche de fond n'a pas d'autre accès à
/// `OsSecretRng`, seule source de secrets admise.
pub fn probe_token() -> Result<ProbeToken, SecretRngError> {
    let mut bytes = [0; CANARY_TOKEN_BYTES];
    OsSecretRng.fill_secret(&mut bytes)?;
    Ok(ProbeToken::from_bytes(bytes))
}

/// Jeton de suivi neuf (P3-T1c), pour la tâche des accusés seulement : aucune route ne l'appelle, aucune réponse HTTP ne
/// le porte.
pub fn tracking_token() -> Result<TrackingToken, SecretRngError> {
    let mut bytes = [0; TRACKING_TOKEN_BYTES];
    OsSecretRng.fill_secret(&mut bytes)?;
    Ok(TrackingToken::from_bytes(bytes))
}

/// L'aléa du système, pour les marqueurs des requêtes au modèle (P6-T5b2b) : la tâche de l'IA n'a pas d'autre accès à
/// `OsSecretRng`.
pub fn secret_rng() -> impl SecretRng {
    OsSecretRng
}
