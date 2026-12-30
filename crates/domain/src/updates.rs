//! Mises à jour de l'application (P2-T52b, ADR 0014 et 0028) : ce que le propriétaire a choisi, la version que le serveur a trouvée,
//! et ce qu'il faut en faire. Le serveur va chercher les versions ; l'application décide, sans pouvoir rien installer elle-même.

use std::fmt;

use crate::limits;
use crate::service_settings::{Field, SettingError};

/// Numéro d'une version publiée (`docs/VERSIONS.md`) : « 1.2.3 ». L'ordre est celui des versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Release([u32; 3]);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("numéro de version illisible (attendu : « 1.2.3 »)")]
pub struct ReleaseError;

impl Release {
    /// Même forme que `deploy/version.sh` : trois nombres de six chiffres au plus, sans zéro devant.
    pub fn parse(text: &str) -> Result<Self, ReleaseError> {
        let mut parts = text.split('.').map(|part| {
            let plain = part.bytes().all(|b| b.is_ascii_digit()) && (part == "0" || !part.starts_with('0'));
            let fits = part.len() <= limits::RELEASE_PART_MAX_DIGITS;
            if plain && fits { part.parse().map_err(|_| ReleaseError) } else { Err(ReleaseError) }
        });
        let mut next = || parts.next().ok_or(ReleaseError)?;
        let numbers = [next()?, next()?, next()?];
        if parts.next().is_some() { Err(ReleaseError) } else { Ok(Self(numbers)) }
    }
}

impl fmt::Display for Release {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.0;
        write!(f, "{major}.{minor}.{patch}")
    }
}

/// Ce que le serveur fait d'une version plus récente.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum UpdateMode {
    /// Version figée : rien ne s'installe, seule une faille corrigée est annoncée.
    Frozen,
    /// Prévenir seulement.
    #[default]
    Tell,
    /// Installer quand une faille est corrigée ; prévenir pour le reste.
    Security,
    /// Installer toute version.
    Every,
}

impl UpdateMode {
    pub const ALL: [Self; 4] = [Self::Tell, Self::Security, Self::Every, Self::Frozen];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Frozen => "frozen",
            Self::Tell => "tell",
            Self::Security => "security",
            Self::Every => "every",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == name)
    }
}

/// Le choix du propriétaire : quoi faire, et à quelle heure (fuseau de l'organisation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdateRule {
    mode: UpdateMode,
    hour: u32,
}

impl Default for UpdateRule {
    fn default() -> Self {
        let [hour] = Self::FIELDS;
        Self { mode: UpdateMode::default(), hour: hour.proposed }
    }
}

impl UpdateRule {
    pub const FIELDS: [Field; 1] = [Field::new("updates_hour", 0, 23, 3)];

    pub fn new(mode: UpdateMode, hour: u32) -> Result<Self, SettingError> {
        Self::FIELDS.iter().try_for_each(|field| field.check(hour))?;
        Ok(Self { mode, hour })
    }

    #[must_use]
    pub fn mode(self) -> UpdateMode {
        self.mode
    }

    #[must_use]
    pub fn hour(self) -> u32 {
        self.hour
    }
}

/// Ce que contiennent les versions qui attendent, prises ensemble.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Content {
    /// Aucune ne corrige de faille.
    Ordinary,
    /// L'une d'elles au moins en corrige une.
    Security,
}

/// Peut-on installer sans personne ?
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Install {
    Alone,
    /// L'une d'elles au moins demande quelque chose avant, ou ne permet pas de revenir en arrière.
    ByHand,
}

/// La version la plus récente que le serveur a trouvée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Waiting {
    pub release: Release,
    pub content: Content,
    pub install: Install,
}

/// Ce qu'il faut faire d'une version qui attend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Install,
    /// Prévenir les propriétaires, une fois par version.
    Tell,
    /// Le dire à l'écran seulement.
    Quiet,
}

impl Waiting {
    #[must_use]
    pub fn step(self, mode: UpdateMode) -> Step {
        match (mode, self.content, self.install) {
            (UpdateMode::Every, _, Install::Alone) | (UpdateMode::Security, Content::Security, Install::Alone) => {
                Step::Install
            }
            (UpdateMode::Frozen, Content::Ordinary, _) => Step::Quiet,
            _ => Step::Tell,
        }
    }
}
