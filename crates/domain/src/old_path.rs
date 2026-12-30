//! Adresse qu'avait une page dans un ancien centre d'aide (P4-T3b, F-HC-4) : le chemin seul, sans site ni `?`. Le fichier
//! importé et la requête d'un visiteur passent par la même lecture : `%C3%A9` et `é` désignent la même page.

use crate::limits;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("ancienne adresse invalide")]
pub struct OldPathError;

/// Commence par un seul `/`, sans `/` final, décodée, `OLD_PATH_MAX_BYTES` octets au plus, sans caractère de contrôle.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OldPath(String);

impl OldPath {
    pub fn parse(input: &str) -> Result<Self, OldPathError> {
        // Trois octets au plus pour en écrire un : au-delà, inutile de décoder.
        if input.len() > limits::OLD_PATH_MAX_BYTES.saturating_mul(3) || input.contains(['?', '#']) {
            return Err(OldPathError);
        }
        let mut decoded = Vec::new();
        let mut bytes = input.bytes();
        while let Some(byte) = bytes.next() {
            let digit = |b: Option<u8>| char::from(b?).to_digit(16).and_then(|d| u8::try_from(d).ok());
            decoded.push(match byte {
                b'%' => digit(bytes.next()).zip(digit(bytes.next())).map(|(h, l)| h * 16 + l).ok_or(OldPathError)?,
                byte => byte,
            });
        }
        let path = String::from_utf8(decoded).map_err(|_| OldPathError)?;
        let path = path.strip_suffix('/').unwrap_or(&path);
        let ok = (2..=limits::OLD_PATH_MAX_BYTES).contains(&path.len())
            && path.starts_with('/')
            && !path.starts_with("//")
            && !path.ends_with('/')
            && !path.chars().any(char::is_control);
        if ok { Ok(Self(path.to_owned())) } else { Err(OldPathError) }
    }
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
