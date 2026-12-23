//! Jeton de suivi d'une demande du formulaire (P3-T1c, SPEC F-WIDGET-4) : 128 bits d'aléa, envoyés seulement par email, dans
//! l'accusé de réception. La base n'en garde que l'empreinte (INV-9).

use crate::authz::CanIngest;
use crate::conversation::DomainError;
use crate::decide::{Command, Conversation, Decided, State, decide, language_from_email};
use crate::limits::TRACKING_TOKEN_BYTES;
use crate::locale::Locale;
use crate::timestamp::Timestamp;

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

    /// Relit le jeton d'un lien : 32 chiffres hexadécimaux minuscules, comme `link` les écrit, et rien d'autre.
    pub fn parse(text: &str) -> Option<Self> {
        let plain =
            text.len() == TRACKING_TOKEN_BYTES * 2 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        let bits = plain.then(|| u128::from_str_radix(text, 16).ok()).flatten()?;
        Some(Self(bits.to_be_bytes()))
    }

    /// La personne écrit depuis la page de suivi : comme un email reçu, la demande revient à l'équipe. `InvalidTransition` :
    /// demande fermée. L'appelant a vérifié que ce lien ouvre bien `conversation`.
    pub fn receive(&self, conversation: Conversation, now: Timestamp) -> Result<Decided, DomainError> {
        let cap = CanIngest::for_tracking_link(self);
        decide(&State::Opened(Box::new(conversation)), Command::ReceiveMessage { cap }, now)
    }

    /// Langue de la demande, fixée par ce message si elle est encore inconnue, comme par un email reçu.
    pub fn speaks(
        &self,
        conversation: Conversation,
        spoken: Locale,
        now: Timestamp,
    ) -> Result<Option<Decided>, DomainError> {
        language_from_email(conversation, CanIngest::for_tracking_link(self), spoken, now)
    }

    /// « Ce n'est pas moi » : quelqu'un d'autre a tapé cette adresse. La demande quitte la file, en indésirable au nom du
    /// système ; l'équipe peut l'en sortir.
    pub fn disown(&self, conversation: Conversation, now: Timestamp) -> Result<Decided, DomainError> {
        let cap = CanIngest::for_tracking_link(self);
        decide(&State::Opened(Box::new(conversation)), Command::MarkSpamBySystem { cap }, now)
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
        assert_eq!(TrackingToken::parse("000102030405060708090aabcdeffeff"), Some(token));
    }

    #[test]
    fn ac_p3_t3_link_token_read_strictly() {
        for refused in [
            "",
            "000102030405060708090aabcdeffef",
            "000102030405060708090aabcdeffeff0",
            "000102030405060708090AABCDEFFEFF",
            "+00102030405060708090aabcdeffeff",
            "g00102030405060708090aabcdeffeff",
        ] {
            assert_eq!(TrackingToken::parse(refused), None, "{refused}");
        }
    }
}
