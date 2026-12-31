//! P1-T7b3 : copie de la première page d'un PDF reçu. PDF synthétiques écrits dans le test, sauf `fixtures/arabe.pdf` (une phrase
//! inventée, imprimée par Chromium avec une police libre).

use std::io::Cursor;

use domain::attachment::FileKind;
use domain::limits;
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use render::exchange::{self, ExchangeError};
use render::{RenderError, Rendered, render_image};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const RED: Rgba<u8> = Rgba([255, 0, 0, 255]);
const WHITE: Rgba<u8> = Rgba([255, 255, 255, 255]);

/// Un PDF fait de ces objets, numérotés à partir de 1 ; `trailer` complète la fin (`/Root 1 0 R` y est déjà).
fn pdf(objects: &[Vec<u8>], trailer: &str) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for (i, object) in objects.iter().enumerate() {
        table.push_str(&format!("{:010} 00000 n \n", out.len()));
        out.extend(format!("{} 0 obj\n", i + 1).bytes());
        out.extend(object);
        out.extend(b"\nendobj\n");
    }
    let start = out.len();
    out.extend(table.bytes());
    let size = objects.len() + 1;
    out.extend(format!("trailer<</Size {size}/Root 1 0 R{trailer}>>\nstartxref\n{start}\n%%EOF").bytes());
    out
}

fn stream(dict: &str, content: &[u8]) -> Vec<u8> {
    let mut out = format!("<<{dict}/Length {}>>stream\n", content.len()).into_bytes();
    out.extend(content);
    out.extend(b"\nendstream");
    out
}

/// Une page de cette taille (points), avec ces dessins et ces ressources ; `more` commence à l'objet 5.
fn page(media: &str, drawing: &str, resources: &str, more: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let mut objects = vec![
        b"<</Type/Catalog/Pages 2 0 R>>".to_vec(),
        b"<</Type/Pages/Kids[3 0 R]/Count 1>>".to_vec(),
        format!("<</Type/Page/Parent 2 0 R/MediaBox[{media}]/Contents 4 0 R/Resources<<{resources}>>>>").into_bytes(),
        stream("", drawing.as_bytes()),
    ];
    objects.extend_from_slice(more);
    objects
}

fn copy(content: &[u8]) -> Result<Rendered, RenderError> {
    render_image(content, FileKind::Pdf)
}

fn pixels(rendered: &Rendered) -> TestResult<RgbaImage> {
    Ok(image::load_from_memory_with_format(&rendered.png, ImageFormat::Png)?.to_rgba8())
}

/// La première page seule, entière, à l'endroit et sur fond blanc, avec sa vignette.
#[test]
fn ac_p1_t7_pdf_first_page_is_drawn() -> TestResult {
    let mut objects = page("0 0 200 100", "1 0 0 rg 0 50 100 50 re f", "", &[]);
    objects[1] = b"<</Type/Pages/Kids[3 0 R 5 0 R]/Count 2>>".to_vec();
    objects.push(b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 50 50]>>".to_vec());
    let rendered = copy(&pdf(&objects, ""))?;
    assert_eq!((rendered.width, rendered.height), (limits::RENDER_MAX_SIDE, limits::RENDER_MAX_SIDE / 2));
    let picture = pixels(&rendered)?;
    // L'origine d'un PDF est en bas à gauche : le rectangle rouge est en haut à gauche de la copie.
    assert_eq!((picture.get_pixel(400, 200), picture.get_pixel(400, 600)), (&RED, &WHITE));
    assert_eq!((picture.get_pixel(1200, 200), picture.get_pixel(1200, 600)), (&WHITE, &WHITE));
    let small = image::load_from_memory_with_format(&rendered.thumbnail, ImageFormat::Jpeg)?;
    assert_eq!((small.width(), small.height()), (320, 160));
    Ok(())
}

/// Rien du fichier ne passe dans la copie, sauf les pixels : ni titre, ni script, ni lien, ni fichier joint.
#[test]
fn ac_p1_t7_pdf_copy_keeps_only_pixels() -> TestResult {
    let mark = "SECRET-MARK";
    let mut objects = page("0 0 100 100", "1 0 0 rg 0 0 100 100 re f", "", &[]);
    objects[0] = format!("<</Type/Catalog/Pages 2 0 R/OpenAction<</S/JavaScript/JS({mark})>>>>").into_bytes();
    objects.push(format!("<</Title({mark})/Author({mark})>>").into_bytes());
    let rendered = copy(&pdf(&objects, "/Info 5 0 R"))?;
    for content in [&rendered.png, &rendered.thumbnail] {
        assert!(!content.windows(mark.len()).any(|w| w == mark.as_bytes()));
    }
    let mut chunks = Vec::new();
    let mut at = 8;
    while let Some(head) = rendered.png.get(at..at + 8) {
        chunks.push(String::from_utf8_lossy(&head[4..]).into_owned());
        at += 12 + u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
    }
    chunks.dedup();
    assert_eq!(chunks, ["IHDR", "IDAT", "IEND"], "aucune métadonnée");
    Ok(())
}

