//! Catalogue de tags (P1-T11b, F-COLLAB-3) : slug, libellés par langue et couleur, convertis en types du domaine à la
//! frontière. Les mêmes règles sont des `CHECK` de la migration 0019 (un test compare les deux).

use crate::limits;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TagError {
    #[error("slug de tag invalide")]
    Slug,
    #[error("libellé de tag invalide")]
    Label,
    #[error("couleur de tag invalide")]
    Color,
    #[error("description de tag invalide")]
    Description,
}

/// Identifiant lisible et stable d'un tag : 1 à 40 caractères parmi `a-z`, `0-9` et `-`, jamais de `-` au début ni à la fin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagSlug(String);

impl TagSlug {
    pub fn parse(text: &str) -> Result<Self, TagError> {
        let edge_ok = |c: Option<char>| c.is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        let body_ok = text.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        let ok = text.len() <= limits::TAG_SLUG_MAX_CHARS
            && body_ok
            && edge_ok(text.chars().next())
            && edge_ok(text.chars().next_back());
        if ok { Ok(Self(text.to_owned())) } else { Err(TagError::Slug) }
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Libellé d'un tag dans chacune des trois langues, toutes obligatoires : 1 à 60 caractères, sans caractère de contrôle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagLabels {
    fr: String,
    ar: String,
    en: String,
}

fn label(text: &str) -> Result<String, TagError> {
    let count = text.chars().count();
    let ok = (1..=limits::TAG_LABEL_MAX_CHARS).contains(&count) && !text.chars().any(char::is_control);
    if ok { Ok(text.to_owned()) } else { Err(TagError::Label) }
}

impl TagLabels {
    pub fn parse(fr: &str, ar: &str, en: &str) -> Result<Self, TagError> {
        Ok(Self { fr: label(fr)?, ar: label(ar)?, en: label(en)? })
    }
    pub fn fr(&self) -> &str {
        &self.fr
    }
    pub fn ar(&self) -> &str {
        &self.ar
    }
    pub fn en(&self) -> &str {
        &self.en
    }
}

/// Couleur d'un tag : `#` puis six chiffres hexadécimaux en minuscules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagColor(String);

impl TagColor {
    pub fn parse(text: &str) -> Result<Self, TagError> {
        let digits = text.strip_prefix('#').ok_or(TagError::Color)?;
        let ok = digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if ok { Ok(Self(text.to_owned())) } else { Err(TagError::Color) }
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Description d'une étiquette, facultative, dans une langue libre : au plus `TAG_DESCRIPTION_MAX_CHARS` caractères,
/// sans caractère de contrôle. Vide : aucune.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TagDescription(String);

impl TagDescription {
    pub fn parse(text: &str) -> Result<Self, TagError> {
        let ok = text.chars().count() <= limits::TAG_DESCRIPTION_MAX_CHARS && !text.chars().any(char::is_control);
        if ok { Ok(Self(text.to_owned())) } else { Err(TagError::Description) }
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ac_p2_t26_description_bounded_without_controls() {
        let max = "é".repeat(limits::TAG_DESCRIPTION_MAX_CHARS);
        assert_eq!(TagDescription::parse(&max).map(|d| d.as_str().to_owned()), Ok(max.clone()));
        assert_eq!(TagDescription::parse("").map(|d| d.as_str().to_owned()), Ok(String::new()));
        assert_eq!(TagDescription::parse(&format!("{max}a")), Err(TagError::Description));
        assert_eq!(TagDescription::parse("a\nb"), Err(TagError::Description));
    }
}
