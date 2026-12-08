//! P1-T7a : type d'une pièce jointe lu dans son contenu, et nom de fichier nettoyé (EMAIL §2, étape 8).

use domain::attachment::{FileClass, FileKind, FileName};
use domain::limits;
use proptest::prelude::*;

fn isobmff(brand: [u8; 4]) -> Vec<u8> {
    [&[0, 0, 0, 24][..], b"ftyp", &brand, &[0; 12]].concat()
}

/// Le type vient des premiers octets, jamais du nom ni du type déclaré par l'expéditeur.
#[test]
fn ac_p1_t7_kind_from_signature() {
    let riff_webp = [&b"RIFF"[..], &[1, 2, 3, 4], b"WEBPVP8 "].concat();
    let ebml_webm = [&[0x1A, 0x45, 0xDF, 0xA3, 0x9F, 0x42, 0x82, 0x84][..], b"webm", &[0x42, 0x87]].concat();
    let cases: Vec<(Vec<u8>, FileKind)> = vec![
        (b"%PDF-1.7\n".to_vec(), FileKind::Pdf),
        (vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 16], FileKind::Jpeg),
        (vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0], FileKind::Png),
        (b"GIF89a....".to_vec(), FileKind::Gif),
        (b"GIF87a....".to_vec(), FileKind::Gif),
        (riff_webp, FileKind::Webp),
        (isobmff(*b"heic"), FileKind::Heic),
        (isobmff(*b"mif1"), FileKind::Heic),
        (isobmff(*b"isom"), FileKind::Mp4),
        (isobmff(*b"mp42"), FileKind::Mp4),
        (isobmff(*b"qt  "), FileKind::Mov),
        (ebml_webm, FileKind::Webm),
    ];
    for (content, kind) in cases {
        assert_eq!(FileKind::sniff(&content), kind, "{content:?}");
        assert_ne!(kind.class(), FileClass::Quarantined);
    }
    assert_eq!((FileKind::Pdf.class(), FileKind::Heic.class()), (FileClass::Document, FileClass::Image));
    assert_eq!((FileKind::Mov.class(), FileKind::Pdf.mime()), (FileClass::Video, "application/pdf"));
}

/// Liste fermée : tout ce qui n'est pas reconnu est mis en quarantaine, même sous un nom rassurant. Un programme,
/// une archive (donc un document Office récent), un ancien document Office, du HTML, du SVG, un PDF précédé d'autre
/// chose, un Matroska qui n'est pas du `WebM`, un conteneur ISO d'une marque inconnue, un contenu vide.
#[test]
fn ac_p1_t7_everything_else_is_quarantined() {
    let mkv = [&[0x1A, 0x45, 0xDF, 0xA3, 0x9F, 0x42, 0x82, 0x88][..], b"matroska"].concat();
    let others: Vec<Vec<u8>> = vec![
        b"MZ\x90\x00\x03".to_vec(),
        b"\x7fELF\x02\x01".to_vec(),
        b"#!/bin/sh\n".to_vec(),
        b"PK\x03\x04\x14\x00".to_vec(),
        vec![0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1],
        b"<!DOCTYPE html><script>".to_vec(),
        b"<svg xmlns=\"http://www.w3.org/2000/svg\" onload=\"x()\">".to_vec(),
        b"\n%PDF-1.7".to_vec(),
        b"RIFF\x00\x00\x00\x00AVI LIST".to_vec(),
        mkv,
        isobmff(*b"xxxx"),
        b"%PD".to_vec(),
        Vec::new(),
    ];
    for content in others {
        assert_eq!(FileKind::sniff(&content), FileKind::Other, "{content:?}");
    }
    assert_eq!(FileKind::Other.class(), FileClass::Quarantined);
    assert_eq!(FileKind::Other.mime(), "application/octet-stream");
}

/// Le nom affiché et proposé au téléchargement : sans chemin, sans caractère de contrôle ni d'inversion du sens
/// d'écriture (un « exe » déguisé en « jpg »), borné, jamais vide, et toujours terminé par une extension du type réel.
#[test]
fn ac_p1_t7_filename_cleaned() {
    let clean = |raw: Option<&str>, kind| FileName::clean(raw, kind).as_str().to_owned();
    assert_eq!(clean(Some("facture.pdf"), FileKind::Pdf), "facture.pdf");
    assert_eq!(clean(Some("Photo.JPEG"), FileKind::Jpeg), "Photo.JPEG");
    assert_eq!(clean(Some("../../etc/passwd"), FileKind::Pdf), "passwd.pdf");
    assert_eq!(clean(Some("C:\\Users\\x\\écran noir.png"), FileKind::Png), "écran noir.png");
    assert_eq!(clean(Some("صورة المسجد.jpg"), FileKind::Jpeg), "صورة المسجد.jpg");
    assert_eq!(clean(Some("facture.pdf.exe"), FileKind::Pdf), "facture.pdf.exe.pdf");
    assert_eq!(clean(Some("photo\u{202e}gpj.exe"), FileKind::Jpeg), "photogpj.exe.jpg");
    assert_eq!(clean(Some("a\r\nContent-Type: x\0\".png"), FileKind::Png), "aContent-Type x.png");
    assert_eq!(clean(Some("  ..caché.  "), FileKind::Gif), "caché.gif");
    assert_eq!(clean(Some("/"), FileKind::Mp4), "piece-jointe.mp4");
    assert_eq!(clean(None, FileKind::Webm), "piece-jointe.webm");
    assert_eq!(clean(Some("outil.exe"), FileKind::Other), "outil.exe");
    assert_eq!(clean(None, FileKind::Other), "piece-jointe");
    let long = clean(Some(&"é".repeat(500)), FileKind::Pdf);
    assert_eq!(long.chars().count(), limits::ATTACHMENT_NAME_MAX_CHARS - 1); // 115 gardés, « .pdf » ajouté
    assert_eq!(long.rsplit_once('.').map(|(_, e)| e), Some("pdf"));
}

proptest! {
    /// Aucune entrée ne fait paniquer la lecture du type ni le nettoyage du nom, et le nom reste sûr et borné.
    #[test]
    fn prop_p1_t7_sniff_and_clean_total(content in proptest::collection::vec(any::<u8>(), 0..96), raw in ".{0,300}") {
        let kind = FileKind::sniff(&content);
        let name = FileName::clean(Some(&raw), kind);
        let text = name.as_str();
        prop_assert!(!text.is_empty() && text.chars().count() <= limits::ATTACHMENT_NAME_MAX_CHARS);
        let forbidden = |c: char| c.is_control() || "/\\\"<>:|?*".contains(c);
        let bidi = |c: char| {
            matches!(c, '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        };
        let unsafe_chars = text.chars().filter(|c| forbidden(*c) || bidi(*c)).count();
        prop_assert_eq!(unsafe_chars, 0);
        prop_assert!(!text.starts_with('.') && !text.ends_with('.') && text.trim() == text);
        if kind != FileKind::Other {
            let extension = text.rsplit_once('.').map_or_else(String::new, |(_, e)| e.to_lowercase());
            prop_assert!(kind.extensions().contains(&extension.as_str()));
        }
    }
}
