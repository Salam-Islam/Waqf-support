//! Répartition des nouvelles demandes (P1-T13, F-COLLAB-6) : qui peut en recevoir.

/// Un agent est présent, ou en absence : il garde alors ses demandes et n'en reçoit plus de nouvelles tout seul.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    Here,
    Away,
}

impl Availability {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Here => "here",
            Self::Away => "away",
        }
    }

    /// Valeur d'un formulaire : une des deux écritures exactes, rien d'autre.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [Self::Here, Self::Away].into_iter().find(|a| a.as_str() == text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ac_p1_t13a_availability_has_two_exact_spellings() {
        assert_eq!(Availability::parse("here"), Some(Availability::Here));
        assert_eq!(Availability::parse("away"), Some(Availability::Away));
        assert_eq!((Availability::Here.as_str(), Availability::Away.as_str()), ("here", "away"));
        for text in ["", "Here", "away ", "true"] {
            assert_eq!(Availability::parse(text), None, "{text}");
        }
    }
}
