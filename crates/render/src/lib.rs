//! Copie reconstruite d'une image reçue (P1-T7b, décision de Bello du 8 déc. 2026) : jamais l'original à l'écran. Le
//! contenu est décodé puis réencodé en PNG, sans aucune métadonnée (EXIF, profil, commentaires), orienté, borné en taille.
//! Ce code tourne dans un processus isolé sans réseau (T7b2) ; ici, une fonction pure sur des octets.

use std::io::Cursor;

use domain::attachment::FileKind;
use domain::limits;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};

/// Pourquoi aucune copie n'a été produite. Le détail du décodeur n'est pas gardé : il peut citer du contenu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RenderError {
    /// Format hors des quatre admis (JPEG, PNG, GIF, WebP) : HEIC, vidéo, PDF, quarantaine.
    #[error("format non pris en charge")]
    Unsupported,
    /// Trop de pixels ou trop grand : refusé avant tout décodage.
    #[error("image trop grande")]
    TooLarge,
    /// Contenu qui n'est pas l'image annoncée par sa signature, tronqué ou piégé.
    #[error("image illisible")]
    Corrupt,
}

/// La copie : un PNG sans métadonnées et ses dimensions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

fn format_of(kind: FileKind) -> Option<ImageFormat> {
    match kind {
        FileKind::Jpeg => Some(ImageFormat::Jpeg),
        FileKind::Png => Some(ImageFormat::Png),
        FileKind::Gif => Some(ImageFormat::Gif),
        FileKind::Webp => Some(ImageFormat::WebP),
        _ => None,
    }
}

/// `kind` vient de `FileKind::sniff` (le contenu, jamais le type annoncé). Un GIF animé donne sa première image.
pub fn render_image(content: &[u8], kind: FileKind) -> Result<Rendered, RenderError> {
    let format = format_of(kind).ok_or(RenderError::Unsupported)?;
    if content.len() > limits::MAX_RAW_EMAIL_BYTES {
        return Err(RenderError::TooLarge);
    }
    let mut decoding = Limits::default();
    decoding.max_image_width = Some(limits::RENDER_MAX_INPUT_SIDE);
    decoding.max_image_height = Some(limits::RENDER_MAX_INPUT_SIDE);
    decoding.max_alloc = Some(limits::RENDER_MAX_ALLOC_BYTES);
    let mut reader = ImageReader::with_format(Cursor::new(content), format);
    reader.limits(decoding);
    let mut decoder = reader.into_decoder().map_err(|e| classify(&e))?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > limits::RENDER_MAX_PIXELS {
        return Err(RenderError::TooLarge);
    }
    let orientation = decoder.orientation().map_err(|e| classify(&e))?;
    let mut picture = DynamicImage::from_decoder(decoder).map_err(|e| classify(&e))?;
    picture.apply_orientation(orientation);
    if picture.width() > limits::RENDER_MAX_SIDE || picture.height() > limits::RENDER_MAX_SIDE {
        picture = picture.thumbnail(limits::RENDER_MAX_SIDE, limits::RENDER_MAX_SIDE);
    }
    // Pixels seuls : le réencodage RGBA n'emporte ni profil de couleur, ni EXIF, ni commentaire de l'original.
    let picture = DynamicImage::ImageRgba8(picture.to_rgba8());
    let mut png = Cursor::new(Vec::new());
    picture.write_to(&mut png, ImageFormat::Png).map_err(|_| RenderError::Corrupt)?;
    Ok(Rendered { png: png.into_inner(), width: picture.width(), height: picture.height() })
}

fn classify(error: &image::ImageError) -> RenderError {
    match error {
        image::ImageError::Limits(_) => RenderError::TooLarge,
        image::ImageError::Unsupported(_) => RenderError::Unsupported,
        _ => RenderError::Corrupt,
    }
}
