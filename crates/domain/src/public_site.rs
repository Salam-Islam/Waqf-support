//! Ce que le public trouve, réglé à l'écran (P2-T37a, F-ADMIN-1) : le centre d'aide.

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
