//! Clé des défis de preuve de travail du formulaire de contact (P3-T1a, port `domain::proof_of_work::ChallengeCrypto`) :
//! HMAC-SHA256 et SHA-256. Aucune route ne l'utilise encore (P3-T1c).

use std::fmt;

use domain::proof_of_work::ChallengeCrypto;
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};

use crate::settings::IpHashKey;

/// Clé dérivée de `ip_hash_key` (séparation de domaine) : pas de secret de plus à installer. Son `Debug` la masque.
pub struct ChallengeKey(Hmac<Sha256>);

impl ChallengeKey {
    /// `None` seulement si HMAC refuse la clé (jamais : toute taille convient).
    #[must_use]
    pub fn derive(key: &IpHashKey) -> Option<Self> {
        let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).ok()?;
        mac.update(b"waqf:contact-form-challenge");
        Hmac::<Sha256>::new_from_slice(&mac.finalize().into_bytes()).ok().map(Self)
    }
}

impl ChallengeCrypto for ChallengeKey {
    fn mac(&self, message: &[u8]) -> [u8; 32] {
        let mut mac = self.0.clone();
        mac.update(message);
        mac.finalize().into_bytes().into()
    }

    fn sha256(&self, data: &[u8]) -> [u8; 32] {
        Sha256::digest(data).into()
    }
}

impl fmt::Debug for ChallengeKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ChallengeKey(<masquée>)")
    }
}
