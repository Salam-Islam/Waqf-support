//! Langues que l'organisation propose au public et à l'équipe (P2-T41, ADR 0014 §2), parmi celles de l'outil. Le contenu
//! (réponses, articles, bot) a ses propres langues.

/// Une langue de l'outil : son code, son sens d'écriture, son nom écrit dans cette langue.
#[derive(Debug, PartialEq, Eq)]
pub struct Language {
    pub code: &'static str,
    pub dir: &'static str,
    pub name: &'static str,
}

/// Celles qui ont un fichier de traduction, dans l'ordre où l'outil les montre. En ajouter une : ce fichier, une ligne ici, et
/// les deux contraintes de la base (`agents.locale`, `service_settings.languages`).
pub const SHIPPED: [Language; 3] = [
    Language { code: "fr", dir: "ltr", name: "Français" },
    Language { code: "ar", dir: "rtl", name: "العربية" },
    Language { code: "en", dir: "ltr", name: "English" },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LanguagesError {
    #[error("aucune langue proposée")]
    Empty,
    #[error("langue inconnue de l'outil")]
    Unknown,
    #[error("la langue par défaut n'est pas proposée")]
    Default,
}

/// Une langue au moins, et celle par défaut en fait partie. Sans réglage : toutes, le français par défaut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Languages {
    offered: Vec<&'static Language>,
    default: &'static Language,
}

impl Default for Languages {
    fn default() -> Self {
        let [french, ..] = &SHIPPED;
        Self { offered: SHIPPED.iter().collect(), default: french }
    }
}

impl Languages {
    /// L'ordre et les doublons de `offered` ne comptent pas.
    pub fn new(offered: &[impl AsRef<str>], default: &str) -> Result<Self, LanguagesError> {
        let known = |code: &str| SHIPPED.iter().any(|language| language.code == code);
        if !offered.iter().all(|code| known(code.as_ref())) || !known(default) {
            return Err(LanguagesError::Unknown);
        }
        let offered: Vec<_> =
            SHIPPED.iter().filter(|language| offered.iter().any(|code| code.as_ref() == language.code)).collect();
        if offered.is_empty() {
            return Err(LanguagesError::Empty);
        }
        let default =
            offered.iter().copied().find(|language| language.code == default).ok_or(LanguagesError::Default)?;
        Ok(Self { offered, default })
    }

    #[must_use]
    pub fn offered(&self) -> &[&'static Language] {
        &self.offered
    }

    /// Le code de `code` s'il est proposé.
    #[must_use]
    pub fn find(&self, code: &str) -> Option<&'static str> {
        self.offered.iter().map(|language| language.code).find(|known| *known == code)
    }

    #[must_use]
    pub fn default_code(&self) -> &'static str {
        self.default.code
    }

    #[must_use]
    pub fn codes(&self) -> Vec<&'static str> {
        self.offered.iter().map(|language| language.code).collect()
    }
}
