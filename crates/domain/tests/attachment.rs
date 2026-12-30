//! P1-T7a : type d'une pièce jointe lu dans son contenu, et nom de fichier nettoyé (EMAIL §2, étape 8).

use domain::attachment::{CopyExtent, FileClass, FileKind, FileName};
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
        // Un programme dont l'en-tête contient « ftypisom », et un Matroska qui cite « webm » après son `DocType`.
        b"MZ\x90\x00ftypisom\x00\x00\x00\x00".to_vec(),
        [&[0x1A, 0x45, 0xDF, 0xA3, 0x9F, 0x42, 0x82, 0x88][..], b"matroskawebm"].concat(),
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
    // Invisibles, séparateurs de ligne et sosies du point ou de la barre dans d'autres écritures : retirés.
    assert_eq!(
        clean(Some("fac\u{200b}tu\u{feff}re\u{2028}\u{ff0e}exe\u{ff0f}x.pdf"), FileKind::Pdf),
        "factureexex.pdf"
    );
    assert_eq!(clean(Some("a';%22\u{00ad}.png"), FileKind::Png), "a22.png");
    assert_eq!(clean(Some(&format!("facture.pdf{}.exe", " ".repeat(40))), FileKind::Other), "facture.pdf .exe");
    // Noms réservés par Windows.
    assert_eq!(clean(Some("CON.pdf"), FileKind::Pdf), "_CON.pdf");
    assert_eq!(clean(Some("nul"), FileKind::Png), "_nul.png");
    assert_eq!(clean(Some("com1.txt"), FileKind::Other), "_com1.txt");
    assert_eq!(clean(Some("contrat.pdf"), FileKind::Pdf), "contrat.pdf");
    assert_eq!(clean(Some("mon_fichier (2).pdf"), FileKind::Pdf), "mon_fichier (2).pdf");
    // Nom réservé long : le `_` ajouté devant compte aussi dans la borne (la base refuse plus de 200 octets).
    let reserved = format!("con.{}", "a".repeat(300));
    for kind in [FileKind::Webp, FileKind::Heic, FileKind::Webm, FileKind::Pdf, FileKind::Other] {
        assert!(clean(Some(&reserved), kind).len() <= limits::ATTACHMENT_NAME_MAX_BYTES, "{kind:?}");
    }
    assert_eq!(clean(Some(&reserved), FileKind::Webp).len(), limits::ATTACHMENT_NAME_MAX_BYTES);
    // Borne en octets : 97 « é » (194 octets) puis « .pdf ».
    let long = clean(Some(&"é".repeat(500)), FileKind::Pdf);
    assert_eq!((long.len(), long.chars().count()), (198, 101));
    assert_eq!(long.rsplit_once('.').map(|(_, e)| e), Some("pdf"));
}

/// La place gardée dans un nom pour l'extension ajoutée en suppose quatre lettres au plus : une plus longue ferait dépasser
/// la borne de la base.
#[test]
fn ac_p1_t7_added_extension_fits_its_room() {
    use FileKind::{Gif, Heic, Jpeg, Mov, Mp4, Other, Pdf, Png, Webm, Webp};
    for kind in [Pdf, Jpeg, Png, Gif, Webp, Heic, Mp4, Mov, Webm, Other] {
        assert!(kind.extensions().iter().all(|e| (1..=4).contains(&e.len())), "{kind:?}");
    }
}

/// Débuts de contenu de chaque type accepté, pour que la propriété exerce aussi l'extension imposée.
fn heads() -> Vec<Vec<u8>> {
    vec![
        b"%PDF-1.7".to_vec(),
        vec![0xFF, 0xD8, 0xFF, 0xE0],
        b"GIF89a".to_vec(),
        vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A],
        isobmff(*b"heic"),
        isobmff(*b"mp42"),
        isobmff(*b"qt  "),
        Vec::new(),
    ]
}

proptest! {
    /// Aucune entrée ne fait paniquer la lecture du type ni le nettoyage du nom, et le nom reste sûr et borné.
    #[test]
    fn prop_p1_t7_sniff_and_clean_total(
        head in proptest::sample::select(heads()),
        noise in proptest::collection::vec(any::<u8>(), 0..96),
        raw in "\\PC{0,300}",
    ) {
        let kind = FileKind::sniff(&[head.clone(), noise].concat());
        prop_assert!(head.is_empty() || kind != FileKind::Other);
        let name = FileName::clean(Some(&raw), kind);
        let text = name.as_str();
        prop_assert!(!text.is_empty() && text.len() <= limits::ATTACHMENT_NAME_MAX_BYTES);
        let refused = text.chars().filter(|c| !(c.is_alphanumeric() || " ._-()+,@&_".contains(*c))).count();
        prop_assert_eq!(refused, 0);
        prop_assert!(!text.starts_with(['.', ' ']) && !text.ends_with(['.', ' ']) && !text.contains("  "));
        if kind != FileKind::Other {
            let extension = text.rsplit_once('.').map_or_else(String::new, |(_, e)| e.to_lowercase());
            prop_assert!(kind.extensions().contains(&extension.as_str()));
        }
    }
}

