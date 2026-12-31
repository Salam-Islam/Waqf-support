//! Nom que l'organisation donne à l'outil (P2-T35a, SPEC F-ADMIN-3) : une ligne de texte brut, montrée dans les emails, sur
//! les pages publiques, à la connexion et dans l'outil.

use crate::display_name::{DisplayName, DisplayNameError};
use crate::limits;
use crate::locale::Locale;

/// Ce que porte un email quand l'organisation n'a pas choisi de nom ; en arabe, le nom que montrent les pages.
const DEFAULT: &str = "Waqf Support";
const DEFAULT_AR: &str = "دعم الوقف";

/// Aux règles du nom d'un agent (rien d'invisible, rien qui inverse la lecture), `TOOL_NAME_MAX_CHARS` au plus. `None` : le
/// nom d'origine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolName(Option<DisplayName>);

impl ToolName {
    /// Un texte vide rend le nom d'origine.
    pub fn parse(text: &str) -> Result<Self, DisplayNameError> {
        let name = match DisplayName::parse(text) {
            Err(DisplayNameError::Empty) => return Ok(Self(None)),
            name => name?,
        };
        if name.as_str().chars().count() > limits::TOOL_NAME_MAX_CHARS {
            return Err(DisplayNameError::TooLong);
        }
        Ok(Self(Some(name)))
    }

    /// Le nom choisi, ou `None`.
    #[must_use]
    pub fn chosen(&self) -> Option<&str> {
        self.0.as_ref().map(DisplayName::as_str)
    }

    /// Le nom choisi, sinon celui d'origine, écrit dans cette langue.
    #[must_use]
    pub fn in_language(&self, locale: &Locale) -> &str {
        self.chosen().unwrap_or(if locale.as_str() == "ar" { DEFAULT_AR } else { DEFAULT })
    }
}
