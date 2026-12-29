//! Identifiant d'un objet repris d'un ancien outil (P4-T3, F-HC-4) : il dit si l'objet a déjà été repris, et nomme les
//! images du dossier importé. Jamais affiché au public.

use crate::limits;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("identifiant repris invalide")]
pub struct ImportKeyError;

/// 1 à `IMPORT_KEY_MAX_BYTES` lettres ASCII, chiffres, `-`, `_` ou `.`, sans point au début : un tel nom de fichier ne
/// sort jamais de son dossier, et s'écrit dans un lien Markdown sans échappement.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ImportKey(String);

impl ImportKey {
    pub fn parse(input: &str) -> Result<Self, ImportKeyError> {
        let known = |b: u8| b.is_ascii_alphanumeric() || b"-_.".contains(&b);
        let ok = (1..=limits::IMPORT_KEY_MAX_BYTES).contains(&input.len())
            && !input.starts_with('.')
            && input.bytes().all(known);
        if ok { Ok(Self(input.to_owned())) } else { Err(ImportKeyError) }
    }
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
