//! Signature de l'équipe sous le nom de l'agent dans une réponse (P2-T32b, SPEC F-MAIL-OUT-3) : un texte brut par langue,
//! jamais interprété. La base tient les mêmes règles (migration 0120).

use crate::{Locale, limits};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SignatureError {
    #[error("signature trop longue")]
    TooLong,
    #[error("signature de trop de lignes")]
    TooManyLines,
    #[error("caractère non permis dans la signature")]
    Forbidden,
}

/// Lignes sans espace aux bords, aucune vide, au plus `TEAM_SIGNATURE_MAX_LINES` et `TEAM_SIGNATURE_MAX_CHARS`. Vide : aucune
/// signature, la réponse porte le nom de l'outil.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Signature(String);

impl Signature {
    pub fn parse(text: &str) -> Result<Self, SignatureError> {
        let text = text.replace("\r\n", "\n");
        let refused =
            |c: char| (c.is_control() && c != '\n') || matches!(c, '\u{2028}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
        if text.chars().any(refused) {
            return Err(SignatureError::Forbidden);
        }
        let lines: Vec<&str> = text.split('\n').map(str::trim).filter(|line| !line.is_empty()).collect();
        if lines.len() > limits::TEAM_SIGNATURE_MAX_LINES {
            return Err(SignatureError::TooManyLines);
        }
        let text = lines.join("\n");
        if text.chars().count() > limits::TEAM_SIGNATURE_MAX_CHARS {
            return Err(SignatureError::TooLong);
        }
        Ok(Self(text))
    }

    #[must_use]
    pub fn text(&self) -> Option<&str> {
        Some(self.0.as_str()).filter(|text| !text.is_empty())
    }
}

/// Les signatures française, arabe et anglaise, dans cet ordre.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Signatures([Signature; 3]);

impl Signatures {
    /// En cas de refus : le rang de la langue en cause.
    pub fn parse([fr, ar, en]: [&str; 3]) -> Result<Self, (usize, SignatureError)> {
        let one = |rank, text| Signature::parse(text).map_err(|error| (rank, error));
        Ok(Self([one(0, fr)?, one(1, ar)?, one(2, en)?]))
    }

    #[must_use]
    pub fn texts(&self) -> [Option<&str>; 3] {
        let [fr, ar, en] = &self.0;
        [fr.text(), ar.text(), en.text()]
    }

    /// Comme le reste du message : une langue ni française ni arabe prend l'anglais.
    #[must_use]
    pub fn for_locale(&self, locale: &Locale) -> Option<&str> {
        let [fr, ar, en] = self.texts();
        match locale.as_str() {
            "fr" => fr,
            "ar" => ar,
            _ => en,
        }
    }
}
