//! P3-T3d : fichiers joints à une demande du formulaire (SPEC F-WIDGET-3).

use domain::attachment::FileKind;
use domain::contact_files::{AnnouncedFiles, ContactFile, FilesError};
use domain::limits;
use proptest::prelude::*;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nimage";
const PDF: &[u8] = b"%PDF-1.7 papier";

fn announced(files: &[(&str, usize)]) -> Result<AnnouncedFiles, FilesError> {
    AnnouncedFiles::parse(files.iter().map(|(name, size)| ((*name).to_owned(), *size)).collect())
}

/// Nombre et poids jugés sur l'annonce, bornes comprises ; un fichier vide est refusé.
#[test]
fn ac_p3_t3_files_bounded_before_they_are_read() {
    let (count, max) = (limits::WIDGET_MAX_ATTACHMENTS, limits::WIDGET_MAX_ATTACHMENTS_BYTES);
    assert!(announced(&[]).is_ok_and(|files| files.is_empty() && files.total() == 0));
    let full = vec![("a", 1); count];
    assert!(announced(&full).is_ok_and(|files| !files.is_empty() && files.total() == count));
    assert_eq!(announced(&vec![("a", 1); count + 1]).err(), Some(FilesError::Limit));
    assert!(announced(&[("a", max - 1), ("b", 1)]).is_ok_and(|files| files.total() == max));
    assert_eq!(announced(&[("a", max), ("b", 1)]).err(), Some(FilesError::Limit));
    assert_eq!(announced(&[("a", usize::MAX), ("b", usize::MAX)]).err(), Some(FilesError::Limit));
    assert_eq!(announced(&[("a", 1), ("b", 0)]).err(), Some(FilesError::Refused));
}

/// Chaque contenu revient à son nom ; le format vient du contenu, et l'extension suit.
#[test]
fn ac_p3_t3_files_split_and_typed_by_content() {
    let both = [PNG, PDF].concat();
    let files = || announced(&[("../photo.exe", PNG.len()), ("reçu.pdf", PDF.len())]).unwrap();
    let read = files().read(&both).unwrap();
    let seen: Vec<_> = read.iter().map(|f| (f.name().as_str(), f.kind(), f.content())).collect();
    assert_eq!(seen, [("photo.exe.png", FileKind::Png, PNG), ("reçu.pdf", FileKind::Pdf, PDF)]);
    let debug = format!("{read:?}");
    assert!(!debug.contains("photo") && !debug.contains("papier"), "{debug}");
    assert_eq!(files().read(both.get(1..).unwrap()).err(), Some(FilesError::Mismatch));
    assert_eq!(files().read(&[&both, &b"x"[..]].concat()).err(), Some(FilesError::Mismatch));
    // Une coupure décalée d'un octet : le second contenu n'est plus un PDF.
    let shifted = announced(&[("a.png", PNG.len() + 1), ("b.pdf", PDF.len() - 1)]).unwrap();
    assert_eq!(shifted.read(&both).err(), Some(FilesError::Refused));
    for refused in [&b"MZ programme"[..], b"<svg></svg>", b"PK\x03\x04 archive", b"\0\0\0\x18ftypheic\0\0\0\0mif1heic"]
    {
        assert_eq!(announced(&[("a.png", refused.len())]).unwrap().read(refused).err(), Some(FilesError::Refused));
    }
}

/// Le journal ne montre que le format et le poids, jamais le nom ni le contenu.
#[test]
fn ac_p3_t3_files_debug_hides_name_and_content() {
    let read = announced(&[("nadia.pdf", PDF.len())]).and_then(|files| files.read(PDF)).unwrap();
    assert_eq!(format!("{read:?}"), format!("[ContactFile({:?}, {} octets)]", FileKind::Pdf, PDF.len()));
}

proptest! {
    /// Quels que soient l'annonce et le contenu : ni panique, ni octet perdu.
    #[test]
    fn ac_p3_t3_files_never_lose_a_byte(sizes in proptest::collection::vec(1_usize..40, 0..5), extra in 0_usize..3) {
        let content: Vec<u8> = sizes.iter().flat_map(|size| PDF.iter().copied().cycle().take(*size)).collect();
        let sent = content.get(..content.len().saturating_sub(extra)).unwrap();
        let announced = AnnouncedFiles::parse(sizes.iter().map(|size| (String::new(), *size)).collect());
        if let Ok(read) = announced.and_then(|files| files.read(sent)) {
            prop_assert_eq!(read.iter().flat_map(ContactFile::content).copied().collect::<Vec<_>>(), content);
        }
    }
}
