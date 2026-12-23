//! P4-T1e : adresse d'une image d'article, images citées, fichier envoyé et copie rendue.

use domain::article::{ArticleBody, ArticleError};
use domain::article_image::{ArticleImageFile, ImageFileError, Refusal, address, cited, parse_address};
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

#[test]
fn ac_p4_t1e_refusal_has_one_stored_form() {
    for (refusal, stored) in [(Refusal::TooHeavy, "too_heavy"), (Refusal::Unreadable, "unreadable")] {
        assert_eq!((refusal.as_str(), Refusal::parse(stored)), (stored, Some(refusal)));
    }
    assert_eq!(Refusal::parse("ready"), None);
}
