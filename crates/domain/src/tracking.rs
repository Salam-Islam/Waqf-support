//! Jeton de suivi d'une demande du formulaire (P3-T1c, SPEC F-WIDGET-4) : 128 bits d'aléa, envoyés seulement par email, dans
//! l'accusé de réception. La base n'en garde que l'empreinte (INV-9).

use crate::limits::TRACKING_TOKEN_BYTES;

/// Tiré d'un `SecretRng` au moment de composer l'accusé. Jamais journalisé, jamais rendu par une réponse HTTP.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct TrackingToken([u8; TRACKING_TOKEN_BYTES]);

impl std::fmt::Debug for TrackingToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TrackingToken(…)")
    }
}

impl TrackingToken {
    pub fn from_bytes(bytes: [u8; TRACKING_TOKEN_BYTES]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; TRACKING_TOKEN_BYTES] {
        &self.0
    }

    /// Le lien de suivi, sur l'origine publique de l'outil (sans `/` final) : jeton en hexadécimal minuscule.
    pub fn link(&self, origin: &str) -> String {
        format!("{origin}/w/v1/track/{:032x}", u128::from_be_bytes(self.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ac_p3_t1c_tracking_token_masked_and_linked() {
        let token = TrackingToken::from_bytes([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 0xab, 0xcd, 0xef, 0xfe, 0xff]);
        assert_eq!(format!("{token:?}"), "TrackingToken(…)");
        assert_eq!(token.as_bytes(), &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 0xab, 0xcd, 0xef, 0xfe, 0xff]);
        let link = token.link("https://support.example.org");
        assert_eq!(link, "https://support.example.org/w/v1/track/000102030405060708090aabcdeffeff");
    }
}
