//! Métadonnées d'un article (P4-T1c, SPEC F-KB-3), figées avec chaque version publiée : produits, plateformes, plage de
//! versions de l'application, autorité, période de validité. Aucun catalogue n'existe encore : un produit ou une
//! plateforme est un code court, pas un texte libre.

use std::fmt;

use crate::article::ArticleSlug;
use crate::{Timestamp, limits};

/// Aucune variante ne recopie la saisie.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InfoError {
    #[error("code de produit ou de plateforme invalide")]
    Code,
    #[error("trop de codes")]
    TooManyCodes,
    #[error("plage de versions de l'application invalide")]
    AppRange,
    #[error("autorité inconnue")]
    Authority,
    #[error("période de validité vide")]
    Validity,
}

/// Codes de produits ou de plateformes, sans double, triés, au plus `ARTICLE_CODES_MAX`. Aucun : tous.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Codes(Vec<String>);

impl Codes {
    pub fn parse(input: &[&str]) -> Result<Self, InfoError> {
        if input.len() > limits::ARTICLE_CODES_MAX {
            return Err(InfoError::TooManyCodes);
        }
        let code = |text: &&str| match ArticleSlug::parse(text) {
            Ok(_) if text.len() <= limits::ARTICLE_CODE_MAX_BYTES => Ok((*text).to_owned()),
            _ => Err(InfoError::Code),
        };
        let mut codes: Vec<String> = input.iter().map(code).collect::<Result<_, _>>()?;
        codes.sort();
        codes.dedup();
        Ok(Self(codes))
    }
    #[must_use]
    pub fn as_slice(&self) -> &[String] {
        &self.0
    }
}

/// Version de l'application : 1 à 3 nombres (`6`, `6.2`, `6.2.1`) ; un nombre absent vaut 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct AppVersion([u16; 3]);

impl AppVersion {
    fn parse(input: &str) -> Option<Self> {
        let mut numbers = [0; 3];
        if input.split('.').count() > numbers.len() {
            return None;
        }
        for (slot, part) in numbers.iter_mut().zip(input.split('.')) {
            // `parse` accepterait un signe `+`.
            *slot = part.parse().ok().filter(|_| part.bytes().all(|b| b.is_ascii_digit()))?;
        }
        Some(Self(numbers))
    }
}

impl fmt::Display for AppVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            [major, 0, 0] => write!(f, "{major}"),
            [major, minor, 0] => write!(f, "{major}.{minor}"),
            [major, minor, patch] => write!(f, "{major}.{minor}.{patch}"),
        }
    }
}

/// Plage de versions : `>=6.2`, `<7` ou `>=6.2,<7`, jamais vide (`<0` est refusé).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppRange {
    From(AppVersion),
    Before(AppVersion),
    Between(AppVersion, AppVersion),
}

impl AppRange {
    pub fn parse(input: &str) -> Result<Self, InfoError> {
        let from = |text: &str| text.strip_prefix(">=").and_then(AppVersion::parse);
        let before = |text: &str| text.strip_prefix('<').and_then(AppVersion::parse);
        let range = match input.split_once(',') {
            Some((low, high)) => {
                from(low).zip(before(high)).filter(|(low, high)| low < high).map(|(l, h)| Self::Between(l, h))
            }
            None => from(input).map(Self::From).or_else(|| before(input).filter(|v| v.0 != [0; 3]).map(Self::Before)),
        };
        range.ok_or(InfoError::AppRange)
    }
}

/// Forme canonique, celle de la base : `parse` la relit à l'identique.
impl fmt::Display for AppRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::From(low) => write!(f, ">={low}"),
            Self::Before(high) => write!(f, "<{high}"),
            Self::Between(low, high) => write!(f, ">={low},<{high}"),
        }
    }
}

/// Qui garantit l'article : l'éditeur du produit (`official`) ou l'équipe du support (`team`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Authority {
    Official,
    #[default]
    Team,
}

impl Authority {
    pub fn parse(input: &str) -> Result<Self, InfoError> {
        match input {
            "official" => Ok(Self::Official),
            "team" => Ok(Self::Team),
            _ => Err(InfoError::Authority),
        }
    }
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Official => "official",
            Self::Team => "team",
        }
    }
}

/// Période où l'article vaut : de `from` (compris) à `until` (exclu) ; une borne absente n'en est pas une.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Validity {
    from: Option<Timestamp>,
    until: Option<Timestamp>,
}

impl Validity {
    pub fn new(from: Option<Timestamp>, until: Option<Timestamp>) -> Result<Self, InfoError> {
        if from.zip(until).is_some_and(|(from, until)| from >= until) {
            return Err(InfoError::Validity);
        }
        Ok(Self { from, until })
    }
    #[must_use]
    pub fn from(self) -> Option<Timestamp> {
        self.from
    }
    #[must_use]
    pub fn until(self) -> Option<Timestamp> {
        self.until
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ArticleInfo {
    pub products: Codes,
    pub platforms: Codes,
    /// Absente : toutes les versions de l'application.
    pub app_range: Option<AppRange>,
    pub authority: Authority,
    pub validity: Validity,
}
