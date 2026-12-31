//! Version en service (P2-T51), inscrite dans l'image à sa construction (`deploy/version.sh`) et montrée dans les réglages.

use domain::updates::Release;

/// Longueur du code d'un commit dans une version d'essai.
const COMMIT_CHARS: usize = 12;
/// Chiffres au plus dans chaque partie d'un numéro.
const PART_DIGITS_MAX: usize = 6;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Version {
    /// Construite hors de la CI : aucun numéro.
    #[default]
    Development,
    /// Une version publiée : « 1.2.3 ».
    Release(String),
    /// Faite entre deux versions : la dernière publiée, et le commit.
    After { release: String, commit: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("version illisible (attendu : « 1.2.3 » ou « 1.2.3+<12 caractères> »)")]
pub struct VersionError;

impl Version {
    /// # Errors
    /// Le texte n'est ni vide, ni un numéro, ni un numéro suivi du code d'un commit.
    pub fn parse(text: &str) -> Result<Self, VersionError> {
        if text.is_empty() {
            return Ok(Self::Development);
        }
        let (release, commit) = text.split_once('+').map_or((text, None), |(release, commit)| (release, Some(commit)));
        let digits =
            |part: &str| (1..=PART_DIGITS_MAX).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit());
        if release.split('.').count() != 3 || !release.split('.').all(digits) {
            return Err(VersionError);
        }
        let release = release.to_owned();
        let Some(commit) = commit else { return Ok(Self::Release(release)) };
        let hex = commit.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if commit.len() != COMMIT_CHARS || !hex {
            return Err(VersionError);
        }
        Ok(Self::After { release, commit: commit.to_owned() })
    }

    /// Le numéro à comparer à celui d'une autre version ; aucun en développement.
    #[must_use]
    pub fn release(&self) -> Option<Release> {
        match self {
            Self::Development => None,
            Self::Release(release) | Self::After { release, .. } => Release::parse(release).ok(),
        }
    }
}
