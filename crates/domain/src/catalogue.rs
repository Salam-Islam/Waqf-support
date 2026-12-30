//! Catalogue des produits, plateformes et thèmes (P2-T33). Il vit en base et se gère à l'écran ; vide au départ.
//! Les mêmes règles sont des `CHECK` de la migration 0126.

use crate::article_info::Codes;
use crate::limits;
use crate::tag::TagLabels;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CatalogueError {
    #[error("sorte d'entrée inconnue")]
    Kind,
    #[error("code invalide")]
    Code,
    #[error("libellé invalide")]
    Label,
    #[error("position invalide")]
    Position,
}

/// Ce que désigne une entrée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogueKind {
    Product,
    Platform,
    Theme,
}

impl CatalogueKind {
    pub const ALL: [Self; 3] = [Self::Product, Self::Platform, Self::Theme];

    pub fn parse(text: &str) -> Result<Self, CatalogueError> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text).ok_or(CatalogueError::Kind)
    }
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Product => "product",
            Self::Platform => "platform",
            Self::Theme => "theme",
        }
    }
}

/// Ce qu'un agent choisit dans le catalogue pour une demande (P2-T29b).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogueField {
    Product,
    Theme,
}

impl CatalogueField {
    /// La sorte d'entrée que ce champ admet.
    #[must_use]
    pub fn kind(self) -> CatalogueKind {
        match self {
            Self::Product => CatalogueKind::Product,
            Self::Theme => CatalogueKind::Theme,
        }
    }
}

/// Code stable d'une entrée : la même forme que les codes d'un article (`article_info::Codes`), pour les y rattacher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogueCode(String);

impl CatalogueCode {
    pub fn parse(text: &str) -> Result<Self, CatalogueError> {
        Codes::parse(&[text]).map_err(|_| CatalogueError::Code)?;
        Ok(Self(text.to_owned()))
    }
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Rang d'affichage, du plus petit au plus grand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct CataloguePosition(u16);

impl CataloguePosition {
    pub fn new(value: u16) -> Result<Self, CatalogueError> {
        if value <= limits::CATALOGUE_POSITION_MAX { Ok(Self(value)) } else { Err(CatalogueError::Position) }
    }
    pub fn parse(text: &str) -> Result<Self, CatalogueError> {
        Self::new(text.trim().parse().map_err(|_| CatalogueError::Position)?)
    }
    #[must_use]
    pub fn get(self) -> u16 {
        self.0
    }
}

/// Libellés FR, AR et EN : la même règle que ceux d'une étiquette.
pub fn labels(fr: &str, ar: &str, en: &str) -> Result<TagLabels, CatalogueError> {
    TagLabels::parse(fr, ar, en).map_err(|_| CatalogueError::Label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ac_p2_t33_item_id_keeps_its_value() {
        let text = "018f0000-0000-7000-8000-000000000001";
        let id = crate::CatalogueItemId::parse(text).map(|id| id.as_uuid().hyphenated().to_string());
        assert_eq!(id, Ok(text.to_owned()));
    }

    #[test]
    fn ac_p2_t33_code_and_position_are_bounded() {
        assert_eq!(CatalogueCode::parse("tv-mosquee").as_ref().map(CatalogueCode::as_str), Ok("tv-mosquee"));
        assert_eq!(CatalogueCode::parse("Télé"), Err(CatalogueError::Code));
        assert_eq!(CatalogueCode::parse(&"a".repeat(41)), Err(CatalogueError::Code));
        assert_eq!(CataloguePosition::parse("999").map(CataloguePosition::get), Ok(999));
        assert_eq!(CataloguePosition::parse("1000"), Err(CatalogueError::Position));
        for kind in CatalogueKind::ALL {
            assert_eq!(CatalogueKind::parse(kind.as_str()), Ok(kind));
        }
    }
}
