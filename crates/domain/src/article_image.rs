//! Images d'un article (P4-T1e, SPEC F-KB-1). Une image n'a qu'une adresse, dans le Markdown comme dans la page :
//! `/media/{uuid}`, en minuscules. Le texte dit donc à lui seul quelles images il cite.

use std::fmt;

use crate::article::{ArticleBody, ArticleError};
use crate::attachment::FileKind;
use crate::{ArticleImageId, limits};

const PATH: &str = "/media/";
const UUID_LEN: usize = 36;

#[must_use]
pub fn address(id: ArticleImageId) -> String {
    format!("{PATH}{}", id.as_uuid())
}

/// L'image de cette adresse, écrite exactement comme `address` l'écrit.
#[must_use]
pub fn parse_address(url: &str) -> Option<ArticleImageId> {
    let id = ArticleImageId::parse(url.strip_prefix(PATH)?).ok()?;
    (address(id) == url).then_some(id)
}

/// Les images que cite un article, sans double, dans l'ordre du texte ; `TooManyImages` au-delà de `ARTICLE_IMAGES_MAX`.
/// Toute adresse d'image du texte source compte, même dans un lien ou un bloc de code : le rendu n'affiche que des
/// images de cette liste, donc jamais une image que la publication n'aurait pas vérifiée. Une adresse collée à une
/// lettre ou à un chiffre est la fin d'une adresse plus longue (`https://ailleurs.org/media/…`) : elle ne compte pas.
pub fn cited(body: &ArticleBody) -> Result<Vec<ArticleImageId>, ArticleError> {
    let text = body.as_str();
    let mut found = Vec::new();
    for (at, _) in text.match_indices(PATH) {
        let (before, from) = text.split_at_checked(at).unwrap_or_default();
        let Some(id) = from.get(..PATH.len() + UUID_LEN).and_then(parse_address) else { continue };
        if before.ends_with(char::is_alphanumeric) || found.contains(&id) {
            continue;
        }
        if found.len() == limits::ARTICLE_IMAGES_MAX {
            return Err(ArticleError::TooManyImages);
        }
        found.push(id);
    }
    Ok(found)
}

/// Pourquoi une image envoyée est refusée.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ImageFileError {
    #[error("image trop lourde")]
    TooLarge,
    #[error("format d'image non accepté")]
    Format,
}

/// Une image envoyée par un auteur : JPEG, PNG, GIF ou WebP d'après son contenu, jamais d'après son nom. Elle n'est
/// jamais servie : le service `render` en fait une copie.
#[derive(Clone, PartialEq, Eq)]
pub struct ArticleImageFile(Vec<u8>);

/// La taille seulement : une image de brouillon ne part pas au journal.
impl fmt::Debug for ArticleImageFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ArticleImageFile({} octets)", self.0.len())
    }
}

impl ArticleImageFile {
    pub fn parse(content: Vec<u8>) -> Result<Self, ImageFileError> {
        if content.len() > limits::ARTICLE_IMAGE_MAX_BYTES {
            return Err(ImageFileError::TooLarge);
        }
        match FileKind::sniff(&content) {
            FileKind::Jpeg | FileKind::Png | FileKind::Gif | FileKind::Webp => Ok(Self(content)),
            _ => Err(ImageFileError::Format),
        }
    }
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// Copie PNG rendue par le service, vérifiée avant d'être gardée.
#[derive(Clone, PartialEq, Eq)]
pub struct ImageCopy {
    png: Vec<u8>,
    width: u32,
    height: u32,
}

impl fmt::Debug for ImageCopy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ImageCopy({} × {}, {} octets)", self.width, self.height, self.png.len())
    }
}

/// Pourquoi une image n'a pas de copie.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Sa copie dépasserait `ARTICLE_IMAGE_COPY_MAX_BYTES`.
    TooHeavy,
    Unreadable,
}

impl Refusal {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TooHeavy => "too_heavy",
            Self::Unreadable => "unreadable",
        }
    }
    #[must_use]
    pub fn parse(stored: &str) -> Option<Self> {
        [Self::TooHeavy, Self::Unreadable].into_iter().find(|refusal| refusal.as_str() == stored)
    }
}

impl ImageCopy {
    /// Largeur et hauteur viennent de l'en-tête du PNG, de 1 à `RENDER_MAX_SIDE` pixels.
    pub fn parse(png: Vec<u8>) -> Result<Self, Refusal> {
        if png.len() > limits::ARTICLE_IMAGE_COPY_MAX_BYTES {
            return Err(Refusal::TooHeavy);
        }
        // Signature (8 octets), longueur (4), « IHDR » (4), largeur (4), hauteur (4).
        let side = |from: usize| {
            let bytes = png.get(from..from + 4)?.try_into().ok()?;
            Some(u32::from_be_bytes(bytes)).filter(|side| (1..=limits::RENDER_MAX_SIDE).contains(side))
        };
        let header = FileKind::sniff(&png) == FileKind::Png && png.get(12..16) == Some(b"IHDR");
        match (header, side(16), side(20)) {
            (true, Some(width), Some(height)) => Ok(Self { png, width, height }),
            _ => Err(Refusal::Unreadable),
        }
    }
    #[must_use]
    pub fn png(&self) -> &[u8] {
        &self.png
    }
    #[must_use]
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}
