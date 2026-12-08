//! P1-T7b : copie reconstruite des images. Images synthétiques fabriquées dans le test.

use std::io::Cursor;

use domain::attachment::FileKind;
use image::{DynamicImage, ImageFormat, RgbaImage};
use render::{RenderError, render_image};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const MARK: &[u8] = b"SECRET-MARK-GPS-48.85N";

fn sample(width: u32, height: u32, format: ImageFormat) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let pixels = RgbaImage::from_fn(width, height, |x, y| image::Rgba([(x % 251) as u8, (y % 241) as u8, 90, 255]));
    let mut out = Cursor::new(Vec::new());
    let picture = if format == ImageFormat::Jpeg {
        DynamicImage::ImageRgb8(DynamicImage::ImageRgba8(pixels).to_rgb8())
    } else {
        DynamicImage::ImageRgba8(pixels)
    };
    picture.write_to(&mut out, format)?;
    Ok(out.into_inner())
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut chunk = (data.len() as u32).to_be_bytes().to_vec();
    let body: Vec<u8> = kind.iter().chain(data).copied().collect();
    chunk.extend_from_slice(&body);
    chunk.extend_from_slice(&crc32(&body).to_be_bytes());
    chunk
}

/// PNG qui annonce ces dimensions : en-tête IHDR (8 bits, RGBA), aucune donnée d'image, fin. Le refus doit venir de
/// l'en-tête, avant tout décodage.
fn png_claiming(width: u32, height: u32) -> Vec<u8> {
    let mut ihdr = [width.to_be_bytes(), height.to_be_bytes()].concat();
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    out.extend(png_chunk(b"IHDR", &ihdr));
    out.extend(png_chunk(b"IDAT", &[0x78, 0x9C, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01]));
    out.extend(png_chunk(b"IEND", &[]));
    out
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn ac_p1_t7_render_every_listed_format() -> TestResult {
    for (kind, format) in [
        (FileKind::Png, ImageFormat::Png),
        (FileKind::Jpeg, ImageFormat::Jpeg),
        (FileKind::Gif, ImageFormat::Gif),
        (FileKind::Webp, ImageFormat::WebP),
    ] {
        let rendered = render_image(&sample(40, 30, format)?, kind)?;
        assert_eq!((rendered.width, rendered.height), (40, 30), "{kind:?}");
        assert!(rendered.png.starts_with(&[0x89, b'P', b'N', b'G']), "{kind:?}");
    }
    Ok(())
}

#[test]
fn ac_p1_t7_render_big_image_is_resized() -> TestResult {
    let rendered = render_image(&sample(3200, 1600, ImageFormat::Png)?, FileKind::Png)?;
    assert_eq!((rendered.width, rendered.height), (1600, 800));
    Ok(())
}

/// Texte d'un PNG (`tEXt`) et commentaire JPEG (`COM`) : rien n'est recopié dans la copie.
#[test]
fn ac_p1_t7_render_strips_metadata() -> TestResult {
    let png = sample(16, 16, ImageFormat::Png)?;
    let (head, tail) = png.split_at(33);
    let mut with_text = head.to_vec();
    with_text.extend(png_chunk(b"tEXt", &[b"Comment\0", MARK].concat()));
    with_text.extend_from_slice(tail);
    assert!(contains(&with_text, MARK));
    assert!(!contains(&render_image(&with_text, FileKind::Png)?.png, MARK));

    let jpeg = sample(16, 16, ImageFormat::Jpeg)?;
    let (soi, rest) = jpeg.split_at(2);
    let mut with_comment = soi.to_vec();
    with_comment.extend_from_slice(&[0xFF, 0xFE]);
    with_comment.extend_from_slice(&u16::try_from(MARK.len() + 2)?.to_be_bytes());
    with_comment.extend_from_slice(MARK);
    with_comment.extend_from_slice(rest);
    assert!(contains(&with_comment, MARK));
    assert!(!contains(&render_image(&with_comment, FileKind::Jpeg)?.png, MARK));
    Ok(())
}

/// L'orientation EXIF est appliquée (le téléphone tenu en travers), puis l'EXIF disparaît.
#[test]
fn ac_p1_t7_render_applies_exif_orientation() -> TestResult {
    let jpeg = sample(20, 10, ImageFormat::Jpeg)?;
    // APP1 « Exif » : orientation 6 (rotation de 90°).
    let tiff: Vec<u8> = [
        b"II*\0".as_slice(),
        &8u32.to_le_bytes(),
        &1u16.to_le_bytes(),
        &0x0112u16.to_le_bytes(),
        &3u16.to_le_bytes(),
        &1u32.to_le_bytes(),
        &6u16.to_le_bytes(),
        &[0, 0],
        &0u32.to_le_bytes(),
    ]
    .concat();
    let payload = [b"Exif\0\0".as_slice(), &tiff].concat();
    let (soi, rest) = jpeg.split_at(2);
    let mut tagged = soi.to_vec();
    tagged.extend_from_slice(&[0xFF, 0xE1]);
    tagged.extend_from_slice(&u16::try_from(payload.len() + 2)?.to_be_bytes());
    tagged.extend_from_slice(&payload);
    tagged.extend_from_slice(rest);
    let rendered = render_image(&tagged, FileKind::Jpeg)?;
    assert_eq!((rendered.width, rendered.height), (10, 20));
    Ok(())
}

/// Dimensions annoncées énormes (bombe de décompression) : refusées avant le décodage, sans allocation.
#[test]
fn ac_p1_t7_render_rejects_decompression_bomb() -> TestResult {
    for (width, height) in [(40_000, 40_000), (10_000, 10_000), (u32::MAX, u32::MAX)] {
        let bomb = png_claiming(width, height);
        assert_eq!(render_image(&bomb, FileKind::Png), Err(RenderError::TooLarge), "{width}x{height}");
    }
    Ok(())
}

#[test]
fn ac_p1_t7_render_refuses_truncated_and_wrong_content() -> TestResult {
    let png = sample(64, 64, ImageFormat::Png)?;
    let (half, _) = png.split_at(png.len() / 2);
    assert_eq!(render_image(half, FileKind::Png), Err(RenderError::Corrupt));
    // Signature PNG annoncée, contenu qui n'en est pas un : jamais servi tel quel.
    assert_eq!(render_image(b"<html><script>alert(1)</script>", FileKind::Png), Err(RenderError::Corrupt));
    assert_eq!(render_image(&sample(8, 8, ImageFormat::Jpeg)?, FileKind::Png), Err(RenderError::Corrupt));
    assert_eq!(render_image(&[], FileKind::Gif), Err(RenderError::Corrupt));
    Ok(())
}

#[test]
fn ac_p1_t7_render_refuses_other_kinds() {
    for kind in [FileKind::Pdf, FileKind::Heic, FileKind::Mp4, FileKind::Mov, FileKind::Webm, FileKind::Other] {
        assert_eq!(render_image(b"anything", kind), Err(RenderError::Unsupported), "{kind:?}");
    }
}
