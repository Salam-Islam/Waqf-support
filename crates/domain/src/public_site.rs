//! Ce que le public trouve, réglé à l'écran (P2-T37a, F-ADMIN-1) : le centre d'aide, le bot et le formulaire de contact.

use crate::EmailAddress;

/// Le centre d'aide public (P4-T2a).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HelpCenter {
    /// Ses adresses répondent 404, comme si elles n'existaient pas.
    #[default]
    Off,
    /// Servi, mais interdit aux moteurs de recherche.
    Preview,
    Public,
}

impl HelpCenter {
    pub const ALL: [Self; 3] = [Self::Off, Self::Preview, Self::Public];

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == value)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Preview => "preview",
            Self::Public => "public",
        }
    }
}

/// Le bot montré au public (P2-T37d).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PublicBot {
    /// Le bouton d'aide mène droit au formulaire.
    #[default]
    Off,
    /// La version en ligne, quand elle est en marche.
    Live,
}

impl PublicBot {
    pub const ALL: [Self; 2] = [Self::Off, Self::Live];

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == value)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Live => "live",
        }
    }
}

/// Le formulaire de contact est-il ouvert ? Ouvert, il a toujours la boîte qui accuse réception et envoie les réponses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormState {
    /// La boîte choisie avant de fermer, gardée pour la prochaine fois.
    Closed(Option<EmailAddress>),
    Open(EmailAddress),
}

impl FormState {
    pub fn is_open(&self) -> bool {
        matches!(self, Self::Open(_))
    }

    pub fn mailbox(&self) -> Option<&EmailAddress> {
        match self {
            Self::Closed(mailbox) => mailbox.as_ref(),
            Self::Open(mailbox) => Some(mailbox),
        }
    }
}

/// Le formulaire de contact, tel qu'enregistré à l'écran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormSettings {
    pub state: FormState,
    /// Sites qui peuvent le montrer dans un cadre (origines).
    pub sites: Vec<String>,
    /// Domaines d'adresses jetables refusés.
    pub disposable: Vec<String>,
}
