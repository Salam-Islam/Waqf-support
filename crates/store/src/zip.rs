//! Rédacteur ZIP minimal (P2-T8b6), pur : une archive en mémoire, fichiers rangés tels quels (« stored »), CRC-32, noms
//! ASCII fabriqués par nous, sans date réelle. Ni compression, ni Zip64 : au-delà de 4 Gio ou 65 535 fichiers, `None`.
//! Écrit à la main plutôt que d'ajouter une dépendance (DECISIONS, 24 déc. 2026). Format : APPNOTE 6.3.

/// Version 1.0 du format, la seule qu'exige un fichier non compressé.
const VERSION: u16 = 10;
/// Archive faite sous Unix (3), format 1.0 : les droits du fichier, posés à l'extraction, suivent (0600, lisible par son propriétaire).
const MADE_BY: u16 = 0x030A;
const MODE: u32 = 0o100_600 << 16;
/// 1er janvier 1980, la première date du format (zéro n'en est pas une).
const DATE: u16 = 0x0021;

#[derive(Default)]
pub(crate) struct Archive {
    out: Vec<u8>,
    central: Vec<u8>,
    entries: u16,
}

impl Archive {
    /// Ajoute un fichier ; `None` si le format ne peut plus le porter ou si le nom n'est pas de l'ASCII visible sans `/`
    /// ni `\` : l'archive est alors à jeter.
    pub(crate) fn add(&mut self, name: &str, content: &[u8]) -> Option<()> {
        if name.is_empty() || !name.bytes().all(|byte| byte.is_ascii_graphic() && !b"/\\".contains(&byte)) {
            return None;
        }
        self.entries = self.entries.checked_add(1)?;
        let offset = u32::try_from(self.out.len()).ok()?;
        let (size, name_size) = (u32::try_from(content.len()).ok()?, u16::try_from(name.len()).ok()?);
        // Partie commune aux deux en-têtes : version, options, méthode 0, heure, date, CRC, deux tailles, nom, extra.
        let mut common = Vec::new();
        for field in [VERSION, 0, 0, 0, DATE] {
            common.extend_from_slice(&field.to_le_bytes());
        }
        for field in [crc32(content), size, size] {
            common.extend_from_slice(&field.to_le_bytes());
        }
        common.extend_from_slice(&name_size.to_le_bytes());
        common.extend_from_slice(&[0; 2]);
        for part in [b"PK\x03\x04", common.as_slice(), name.as_bytes(), content] {
            self.out.extend_from_slice(part);
        }
        let made_by = MADE_BY.to_le_bytes();
        // Commentaire, disque et attributs internes à zéro ; puis les droits et la place de l'en-tête.
        let (mode, place) = (MODE.to_le_bytes(), offset.to_le_bytes());
        for part in [b"PK\x01\x02", made_by.as_slice(), &common, &[0; 6], &mode, &place, name.as_bytes()] {
            self.central.extend_from_slice(part);
        }
        Some(())
    }

    /// L'archive complète, avec son répertoire ; `None` si elle dépasse le format.
    pub(crate) fn finish(mut self) -> Option<Vec<u8>> {
        let (offset, size) = (u32::try_from(self.out.len()).ok()?, u32::try_from(self.central.len()).ok()?);
        let entries = self.entries.to_le_bytes();
        self.out.append(&mut self.central);
        for part in [b"PK\x05\x06", [0; 4].as_slice(), &entries, &entries, &size.to_le_bytes(), &offset.to_le_bytes()] {
            self.out.extend_from_slice(part);
        }
        self.out.extend_from_slice(&[0; 2]);
        Some(self.out)
    }
}

/// CRC-32 du format ZIP (polynôme 0xEDB88320), bit à bit.
fn crc32(content: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for byte in content {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::{Archive, crc32};

    fn number(bytes: &[u8], at: usize, size: usize) -> usize {
        bytes[at..at + size].iter().rev().fold(0, |sum, byte| (sum << 8) | usize::from(*byte))
    }

    /// Relit l'archive par son répertoire, comme un logiciel d'extraction : chaque champ des deux en-têtes est vérifié.
    fn reread(zip: &[u8]) -> Vec<(String, Vec<u8>)> {
        let end = zip.len() - 22;
        assert_eq!(&zip[end..end + 8], b"PK\x05\x06\0\0\0\0");
        assert_eq!(&zip[end + 20..], [0; 2]);
        let entries = number(zip, end + 10, 2);
        assert_eq!(number(zip, end + 8, 2), entries);
        let mut at = number(zip, end + 16, 4);
        assert_eq!(at + number(zip, end + 12, 4), end, "le répertoire touche la fin");
        let (mut files, mut next) = (Vec::new(), 0);
        for _ in 0..entries {
            assert_eq!(&zip[at..at + 6], b"PK\x01\x02\x0a\x03");
            let (name_size, local) = (number(zip, at + 28, 2), number(zip, at + 42, 4));
            assert_eq!(&zip[at + 30..at + 38], [0; 8]);
            assert_eq!(number(zip, at + 38, 4) >> 16, 0o100_600);
            assert_eq!(local, next, "les fichiers se suivent");
            assert_eq!(&zip[local..local + 4], b"PK\x03\x04");
            assert_eq!(zip[local + 4..local + 30], zip[at + 6..at + 32], "les deux en-têtes disent la même chose");
            assert_eq!(&zip[local + 4..local + 14], [10, 0, 0, 0, 0, 0, 0, 0, 0x21, 0]);
            let (size, start) = (number(zip, local + 18, 4), local + 30 + name_size);
            assert_eq!(number(zip, local + 22, 4), size);
            let content = zip[start..start + size].to_vec();
            assert_eq!(number(zip, local + 14, 4), crc32(&content) as usize);
            files.push((String::from_utf8_lossy(&zip[local + 30..start]).into_owned(), content));
            assert_eq!(zip[at + 46..at + 46 + name_size], zip[local + 30..start]);
            next = start + size;
            at += 46 + name_size;
        }
        assert_eq!((at, next), (end, number(zip, end + 16, 4)));
        files
    }

    #[test]
    fn ac_p2_t8b_export_zip_crc_matches_the_standard() {
        // Valeur de contrôle publiée du CRC-32/ISO-HDLC.
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn ac_p2_t8b_export_zip_rereads_every_file() -> Result<(), &'static str> {
        let files = [("000001.eml", b"bonjour".to_vec()), ("000002.bin", vec![]), ("export.json", vec![0xff; 70_000])];
        let mut archive = Archive::default();
        for (name, content) in &files {
            archive.add(name, content).ok_or("refusé")?;
        }
        let zip = archive.finish().ok_or("trop grand")?;
        assert_eq!(reread(&zip), files.map(|(name, content)| (name.to_owned(), content)));
        assert_eq!(reread(&Archive::default().finish().ok_or("vide")?), []);
        Ok(())
    }

    /// Ni chemin, ni nom hors ASCII ; et pas un fichier de plus que le format n'en compte.
    #[test]
    fn ac_p2_t8b_export_zip_refuses_what_the_format_cannot_hold() -> Result<(), &'static str> {
        let mut archive = Archive::default();
        for name in ["", "../x", "a\\b", "é.bin", "a b", "a\n"] {
            assert_eq!(archive.add(name, b""), None, "{name:?}");
        }
        assert_eq!(archive.add(&"n".repeat(65_536), b""), None);
        let mut archive = Archive::default();
        for _ in 0..u16::MAX {
            archive.add("a", b"").ok_or("refusé trop tôt")?;
        }
        assert_eq!(archive.add("a", b""), None);
        Ok(())
    }
}
