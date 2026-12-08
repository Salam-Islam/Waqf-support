//! Pièces jointes (P1-T7, EMAIL §2 étape 8) : le type réel lu dans le contenu et le nom de fichier nettoyé.
//!
//! Liste fermée : seuls les formats reconnus ici pourront être montrés à un agent. Tout le reste est mis en
//! quarantaine, quel que soit le nom ou le type déclaré par l'expéditeur.

use crate::limits;

/// Type reconnu par la signature du contenu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Pdf,
    Jpeg,
    Png,
    Gif,
    Webp,
    Heic,
    Mp4,
    Mov,
    Webm,
    /// Non reconnu : programme, archive, document bureautique, HTML, SVG, contenu vide…
    Other,
}

/// Ce que l'application fait d'un type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileClass {
    Image,
    Document,
    Video,
    /// Jamais ouvert ni montré : seuls le nom et la taille sont affichés.
    Quarantined,
}

/// Marques ISO (octets 8 à 12 d'un conteneur `ftyp`) des images HEIF et des vidéos MP4 acceptées.
const HEIC_BRANDS: [&[u8]; 5] = [b"heic", b"heix", b"hevc", b"mif1", b"msf1"];
const MP4_BRANDS: [&[u8]; 9] = [b"isom", b"iso2", b"mp41", b"mp42", b"avc1", b"M4V ", b"3gp4", b"3gp5", b"mmp4"];

impl FileKind {
    /// Lit au plus `ATTACHMENT_SNIFF_BYTES` octets, au tout début du contenu (un PDF précédé d'autre chose est refusé).
    pub fn sniff(content: &[u8]) -> FileKind {
        let head = content.get(..limits::ATTACHMENT_SNIFF_BYTES).unwrap_or(content);
        let at = |from: usize, len: usize| head.get(from..from.saturating_add(len)).unwrap_or_default();
        let brand = at(8, 4);
        if head.starts_with(b"%PDF-") {
            FileKind::Pdf
        } else if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
            FileKind::Jpeg
        } else if head.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
            FileKind::Png
        } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
            FileKind::Gif
        } else if head.starts_with(b"RIFF") && brand == b"WEBP" {
            FileKind::Webp
        } else if at(4, 4) == b"ftyp" && HEIC_BRANDS.contains(&brand) {
            FileKind::Heic
        } else if at(4, 4) == b"ftyp" && MP4_BRANDS.contains(&brand) {
            FileKind::Mp4
        } else if at(4, 4) == b"ftyp" && brand == b"qt  " {
            FileKind::Mov
        } else if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) && head.windows(4).any(|w| w == b"webm") {
            FileKind::Webm
        } else {
            FileKind::Other
        }
    }

    pub fn class(self) -> FileClass {
        match self {
            FileKind::Jpeg | FileKind::Png | FileKind::Gif | FileKind::Webp | FileKind::Heic => FileClass::Image,
            FileKind::Pdf => FileClass::Document,
            FileKind::Mp4 | FileKind::Mov | FileKind::Webm => FileClass::Video,
            FileKind::Other => FileClass::Quarantined,
        }
    }

    /// Type MIME servi et enregistré : celui du contenu, jamais celui que l'expéditeur a déclaré.
    pub fn mime(self) -> &'static str {
        match self {
            FileKind::Pdf => "application/pdf",
            FileKind::Jpeg => "image/jpeg",
            FileKind::Png => "image/png",
            FileKind::Gif => "image/gif",
            FileKind::Webp => "image/webp",
            FileKind::Heic => "image/heic",
            FileKind::Mp4 => "video/mp4",
            FileKind::Mov => "video/quicktime",
            FileKind::Webm => "video/webm",
            FileKind::Other => "application/octet-stream",
        }
    }

    /// Extensions admises pour ce type, en minuscules ; la première est celle qu'on ajoute au besoin.
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            FileKind::Pdf => &["pdf"],
            FileKind::Jpeg => &["jpg", "jpeg"],
            FileKind::Png => &["png"],
            FileKind::Gif => &["gif"],
            FileKind::Webp => &["webp"],
            FileKind::Heic => &["heic", "heif"],
            FileKind::Mp4 => &["mp4", "m4v", "3gp"],
            FileKind::Mov => &["mov"],
            FileKind::Webm => &["webm"],
            FileKind::Other => &[],
        }
    }
}

/// Nom de fichier sûr à afficher et à proposer au téléchargement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileName(String);

const DEFAULT_NAME: &str = "piece-jointe";
/// Place gardée pour l'extension ajoutée (un point et au plus quatre lettres).
const EXTENSION_ROOM: usize = 5;

/// Caractères invisibles qui changent le sens d'écriture : ils servent à déguiser une extension.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn trimmed(name: &str) -> &str {
    name.trim_matches(|c: char| c.is_whitespace() || c == '.')
}

impl FileName {
    /// Garde le dernier élément du chemin, retire les caractères de contrôle, d'inversion du sens d'écriture et ceux
    /// qu'un système de fichiers ou un en-tête HTTP interprète, borne la longueur, puis impose une extension du
    /// type réel `kind` (ajoutée à la fin si le nom en porte une autre).
    pub fn clean(raw: Option<&str>, kind: FileKind) -> FileName {
        let last = raw.unwrap_or_default().rsplit(['/', '\\']).next().unwrap_or_default();
        let kept: String =
            last.chars().filter(|c| !c.is_control() && !is_bidi_control(*c) && !"\"<>:|?*".contains(*c)).collect();
        let room = limits::ATTACHMENT_NAME_MAX_CHARS.saturating_sub(EXTENSION_ROOM);
        let bounded: String = trimmed(&kept).chars().take(room).collect();
        let mut name = trimmed(&bounded).to_owned();
        if name.is_empty() {
            DEFAULT_NAME.clone_into(&mut name);
        }
        if let Some(wanted) = kind.extensions().first() {
            let current = name.rsplit_once('.').map(|(_, extension)| extension.to_lowercase());
            if !current.is_some_and(|c| kind.extensions().contains(&c.as_str())) {
                name.push('.');
                name.push_str(wanted);
            }
        }
        FileName(name)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}