/// P1-T7c1 : ce que l'écran montre d'une pièce jointe. Seule une copie reconstruite, obtenue et encore gardée, se voit ;
/// la fin de la garde l'emporte sur tout le reste ; un refus, un fichier infecté ou une image illisible ne se voit jamais,
/// même avec une copie.
#[test]
fn ac_p1_t7_attachment_shown_state() {
    use domain::antivirus::Antivirus;
    use domain::attachment::{Rendered, Retention, Scan, Shown, shown};
    let all = [Scan::Pending, Scan::Clean, Scan::Infected, Scan::Rejected, Scan::Error];
    for scan in all {
        for copy in [Rendered::No, Rendered::Yes] {
            assert_eq!(shown(scan, Antivirus::Pending, copy, Retention::Ended), Shown::Expired, "{scan:?} {copy:?}");
        }
    }
    let kept = Retention::Kept;
    assert_eq!(shown(Scan::Clean, Antivirus::Pending, Rendered::Yes, kept), Shown::Visible);
    assert_eq!(shown(Scan::Clean, Antivirus::Pending, Rendered::No, kept), Shown::Waiting);
    assert_eq!(shown(Scan::Pending, Antivirus::Pending, Rendered::No, kept), Shown::Waiting);
    assert_eq!(shown(Scan::Pending, Antivirus::Pending, Rendered::Yes, kept), Shown::Waiting);
    for scan in [Scan::Infected, Scan::Rejected, Scan::Error] {
        assert_eq!(shown(scan, Antivirus::Pending, Rendered::Yes, kept), Shown::Unreadable, "{scan:?}");
        assert_eq!(shown(scan, Antivirus::Pending, Rendered::No, kept), Shown::Unreadable, "{scan:?}");
    }
    // L'antivirus (P1-T7c2) : un refus cache aussi la copie ; un autre avis n'y change rien.
    for copy in [Rendered::No, Rendered::Yes] {
        assert_eq!(shown(Scan::Clean, Antivirus::Infected, copy, kept), Shown::Blocked);
        assert_eq!(shown(Scan::Clean, Antivirus::Infected, copy, Retention::Ended), Shown::Expired);
    }
    for antivirus in [Antivirus::Clean, Antivirus::Error] {
        assert_eq!(shown(Scan::Clean, antivirus, Rendered::Yes, kept), Shown::Visible);
    }
    let names = ["pending", "clean", "infected", "rejected", "error"];
    for (name, scan) in names.into_iter().zip(all) {
        assert_eq!(Scan::parse(name), Some(scan));
    }
    assert_eq!(Scan::parse("Clean"), None);
    assert_eq!(Scan::parse(""), None);
}

/// P1-T7c1 : taille affichée, arrondie au-dessus (une pièce de 1 octet n'est jamais « 0 Ko »).
#[test]
fn ac_p1_t7_attachment_size_label() {
    use domain::attachment::{SizeUnit, size_label};
    assert_eq!(size_label(0), (0, SizeUnit::Bytes));
    assert_eq!(size_label(1023), (1023, SizeUnit::Bytes));
    assert_eq!(size_label(1024), (1, SizeUnit::Kib));
    assert_eq!(size_label(1025), (2, SizeUnit::Kib));
    assert_eq!(size_label(1_048_575), (1024, SizeUnit::Kib));
    assert_eq!(size_label(1_048_576), (1, SizeUnit::Mib));
    assert_eq!(size_label(1_048_577), (2, SizeUnit::Mib));
    assert_eq!(size_label(26_214_400), (25, SizeUnit::Mib));
    assert_eq!(size_label(u64::MAX).1, SizeUnit::Mib);
}

/// P1-T7d1 : un fichier joint à une réponse est lu par sa signature ; seuls JPEG, PNG, GIF, WebP et PDF partent, sous
/// `REPLY_FILE_MAX_BYTES`. Un fichier vide, trop gros ou d'un autre type (vidéo, HEIC, programme) est refusé.
#[test]
fn ac_p1_t7_outgoing_file_kinds() {
    use domain::attachment::{OutgoingError, outgoing_kind};
    let riff_webp = [&b"RIFF"[..], &[1, 2, 3, 4], b"WEBPVP8 "].concat();
    for (content, kind) in [
        (b"%PDF-1.7\n".to_vec(), FileKind::Pdf),
        (vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 16], FileKind::Jpeg),
        (vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0], FileKind::Png),
        (b"GIF89a....".to_vec(), FileKind::Gif),
        (riff_webp, FileKind::Webp),
    ] {
        assert_eq!(outgoing_kind(&content), Ok(kind), "{kind:?}");
    }
    assert_eq!(outgoing_kind(b""), Err(OutgoingError::Empty));
    for refused in [isobmff(*b"heic"), isobmff(*b"isom"), isobmff(*b"qt  "), b"MZ\x90\x00".to_vec(), b"<svg>".to_vec()]
    {
        assert_eq!(outgoing_kind(&refused), Err(OutgoingError::Refused));
    }
    let mut largest = b"%PDF-".to_vec();
    largest.resize(limits::REPLY_FILE_MAX_BYTES, b' ');
    assert_eq!(outgoing_kind(&largest), Ok(FileKind::Pdf));
    largest.push(b' ');
    assert_eq!(outgoing_kind(&largest), Err(OutgoingError::TooLarge));
}

/// P1-T7b3 : d'un PDF, la copie ne montre que la première page ; d'une image, tout.
#[test]
fn ac_p1_t7_copy_extent_of_a_pdf_is_its_first_page() {
    for kind in FileKind::RENDERED {
        let expected = if kind == FileKind::Pdf { CopyExtent::FirstPage } else { CopyExtent::Whole };
        assert_eq!(CopyExtent::of(kind.mime()), expected, "{kind:?}");
    }
}
