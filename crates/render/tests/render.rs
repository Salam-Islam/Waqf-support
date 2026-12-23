//! P1-T7b : copie reconstruite des images. Images synthétiques fabriquées dans le test.

use std::io::Cursor;

use domain::attachment::FileKind;
use domain::limits;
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
    let rendered = render_image(&with_text, FileKind::Png)?;
    assert!(!contains(&rendered.png, MARK) && !contains(&rendered.thumbnail, MARK));

    let jpeg = sample(16, 16, ImageFormat::Jpeg)?;
    let (soi, rest) = jpeg.split_at(2);
    let mut with_comment = soi.to_vec();
    with_comment.extend_from_slice(&[0xFF, 0xFE]);
    with_comment.extend_from_slice(&u16::try_from(MARK.len() + 2)?.to_be_bytes());
    with_comment.extend_from_slice(MARK);
    with_comment.extend_from_slice(rest);
    assert!(contains(&with_comment, MARK));
    let rendered = render_image(&with_comment, FileKind::Jpeg)?;
    assert!(!contains(&rendered.png, MARK) && !contains(&rendered.thumbnail, MARK));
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
    assert_eq!(thumbnail_size(&rendered.thumbnail)?, (10, 20), "la vignette aussi");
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

fn riff(chunks: &[Vec<u8>]) -> Vec<u8> {
    let body: Vec<u8> = [b"WEBP".to_vec(), chunks.concat()].concat();
    [b"RIFF".to_vec(), u32::try_from(body.len()).unwrap_or(0).to_le_bytes().to_vec(), body].concat()
}

fn riff_chunk(fourcc: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = fourcc.to_vec();
    out.extend_from_slice(&u32::try_from(data.len()).unwrap_or(0).to_le_bytes());
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
    out
}

/// Bloc `EXIF` de 4 Gio annoncé dans un fichier de quelques octets : refusé sans allouer (le décodeur WebP le ferait).
#[test]
fn ac_p1_t7_render_webp_huge_chunk_refused_before_decoding() -> TestResult {
    let mut vp8x = vec![0x08, 0, 0, 0];
    vp8x.extend_from_slice(&[3, 0, 0, 3, 0, 0]);
    let mut evil = riff(&[riff_chunk(b"VP8X", &vp8x), riff_chunk(b"VP8L", &[0x2F, 3, 0, 0, 0])]);
    evil.extend_from_slice(b"EXIF");
    evil.extend_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
    assert_eq!(render::check_webp(&evil), Err(RenderError::Corrupt));
    assert_eq!(render_image(&evil, FileKind::Webp), Err(RenderError::Corrupt));
    Ok(())
}

/// Canevas minuscule mais image interne énorme (VP8L 16383 x 16383) : refusée avant le décodage.
#[test]
fn ac_p1_t7_render_webp_inner_size_over_canvas_refused() -> TestResult {
    let mut vp8x = vec![0, 0, 0, 0];
    vp8x.extend_from_slice(&[9, 0, 0, 9, 0, 0]);
    let bits: u32 = 16_382 | (16_382 << 14);
    let mut vp8l = vec![0x2F];
    vp8l.extend_from_slice(&bits.to_le_bytes());
    let evil = riff(&[riff_chunk(b"VP8X", &vp8x), riff_chunk(b"VP8L", &vp8l)]);
    assert_eq!(render_image(&evil, FileKind::Webp), Err(RenderError::TooLarge));
    // Un vrai WebP passe le même contrôle.
    assert_eq!(render::check_webp(&sample(8, 8, ImageFormat::WebP)?), Ok(()));
    Ok(())
}

#[test]
fn ac_p1_t7_render_animated_webp_unsupported() {
    let mut vp8x = vec![0x02, 0, 0, 0];
    vp8x.extend_from_slice(&[3, 0, 0, 3, 0, 0]);
    assert_eq!(render_image(&riff(&[riff_chunk(b"VP8X", &vp8x)]), FileKind::Webp), Err(RenderError::Unsupported));
}

/// Audit du 22 déc. 2026 (m8) : un bloc d'image ou de canevas trop court pour porter ses dimensions est refusé. Le décodeur
/// lirait la suite du fichier à sa place : ni les dimensions ni le drapeau d'animation n'auraient été contrôlés.
#[test]
fn ac_p1_t7_render_webp_truncated_header_chunk_refused() -> TestResult {
    for (fourcc, needed) in [(b"VP8X", 10), (b"VP8 ", 10), (b"VP8L", 5)] {
        for size in [0, needed - 1] {
            let evil = riff(&[riff_chunk(fourcc, &vec![0; size]), riff_chunk(b"VP8L", &[0x2F, 3, 0, 0, 0])]);
            assert_eq!(render::check_webp(&evil), Err(RenderError::Corrupt), "{fourcc:?} {size}");
        }
        let whole = riff(&[riff_chunk(fourcc, &vec![0; needed])]);
        assert_eq!(render::check_webp(&whole), Ok(()), "{fourcc:?}");
    }
    Ok(())
}