/// Une attestation en arabe, police jointe au fichier : le texte est dessiné, à droite de la page.
#[test]
fn ac_p1_t7_pdf_arabic_text_is_drawn() -> TestResult {
    let picture = pixels(&copy(include_bytes!("fixtures/arabe.pdf"))?)?;
    let dark = |from: u32, to: u32| {
        picture.enumerate_pixels().filter(|(x, _, p)| (from..to).contains(x) && p.0[0] < 128).count()
    };
    let half = picture.width() / 2;
    assert!(dark(half, picture.width()) > 5_000, "texte dessiné : {}", dark(half, picture.width()));
    assert!(dark(half, picture.width()) > dark(0, half), "aligné à droite");
    Ok(())
}

/// Un document scanné : une photo JPEG dans une page.
#[test]
fn ac_p1_t7_pdf_scan_is_drawn() -> TestResult {
    let mut jpeg = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(RgbaImage::from_pixel(64, 64, RED)).to_rgb8().write_to(&mut jpeg, ImageFormat::Jpeg)?;
    let dict =
        "/Type/XObject/Subtype/Image/Width 64/Height 64/ColorSpace/DeviceRGB/BitsPerComponent 8/Filter/DCTDecode";
    let scan = |content: &[u8]| {
        pdf(&page("0 0 100 100", "100 0 0 100 0 0 cm /I Do", "/XObject<</I 5 0 R>>", &[stream(dict, content)]), "")
    };
    let picture = pixels(&copy(&scan(jpeg.get_ref()))?)?;
    let center = picture.get_pixel(800, 800).0;
    assert!(center[0] > 240 && center[1] < 15 && center[2] < 15, "{center:?}");
    // La photo abîmée : pas de page blanche qui passerait pour le document.
    assert_eq!(copy(&scan(b"pas un JPEG")), Err(RenderError::Unsupported));
    Ok(())
}

/// Texte dont la police n'est pas dans le fichier : une police latine est remplacée ; une police à grand jeu de caractères ne l'est
/// pas, quel que soit son nom : l'arabe sortirait en vides ou en fausses lettres.
#[test]
fn ac_p1_t7_pdf_missing_font_is_refused_unless_latin() -> TestResult {
    let text = |font: &str, shown: &str, more: &[Vec<u8>]| {
        let drawing = format!("BT /F 40 Tf 10 30 Td {shown} Tj ET");
        copy(&pdf(&page("0 0 200 100", &drawing, &format!("/Font<</F {font}>>"), more), ""))
    };
    let latin = text("<</Type/Font/Subtype/TrueType/BaseFont/Inconnue>>", "(Mosque)", &[])?;
    assert!(pixels(&latin)?.pixels().filter(|p| p.0[0] < 128).count() > 5_000, "texte latin dessiné");
    for name in ["Inconnue", "ArialMT", "NotoSansArabic"] {
        let part = format!(
            "<</Type/Font/Subtype/CIDFontType2/BaseFont/{name}/CIDSystemInfo<</Registry(Adobe)/Ordering(Identity)/Supplement 0>>/FontDescriptor<</Type/FontDescriptor/FontName/{name}/Flags 4>>>>"
        );
        let whole = format!("<</Type/Font/Subtype/Type0/BaseFont/{name}/Encoding/Identity-H/DescendantFonts[5 0 R]>>");
        let shown = text("6 0 R", "<00450046>", &[part.into_bytes(), whole.into_bytes()]);
        assert_eq!(shown, Err(RenderError::Unsupported), "{name}");
    }
    Ok(())
}

/// Un dessin illisible, seul ou parmi d'autres, ne donne pas une page blanche ou coupée ; une page sans dessin reste blanche.
#[test]
fn ac_p1_t7_pdf_unreadable_drawing_is_refused() -> TestResult {
    let red = b"1 0 0 rg 0 0 100 100 re f";
    let with = |contents: &str, second: Vec<u8>| {
        let mut objects = page("0 0 100 100", "", "", &[second]);
        objects[2] = format!("<</Type/Page/Parent 2 0 R/MediaBox[0 0 100 100]{contents}>>").into_bytes();
        objects[3] = stream("", red);
        copy(&pdf(&objects, ""))
    };
    let broken = || stream("/Filter/DCTDecode", red);
    assert_eq!(with("/Contents 5 0 R", broken()), Err(RenderError::Unsupported));
    assert_eq!(with("/Contents[4 0 R 5 0 R]", broken()), Err(RenderError::Unsupported));
    let whole = with("/Contents[4 0 R 5 0 R]", stream("", b"0 0 1 rg 0 0 50 100 re f"))?;
    assert_eq!(
        (pixels(&whole)?.get_pixel(400, 800), pixels(&whole)?.get_pixel(1200, 800)),
        (&Rgba([0, 0, 255, 255]), &RED)
    );
    assert!(pixels(&with("", broken())?)?.pixels().all(|p| *p == WHITE));
    Ok(())
}

