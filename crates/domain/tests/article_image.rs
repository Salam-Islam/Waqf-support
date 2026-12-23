//! P4-T1e : adresse d'une image d'article, images citées, fichier envoyé et copie rendue.

use domain::article::{ArticleBody, ArticleError};
use domain::article_image::{ArticleImageFile, ImageCopy, ImageFileError, Refusal, address, cited, parse_address};
use domain::{ArticleImageId, IdError, limits};

type R = Result<(), Box<dyn std::error::Error>>;

const ID: &str = "0190a8f0-0000-7000-8000-00000000000a";

fn id(n: usize) -> Result<ArticleImageId, IdError> {
    ArticleImageId::parse(&format!("0190a8f0-0000-7000-8000-{n:012x}"))
}

#[test]
fn ac_p4_t1e_address_has_one_spelling() -> R {
    let image = id(10)?;
    assert_eq!(image.as_uuid().to_string(), ID);
    assert_eq!(address(image), format!("/media/{ID}"));
    assert_eq!(parse_address(&address(image)), Some(image));
    for wrong in [
        ID.to_owned(),
        format!("/media/{}", ID.to_uppercase()),
        format!("/media/{ID}/"),
        format!("/media/{ID}?a"),
        format!("//media/{ID}"),
        format!("media/{ID}"),
        format!("https://a.org/media/{ID}"),
        "/media/00000000-0000-0000-0000-000000000000".to_owned(),
        "/media/".to_owned(),
    ] {
        assert_eq!(parse_address(&wrong), None, "{wrong}");
    }
    Ok(())
}

#[test]
fn ac_p4_t1e_cited_images_listed_once_in_order() -> R {
    let list = |text: &str| -> Result<_, ArticleError> { cited(&ArticleBody::parse(text)?) };
    let (a, b) = (address(id(1)?), address(id(2)?));
    assert_eq!(list("sans image /media/ ni /media/é")?, []);
    assert_eq!(list(&format!("![x]({b}) ![y]({a}) [z]({b})\n\n`{a}`"))?, [id(2)?, id(1)?]);
    // En début de texte, après un saut de ligne, suivie d'autre chose : elle compte.
    assert_eq!(list(&a)?, [id(1)?]);
    assert_eq!(list(&format!("[i]:\n{a}/suite"))?, [id(1)?]);
    // La fin d'une autre adresse, une adresse coupée ou en majuscules : non.
    assert_eq!(list(&format!("https://ailleurs.org{a} https://é.org/é{a}"))?, []);
    assert_eq!(list(a.get(..a.len() - 1).ok_or("coupe")?)?, []);
    assert_eq!(list(&"/media/0190A8F0-0000-7000-8000-00000000000A".repeat(2))?, []);
    Ok(())
}

#[test]
fn ac_p4_t1e_images_per_article_bounded() -> R {
    let text = |count: usize| -> Result<_, Box<dyn std::error::Error>> {
        let all = (1..=count).map(|n| Ok(address(id(n)?))).collect::<Result<Vec<_>, IdError>>()?;
        // Chaque image deux fois : un double ne compte pas.
        Ok(ArticleBody::parse(&format!("{} {}", all.join(" "), all.join(" ")))?)
    };
    assert_eq!(cited(&text(limits::ARTICLE_IMAGES_MAX)?)?.len(), limits::ARTICLE_IMAGES_MAX);
    assert_eq!(cited(&text(limits::ARTICLE_IMAGES_MAX + 1)?), Err(ArticleError::TooManyImages));
    Ok(())
}

#[test]
fn ac_p4_t1e_uploaded_file_typed_by_content() -> R {
    for fine in [&b"\xFF\xD8\xFFjpeg"[..], b"\x89PNG\r\n\x1a\n", b"GIF89a", b"RIFF\0\0\0\0WEBP"] {
        assert_eq!(ArticleImageFile::parse(fine.to_vec())?.as_bytes(), fine);
    }
    for wrong in [&b""[..], b"%PDF-1.7", b"<svg xmlns='http://www.w3.org/2000/svg'/>", b"\0\0\0\x18ftypheic"] {
        assert_eq!(ArticleImageFile::parse(wrong.to_vec()), Err(ImageFileError::Format));
    }
    let mut big = b"GIF89a".to_vec();
    big.resize(limits::ARTICLE_IMAGE_MAX_BYTES, 0);
    let file = ArticleImageFile::parse(big.clone())?;
    assert_eq!(format!("{file:?}"), "ArticleImageFile(10485760 octets)");
    big.push(0);
    assert_eq!(ArticleImageFile::parse(big), Err(ImageFileError::TooLarge));
    Ok(())
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    png.extend(width.to_be_bytes());
    png.extend(height.to_be_bytes());
    png
}

#[test]
fn ac_p4_t1e_copy_size_read_from_header() -> R {
    let max = limits::RENDER_MAX_SIDE;
    let copy = ImageCopy::parse(png(max, 1)).map_err(|e| format!("{e:?}"))?;
    assert_eq!((copy.size(), copy.png()), ((max, 1), &png(max, 1)[..]));
    assert_eq!(format!("{copy:?}"), "ImageCopy(1600 × 1, 24 octets)");
    let mut not_png = png(1, 1);
    not_png[0] = 0;
    let mut other_header = png(1, 1);
    other_header[12] = b'J';
    let short = png(1, 1)[..23].to_vec();
    for wrong in [png(0, 1), png(1, 0), png(max + 1, 1), png(1, max + 1), not_png, other_header, short, Vec::new()] {
        assert_eq!(ImageCopy::parse(wrong), Err(Refusal::Unreadable));
    }
    let mut heavy = png(2, 3);
    heavy.resize(limits::ARTICLE_IMAGE_COPY_MAX_BYTES, 0);
    assert_eq!(ImageCopy::parse(heavy.clone()).map(|copy| copy.size()), Ok((2, 3)));
    heavy.push(0);
    assert_eq!(ImageCopy::parse(heavy), Err(Refusal::TooHeavy));
    for refusal in [Refusal::TooHeavy, Refusal::Unreadable] {
        assert_eq!(Refusal::parse(refusal.as_str()), Some(refusal));
    }
    assert_eq!(Refusal::parse("ready"), None);
    Ok(())
}