/// JPEG et GIF qui annoncent des dimensions énormes dans leur en-tête : refusés avant le décodage.
#[test]
fn ac_p1_t7_render_jpeg_and_gif_bombs_refused() -> TestResult {
    let mut jpeg = sample(8, 8, ImageFormat::Jpeg)?;
    let sof = jpeg.windows(2).position(|w| w == [0xFF, 0xC0]).ok_or("SOF0 absent")?;
    for (height, width) in [(9_000u16, 9_000u16), (20_000, 20_000)] {
        let dims = [height.to_be_bytes(), width.to_be_bytes()].concat();
        jpeg.splice(sof + 5..sof + 9, dims);
        assert_eq!(render_image(&jpeg, FileKind::Jpeg), Err(RenderError::TooLarge), "jpeg {width}x{height}");
    }
    let mut gif = sample(8, 8, ImageFormat::Gif)?;
    for side in [9_000u16, 20_000] {
        let dims = [side.to_le_bytes(), side.to_le_bytes()].concat();
        gif.splice(6..10, dims);
        assert_eq!(render_image(&gif, FileKind::Gif), Err(RenderError::TooLarge), "gif {side}");
    }
    Ok(())
}

fn thumbnail_size(content: &[u8]) -> Result<(u32, u32), Box<dyn std::error::Error>> {
    let picture = image::load_from_memory_with_format(content, ImageFormat::Jpeg)?;
    Ok((picture.width(), picture.height()))
}

/// Audit du 22 déc. 2026 (R3) : avec la copie, une vignette JPEG qui tient dans le cadre de l'écran en double densité,
/// proportions gardées ; une image plus petite n'est jamais agrandie.
#[test]
fn ac_p1_t7_render_thumbnail_fits_the_preview() -> TestResult {
    for ((width, height), expected) in [
        ((640, 480), (320, 240)),
        ((640, 320), (320, 160)),
        ((480, 640), (180, 240)),
        ((321, 10), (320, 10)),
        ((10, 241), (10, 240)),
        ((40, 30), (40, 30)),
    ] {
        let rendered = render_image(&sample(width, height, ImageFormat::Png)?, FileKind::Png)?;
        assert_eq!(FileKind::sniff(&rendered.thumbnail), FileKind::Jpeg);
        assert_eq!(thumbnail_size(&rendered.thumbnail)?, expected, "{width}x{height}");
    }
    Ok(())
}

/// PNG de bruit pur : sans aucune redondance, comme le grain d'une photo.
fn noise(width: u32, height: u32) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut state = 1_u32;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state.to_le_bytes()[1]
    };
    let pixels = RgbaImage::from_fn(width, height, |_, _| image::Rgba([next(), next(), next(), 255]));
    let mut out = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(pixels).write_to(&mut out, ImageFormat::Png)?;
    Ok(out.into_inner())
}

/// Le pire contenu tient sous le poids que `app` et la base admettent ; pour une photo plus grande que le cadre, la
/// vignette pèse au moins dix fois moins que la copie.
#[test]
fn ac_p1_t7_render_thumbnail_is_light() -> TestResult {
    let worst = render_image(&noise(320, 240)?, FileKind::Png)?.thumbnail.len();
    assert!((50_000..=limits::RENDER_THUMBNAIL_MAX_BYTES).contains(&worst), "{worst}");
    let photo = render_image(&noise(960, 720)?, FileKind::Png)?;
    assert!(photo.thumbnail.len() * 10 < photo.png.len(), "{} contre {}", photo.thumbnail.len(), photo.png.len());
    Ok(())
}

/// Le JPEG n'a pas de transparence : le fond devient blanc, jamais noir (un logo sombre resterait invisible).
#[test]
fn ac_p1_t7_render_thumbnail_transparency_becomes_white() -> TestResult {
    let pixels = RgbaImage::from_fn(64, 32, |x, _| image::Rgba([0, 0, 0, if x < 32 { 0 } else { 255 }]));
    let mut content = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(pixels).write_to(&mut content, ImageFormat::Png)?;
    let rendered = render_image(&content.into_inner(), FileKind::Png)?;
    let thumbnail = image::load_from_memory_with_format(&rendered.thumbnail, ImageFormat::Jpeg)?.to_rgb8();
    assert!(thumbnail.get_pixel(8, 16).0.iter().all(|c| *c > 240), "transparent : blanc");
    assert!(thumbnail.get_pixel(56, 16).0.iter().all(|c| *c < 15), "opaque : inchangé");
    Ok(())
}
