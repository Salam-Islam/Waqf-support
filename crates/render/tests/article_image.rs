//! P4-T1e : poids de la copie d'une image du centre d'aide.

use std::io::Cursor;

use domain::attachment::FileKind;
use domain::limits;
use image::{DynamicImage, ImageFormat, RgbImage};
use render::render_image;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Une image opaque à la plus grande taille gardée : un dégradé, avec un bruit de ± `grain` niveaux sur 255. Rend le
/// poids de sa copie par le vrai `render_image`.
fn copy_bytes(grain: u8) -> Result<usize, Box<dyn std::error::Error>> {
    let side = limits::RENDER_MAX_SIDE;
    // Générateur xorshift à graine fixe : le même bruit à chaque essai.
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    let spread = u64::from(grain) * 2 + 1;
    let picture = RgbImage::from_fn(side, side, |x, y| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let base = u64::from((x + y) * (255 - u32::from(grain) * 2) / (2 * side));
        image::Rgb([16, 32, 48].map(|shift| (base + (seed >> shift) % spread) as u8))
    });
    let mut png = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(picture).write_to(&mut png, ImageFormat::Png)?;
    let copy = render_image(png.get_ref(), FileKind::Png)?;
    assert_eq!((copy.width, copy.height), (side, side));
    Ok(copy.png.len())
}

/// Une photo opaque de 1600 × 1600 à très gros grain passe. Du bruit pur, non : la copie garde un canal de transparence
/// (RGBA) et pèse alors 10,2 Mo (mesuré).
#[test]
fn ac_p4_t1e_grainy_opaque_copy_is_kept() -> TestResult {
    let bytes = copy_bytes(24)?;
    assert!(bytes <= limits::ARTICLE_IMAGE_COPY_MAX_BYTES, "{bytes} octets");
    Ok(())
}
