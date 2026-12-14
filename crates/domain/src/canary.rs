//! Email canari (P2-T17) : l'outil s'envoie un email par la vraie boîte du support et vérifie qu'il lui revient. Ce
//! module ne fait que nommer la sonde : un jeton aléatoire, porté par le sujet de l'email. Le sujet est le seul en-tête
//! qu'aucun fournisseur ne réécrit ; la base ne garde que l'empreinte du jeton, donc lire la base ne permet pas de
//! fabriquer un email qui se ferait passer pour une sonde.

use crate::limits::{CANARY_PERIOD, CANARY_TOKEN_BYTES};
use crate::timestamp::Timestamp;

/// Début du sujet d'une sonde, suivi d'une espace et du jeton en hexadécimal minuscule.
const SUBJECT_PREFIX: &str = "waqf-canari";

/// Jeton d'une sonde : `CANARY_TOKEN_BYTES` octets tirés d'un `SecretRng`. Jamais journalisé.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ProbeToken([u8; CANARY_TOKEN_BYTES]);

impl std::fmt::Debug for ProbeToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProbeToken(…)")
    }
}

impl ProbeToken {
    pub fn from_bytes(bytes: [u8; CANARY_TOKEN_BYTES]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; CANARY_TOKEN_BYTES] {
        &self.0
    }

    /// Sujet de l'email de sonde.
    pub fn subject(&self) -> String {
        let mut subject = format!("{SUBJECT_PREFIX} ");
        for byte in self.0 {
            subject.push(char::from_digit(u32::from(byte >> 4), 16).unwrap_or('0'));
            subject.push(char::from_digit(u32::from(byte & 0x0f), 16).unwrap_or('0'));
        }
        subject
    }

    /// Le jeton d'un sujet de sonde, ou `None` pour tout autre sujet. Forme exacte exigée : un sujet retouché en chemin
    /// (préfixe ajouté par un filtre) n'est pas une sonde ; l'email devient alors une demande visible et la sonde manque.
    pub fn from_subject(subject: &str) -> Option<Self> {
        let hex = subject.trim().strip_prefix(SUBJECT_PREFIX)?.strip_prefix(' ')?;
        if hex.len() != 2 * CANARY_TOKEN_BYTES {
            return None;
        }
        // Chiffres et minuscules seulement : `from_digit` accepterait aussi les majuscules.
        let nibble = |c: char| c.to_digit(16).filter(|_| !c.is_ascii_uppercase()).and_then(|d| u8::try_from(d).ok());
        let mut digits = hex.chars().map(nibble);
        let mut bytes = [0_u8; CANARY_TOKEN_BYTES];
        for byte in &mut bytes {
            *byte = digits.next()?? * 16 + digits.next()??;
        }
        Some(Self(bytes))
    }
}

/// Faut-il envoyer une sonde ? Oui s'il n'y en a jamais eu, ou si la dernière a au moins `CANARY_PERIOD`. Une dernière
/// sonde datée du futur (horloge reculée) n'en déclenche pas d'autre : on attend que l'heure la rattrape.
pub fn due(last_sent: Option<Timestamp>, now: Timestamp) -> bool {
    match last_sent {
        None => true,
        Some(last) => now.duration_since(last).is_some_and(|since| since >= CANARY_PERIOD),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        /// Tout jeton se relit à l'identique dans son sujet, espaces de bord compris.
        #[test]
        fn ac_p2_t17_token_round_trips_through_the_subject(bytes in any::<[u8; CANARY_TOKEN_BYTES]>()) {
            let token = ProbeToken::from_bytes(bytes);
            let subject = token.subject();
            prop_assert_eq!(ProbeToken::from_subject(&subject), Some(token));
            prop_assert_eq!(token.as_bytes(), &bytes);
            prop_assert_eq!(ProbeToken::from_subject(&format!("  {subject}\t")), Some(token));
            prop_assert_eq!(subject.len(), SUBJECT_PREFIX.len() + 1 + 2 * CANARY_TOKEN_BYTES);
        }

        /// Un sujet quelconque n'est jamais une sonde.
        #[test]
        fn ac_p2_t17_arbitrary_subject_is_not_a_probe(subject in ".{0,120}") {
            prop_assume!(!subject.trim().starts_with(SUBJECT_PREFIX));
            prop_assert_eq!(ProbeToken::from_subject(&subject), None);
        }

        /// Le bon début suivi d'un jeton de mauvaise longueur n'est pas une sonde ; de la bonne longueur, c'en est une.
        #[test]
        fn ac_p2_t17_only_a_full_length_token_is_a_probe(hex in "[0-9a-f]{0,80}") {
            let subject = format!("{SUBJECT_PREFIX} {hex}");
            prop_assert_eq!(ProbeToken::from_subject(&subject).is_some(), hex.len() == 2 * CANARY_TOKEN_BYTES);
        }
    }

    /// Les formes voisines d'un sujet de sonde sont refusées : préfixe ajouté, jeton court, long, en majuscules ou non
    /// hexadécimal, suite après le jeton, séparateur manquant.
    #[test]
    fn ac_p2_t17_near_miss_subjects_are_not_probes() {
        let good = ProbeToken::from_bytes([0xab; CANARY_TOKEN_BYTES]).subject();
        assert!(ProbeToken::from_subject(&good).is_some());
        let hex = "ab".repeat(CANARY_TOKEN_BYTES);
        let near = [
            format!("[SPAM] {good}"),
            format!("Re: {good}"),
            format!("{good} suite"),
            format!("{good}ab"),
            format!("{SUBJECT_PREFIX} {}", hex.get(2..).unwrap_or_default()),
            format!("{SUBJECT_PREFIX} {}", hex.to_uppercase()),
            format!("{SUBJECT_PREFIX} {}", "zz".repeat(CANARY_TOKEN_BYTES)),
            format!("{SUBJECT_PREFIX}{hex}"),
            format!("{SUBJECT_PREFIX}  {hex}"),
            format!("{SUBJECT_PREFIX} +{}", hex.get(1..).unwrap_or_default()),
            SUBJECT_PREFIX.to_owned(),
            String::new(),
        ];
        for subject in near {
            assert_eq!(ProbeToken::from_subject(&subject), None, "{subject}");
        }
    }

    /// Le jeton ne s'affiche pas dans un journal de débogage.
    #[test]
    fn ac_p2_t17_token_is_hidden_from_debug_output() {
        let shown = format!("{:?}", ProbeToken::from_bytes([0xab; CANARY_TOKEN_BYTES]));
        assert_eq!(shown, "ProbeToken(…)");
    }

    /// Une sonde est due sans sonde précédente, ou une période entière après la dernière ; pas une seconde avant, ni
    /// quand la dernière est datée du futur.
    #[test]
    fn ac_p2_t17_probe_is_due_once_per_period() -> Result<(), crate::timestamp::TimestampError> {
        let last = Timestamp::from_unix_micros(1_800_000_000_000_000)?;
        let second = std::time::Duration::from_secs(1);
        assert!(due(None, last));
        assert!(!due(Some(last), last));
        assert!(!due(Some(last), last.checked_add(CANARY_PERIOD)?.checked_sub(second)?));
        assert!(due(Some(last), last.checked_add(CANARY_PERIOD)?));
        assert!(due(Some(last), last.checked_add(CANARY_PERIOD + second)?));
        assert!(!due(Some(last), last.checked_sub(second)?), "horloge reculée");
        Ok(())
    }
}
