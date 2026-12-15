//! Langue d'un contact, d'un message ou d'un agent : code de langue en minuscules (`fr`, `ar`, `en`…).

use std::fmt;

use crate::limits;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LocaleError {
    #[error("étiquette de langue trop longue")]
    TooLong,
    #[error("code de langue invalide")]
    InvalidLanguage,
    #[error("sous-étiquette de langue invalide")]
    InvalidSubtag,
}

/// Langues écrites de droite à gauche (liste décidée par le propriétaire, 2 déc. 2026).
const RTL_LANGUAGES: [&str; 10] = ["ar", "fa", "he", "ur", "ps", "sd", "ug", "ckb", "dv", "yi"];

/// Code de langue de 2 ou 3 lettres. Les langues inconnues mais plausibles (`zz`) sont acceptées : il n'y a pas de liste à tenir.
/// Gardé sans allocation (`Copy`) : la langue fait partie de l'état d'une conversation, que les preuves Kani explorent.
/// Les octets inutilisés valent 0, donc l'ordre est celui du texte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Locale {
    code: [u8; 3],
    len: u8,
}

impl Locale {
    /// Accepte une étiquette BCP 47 simple (`fr`, `fr-FR`, `ar_MA`, `zh-Hant-TW`) et ne garde que la langue, en minuscules.
    pub fn parse(input: &str) -> Result<Self, LocaleError> {
        if input.len() > limits::LOCALE_MAX_BYTES {
            return Err(LocaleError::TooLong);
        }
        let mut parts = input.split(['-', '_']);
        let language = parts.next().unwrap_or_default();
        if !(2..=3).contains(&language.len()) || !language.chars().all(|c| c.is_ascii_alphabetic()) {
            return Err(LocaleError::InvalidLanguage);
        }
        let subtag_ok = |s: &str| {
            (1..=limits::LOCALE_SUBTAG_MAX_BYTES).contains(&s.len()) && s.chars().all(|c| c.is_ascii_alphanumeric())
        };
        if !parts.all(subtag_ok) {
            return Err(LocaleError::InvalidSubtag);
        }
        let mut code = [0; 3];
        for (slot, byte) in code.iter_mut().zip(language.bytes()) {
            *slot = byte.to_ascii_lowercase();
        }
        Ok(Self { code, len: u8::try_from(language.len()).map_err(|_| LocaleError::InvalidLanguage)? })
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        let code = self.code.get(..usize::from(self.len)).unwrap_or_default();
        std::str::from_utf8(code).unwrap_or_default()
    }

    /// Vrai si la langue s'écrit de droite à gauche.
    #[must_use]
    pub fn is_rtl(&self) -> bool {
        RTL_LANGUAGES.contains(&self.as_str())
    }
}

impl fmt::Display for Locale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
