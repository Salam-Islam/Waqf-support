//! Copie reconstruite d'une image reçue (P1-T7b, décision de Bello du 8 déc. 2026) ou de la première page d'un PDF (P1-T7b3) :
//! jamais l'original à l'écran. Le contenu est décodé puis réencodé en PNG, sans aucune métadonnée (EXIF, profil, commentaires), orienté, borné en taille.
//! Ce code tourne dans un processus isolé sans réseau (T7b2) ; ici, une fonction pure sur des octets.

pub mod exchange;
mod pdf;

use std::io::Cursor;

use domain::attachment::FileKind;
use domain::limits;
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, Rgb, RgbImage, RgbaImage};

/// Pourquoi aucune copie n'a été produite. Le détail du décodeur n'est pas gardé : il peut citer du contenu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RenderError {
    /// Format hors des cinq admis (JPEG, PNG, GIF, WebP, PDF) : HEIC, vidéo, quarantaine ; PDF à mot de passe ou dessiné en partie.
    #[error("format non pris en charge")]
    Unsupported,
    /// Trop de pixels ou trop grand : refusé avant tout décodage.
    #[error("image trop grande")]
    TooLarge,
    /// Contenu qui n'est pas l'image annoncée par sa signature, tronqué ou piégé.
    #[error("image illisible")]
    Corrupt,
}

/// La copie : un PNG sans métadonnées et ses dimensions, avec sa vignette JPEG pour l'aperçu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    pub png: Vec<u8>,
    pub thumbnail: Vec<u8>,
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
    if content.len() > limits::MAX_RAW_EMAIL_BYTES {
        return Err(RenderError::TooLarge);
    }
    if kind == FileKind::Pdf {
        return copy_of(pdf::first_page(content)?);
    }
    let format = format_of(kind).ok_or(RenderError::Unsupported)?;
    if kind == FileKind::Webp {
        check_webp(content)?;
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
    // Les décodeurs n'appliquent pas tous `max_alloc` à leur sortie : le tampon décodé est borné ici.
    if decoder.total_bytes() > limits::RENDER_MAX_ALLOC_BYTES {
        return Err(RenderError::TooLarge);
    }
    let orientation = decoder.orientation().map_err(|e| classify(&e))?;
    let mut picture = DynamicImage::from_decoder(decoder).map_err(|e| classify(&e))?;
    // Réduit avant d'orienter : la rotation ne copie jamais l'image en taille pleine.
    if picture.width() > limits::RENDER_MAX_SIDE || picture.height() > limits::RENDER_MAX_SIDE {
        picture = picture.thumbnail(limits::RENDER_MAX_SIDE, limits::RENDER_MAX_SIDE);
    }
    picture.apply_orientation(orientation);
    // Pixels seuls : le réencodage RGBA n'emporte ni profil de couleur, ni EXIF, ni commentaire de l'original.
    copy_of(picture.to_rgba8())
}

/// Le PNG et sa vignette, tirés de ces seuls pixels.
fn copy_of(pixels: RgbaImage) -> Result<Rendered, RenderError> {
    let thumbnail = thumbnail(&pixels)?;
    let picture = DynamicImage::ImageRgba8(pixels);
    let mut png = Cursor::new(Vec::new());
    picture.write_to(&mut png, ImageFormat::Png).map_err(|_| RenderError::Corrupt)?;
    Ok(Rendered { png: png.into_inner(), thumbnail, width: picture.width(), height: picture.height() })
}

const THUMBNAIL_QUALITY: u8 = 80;

/// Vignette JPEG tirée des pixels de la copie, jamais agrandie. Le JPEG n'a pas de transparence : fond blanc.
fn thumbnail(pixels: &RgbaImage) -> Result<Vec<u8>, RenderError> {
    let (width, height) = (limits::RENDER_THUMBNAIL_WIDTH, limits::RENDER_THUMBNAIL_HEIGHT);
    let mut opaque = RgbImage::new(pixels.width(), pixels.height());
    for (to, from) in opaque.pixels_mut().zip(pixels.pixels()) {
        let [red, green, blue, alpha] = from.0;
        let on_white = |c: u8| 255 - (u16::from(255 - c) * u16::from(alpha) / 255) as u8;
        *to = Rgb([on_white(red), on_white(green), on_white(blue)]);
    }
    let picture = DynamicImage::ImageRgb8(opaque).thumbnail(width.min(pixels.width()), height.min(pixels.height()));
    let mut jpeg = Vec::new();
    picture
        .write_with_encoder(JpegEncoder::new_with_quality(&mut jpeg, THUMBNAIL_QUALITY))
        .map_err(|_| RenderError::Corrupt)?;
    Ok(jpeg)
}

fn classify(error: &image::ImageError) -> RenderError {
    match error {
        image::ImageError::Limits(_) => RenderError::TooLarge,
        image::ImageError::Unsupported(_) => RenderError::Unsupported,
        _ => RenderError::Corrupt,
    }
}

/// Le décodeur WebP ne reçoit ni `max_alloc` ni borne sur les blocs : un bloc annonçant 4 Gio, ou un VP8 dont les
/// dimensions internes dépassent le canevas, alloue avant tout contrôle. Le conteneur RIFF est donc parcouru ici :
/// tout bloc plus grand que le reste du fichier est refusé, comme tout bloc d'image (`VP8 `, `VP8L`) ou canevas
/// (`VP8X`) de plus de `RENDER_MAX_PIXELS`, ou trop court pour porter ses dimensions (le décodeur lirait la suite). Un WebP animé n'est pas pris en charge.
pub fn check_webp(content: &[u8]) -> Result<(), RenderError> {
    if content.get(..4) != Some(b"RIFF") || content.get(8..12) != Some(b"WEBP") {
        return Err(RenderError::Corrupt);
    }
    let mut position = 12usize;
    while let Some(header) = content.get(position..position.saturating_add(8)) {
        let (fourcc, size) = header.split_at(4);
        let size = u32::from_le_bytes(size.try_into().map_err(|_| RenderError::Corrupt)?);
        let start = position.saturating_add(8);
        let size = usize::try_from(size).map_err(|_| RenderError::Corrupt)?;
        let body = content.get(start..start.saturating_add(size)).ok_or(RenderError::Corrupt)?;
        let byte = |i: usize| u32::from(body.get(i).copied().unwrap_or(0));
        let pixels = match fourcc {
            b"VP8X" if size >= 10 => {
                if byte(0) & 0x02 != 0 {
                    return Err(RenderError::Unsupported);
                }
                let side = |i: usize| (byte(i) | byte(i + 1) << 8 | byte(i + 2) << 16) + 1;
                u64::from(side(4)) * u64::from(side(7))
            }
            b"VP8 " if size >= 10 => {
                let side = |i: usize| (byte(i) | byte(i + 1) << 8) & 0x3FFF;
                u64::from(side(6)) * u64::from(side(8))
            }
            b"VP8L" if size >= 5 => {
                let bits = byte(1) | byte(2) << 8 | byte(3) << 16 | byte(4) << 24;
                u64::from((bits & 0x3FFF) + 1) * u64::from(((bits >> 14) & 0x3FFF) + 1)
            }
            b"VP8X" | b"VP8 " | b"VP8L" => return Err(RenderError::Corrupt),
            _ => 0,
        };
        if pixels > limits::RENDER_MAX_PIXELS {
            return Err(RenderError::TooLarge);
        }
        position = start.saturating_add(size).saturating_add(size & 1);
    }
    Ok(())
}