/// Une case décochée, sans dessin pour cet état, n'empêche pas de montrer la page.
#[test]
fn ac_p1_t7_pdf_unchecked_box_is_not_a_hole() -> TestResult {
    let mut objects = page("0 0 100 100", "1 0 0 rg 0 0 100 100 re f", "", &[]);
    objects[2] = b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 100 100]/Contents 4 0 R/Annots[5 0 R]>>".to_vec();
    objects.push(b"<</Type/Annot/Subtype/Widget/FT/Btn/Rect[10 10 20 20]/AS/Off/AP<</N<</Oui 6 0 R>>>>>>".to_vec());
    objects.push(stream("/Type/XObject/Subtype/Form/BBox[0 0 10 10]", b"0 0 10 10 re f"));
    assert_eq!(pixels(&copy(&pdf(&objects, ""))?)?.get_pixel(800, 800), &RED);
    Ok(())
}

/// Des formulaires qui s'appellent l'un l'autre (10 fois chacun) : un très petit fichier, un temps sans fin. Le service s'arrête
/// au délai des PDF, plus court que celui des images, et répond « illisible » en repartant.
#[test]
fn ac_p1_t7_pdf_endless_drawing_stops_early() -> TestResult {
    let calls = "/F Do ".repeat(10);
    let forms: Vec<Vec<u8>> = (5..30)
        .map(|i| {
            stream(
                &format!("/Type/XObject/Subtype/Form/BBox[0 0 9 9]/Resources<</XObject<</F {} 0 R>>>>", i + 1),
                calls.as_bytes(),
            )
        })
        .collect();
    let dir = std::env::temp_dir().join(format!("waqf-render-pdf-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("p1.req"), pdf(&page("0 0 100 100", &calls, "/XObject<</F 5 0 R>>", &forms), ""))?;
    let start = std::time::Instant::now();
    assert_eq!(exchange::serve_pending(&dir), Err(ExchangeError::TimedOut));
    assert!(start.elapsed() < limits::RENDER_TIMEOUT / 2, "{:?}", start.elapsed());
    exchange::recover(&dir)?;
    assert_eq!(std::fs::read_to_string(dir.join("p1.err"))?, "corrupt");
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

/// Un PDF à mot de passe ne s'ouvre pas, et le motif n'est pas « fichier abîmé ».
#[test]
fn ac_p1_t7_pdf_with_a_password_is_unsupported() {
    let key = "00".repeat(32);
    let trailer = format!(
        "/ID[<{id}><{id}>]/Encrypt<</Filter/Standard/V 2/R 3/Length 128/P -44/O<{key}>/U<{key}>>>",
        id = "11".repeat(16)
    );
    let locked = pdf(&page("0 0 100 100", "0 0 100 100 re f", "", &[]), &trailer);
    assert_eq!(copy(&locked), Err(RenderError::Unsupported));
}

/// Aucune page, page qui se contient elle-même ou réduite à un fil : refusées, sans panique.
#[test]
fn ac_p1_t7_pdf_without_a_usable_page_is_corrupt() {
    let catalog = || b"<</Type/Catalog/Pages 2 0 R>>".to_vec();
    let mut cases = vec![
        ("sans page", pdf(&[catalog(), b"<</Type/Pages/Kids[]/Count 0>>".to_vec()], "")),
        ("boucle", pdf(&[catalog(), b"<</Type/Pages/Kids[2 0 R]/Count 1>>".to_vec()], "")),
        ("en-tête seul", b"%PDF-1.4\n%%EOF\n".to_vec()),
        ("pas un PDF", b"<html><script>alert(1)</script>".to_vec()),
        ("vide", Vec::new()),
    ];
    for media in ["0 0 1 100000", "0 0 100000 1", "0 0 100 1e39"] {
        cases.push((media, pdf(&page(media, "", "", &[]), "")));
    }
    for (name, content) in cases {
        assert_eq!(copy(&content), Err(RenderError::Corrupt), "{name}");
    }
}

/// La taille est bornée avant toute lecture ; un fichier juste à la limite est lu (ici illisible, donc refusé pour cela).
#[test]
fn ac_p1_t7_copy_size_limit_is_exact() {
    let mut content = vec![0_u8; limits::MAX_RAW_EMAIL_BYTES];
    assert_eq!(render_image(&content, FileKind::Png).err(), Some(RenderError::Corrupt));
    content.push(0);
    assert_eq!(render_image(&content, FileKind::Png).err(), Some(RenderError::TooLarge));
}
