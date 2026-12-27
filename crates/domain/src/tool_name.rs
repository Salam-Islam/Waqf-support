//! Nom que l'organisation donne à l'outil (P2-T35a, SPEC F-ADMIN-3) : une ligne de texte brut, montrée dans les emails, sur
//! les pages publiques, à la connexion et dans l'outil. La base tient les mêmes règles (migration 0154).

use crate::limits;
use crate::signature::{Signature, SignatureError};

/// Ce que porte un email quand l'organisation n'a pas choisi de nom.
const DEFAULT: &str = "Waqf Support";

/// Aux règles d'une signature, sur une ligne et `TOOL_NAME_MAX_CHARS` au plus. Vide : le nom d'origine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolName(Signature);

impl ToolName {
    pub fn parse(text: &str) -> Result<Self, SignatureError> {
        let name = Signature::parse(text)?;
        let shown = name.text().unwrap_or_default();
        if shown.contains('\n') {
            return Err(SignatureError::TooManyLines);
        }
        if shown.chars().count() > limits::TOOL_NAME_MAX_CHARS {
            return Err(SignatureError::TooLong);
        }
        Ok(Self(name))
    }

    /// Le nom choisi, ou `None`.
    #[must_use]
    pub fn chosen(&self) -> Option<&str> {
        self.0.text()
    }

    /// Le nom choisi, sinon celui d'origine.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.chosen().unwrap_or(DEFAULT)
    }
}
