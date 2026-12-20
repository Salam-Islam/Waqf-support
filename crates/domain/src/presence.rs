//! Présence sur une demande (P1-T11c, SPEC F-COLLAB-4) : un agent la consulte ou écrit une réponse. Purement
//! informative : la sécurité contre deux réponses vient du verrou optimiste (`version`). Une présence vaut
//! `limits::PRESENCE_TTL` après son dernier battement.

use crate::Timestamp;
use crate::limits;
use crate::timestamp::TimestampError;

/// Ce que fait l'agent sur la page : la lire, ou écrire une réponse (texte non vide dans le champ).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresenceKind {
    Viewing,
    Composing,
}

impl PresenceKind {
    /// Valeur du formulaire de battement (et de l'enum SQL `presence_kind`) : un mot fermé, rien d'autre.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "viewing" => Some(Self::Viewing),
            "composing" => Some(Self::Composing),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Viewing => "viewing",
            Self::Composing => "composing",
        }
    }
}

/// Fin de validité d'un battement reçu à `now`.
pub fn expires_at(now: Timestamp) -> Result<Timestamp, TimestampError> {
    now.checked_add(limits::PRESENCE_TTL)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ac_p1_t11_presence_kind_is_a_closed_word() {
        for kind in [PresenceKind::Viewing, PresenceKind::Composing] {
            assert_eq!(PresenceKind::parse(kind.as_str()), Some(kind));
        }
        for bad in ["", "Viewing", "composing ", "typing", "viewing,composing"] {
            assert_eq!(PresenceKind::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn ac_p1_t11_presence_lasts_30s_after_the_beat() {
        let now = Timestamp::from_unix_micros(1_796_000_000_000_000).unwrap();
        let end = expires_at(now).unwrap();
        assert_eq!(end.as_unix_micros() - now.as_unix_micros(), 30_000_000);
    }
}
