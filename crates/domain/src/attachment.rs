//! Pièces jointes (P1-T7, EMAIL §2 étape 8) : le type réel lu dans le contenu et le nom de fichier nettoyé.
//!
//! Liste fermée : seuls les formats reconnus ici pourront être montrés à un agent. Tout le reste est mis en
//! quarantaine, quel que soit le nom ou le type déclaré par l'expéditeur.

use crate::antivirus::Antivirus;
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

/// Ce que montre la copie reconstruite d'une pièce : tout le fichier, ou la première page d'un PDF (P1-T7b3), à dire à l'écran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyExtent {
    Whole,
    FirstPage,
}

impl CopyExtent {
    /// `mime` : le type enregistré, lu dans le contenu.
    pub fn of(mime: &str) -> Self {
        if mime == FileKind::Pdf.mime() { CopyExtent::FirstPage } else { CopyExtent::Whole }
    }
}

impl FileKind {
    /// Types dont `render` sait tirer une copie : les images, et la première page d'un PDF.
    pub const RENDERED: [FileKind; 5] = [FileKind::Jpeg, FileKind::Png, FileKind::Gif, FileKind::Webp, FileKind::Pdf];

    /// Lit au plus `ATTACHMENT_SNIFF_BYTES` octets, au tout début du contenu (un PDF précédé d'autre chose est refusé).
    pub fn sniff(content: &[u8]) -> FileKind {
        let head = content.get(..limits::ATTACHMENT_SNIFF_BYTES).unwrap_or(content);
        let at = |from: usize, len: usize| head.get(from..from.saturating_add(len)).unwrap_or_default();
        let brand = at(8, 4);
        // Un vrai conteneur ISO commence par la taille de sa boîte `ftyp`, petite et multiple de 4 : un programme dont
        // l'en-tête contiendrait « ftyp » plus loin ne passe pas.
        let ftyp_size =
            u32::from_be_bytes([at(0, 1), at(1, 1), at(2, 1), at(3, 1)].map(|b| b.first().copied().unwrap_or(0)));
        let iso = at(4, 4) == b"ftyp" && (16..=256).contains(&ftyp_size) && ftyp_size % 4 == 0;
        // Élément `DocType` (0x4282) de l'en-tête EBML, de longueur 4 et de valeur « webm » : Matroska est refusé.
        let webm_doctype = [0x42, 0x82, 0x84, b'w', b'e', b'b', b'm'];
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
        } else if iso && HEIC_BRANDS.contains(&brand) {
            FileKind::Heic
        } else if iso && MP4_BRANDS.contains(&brand) {
            FileKind::Mp4
        } else if iso && brand == b"qt  " {
            FileKind::Mov
        } else if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) && head.windows(7).any(|w| w == webm_doctype) {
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

/// Refus d'un fichier qu'un agent joint à une réponse (P1-T7d).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutgoingError {
    Empty,
    /// Au-delà de `REPLY_FILE_MAX_BYTES`.
    TooLarge,
    /// Hors de la liste fermée des envois : JPEG, PNG, GIF, WebP, PDF.
    Refused,
}

/// Type d'un fichier joint à une réponse, lu dans son contenu (jamais dans le nom ni le type annoncé par le navigateur).
/// Seuls les formats que tout destinataire sait ouvrir partent : ni vidéo, ni HEIC, ni rien d'autre.
pub fn outgoing_kind(content: &[u8]) -> Result<FileKind, OutgoingError> {
    if content.is_empty() {
        return Err(OutgoingError::Empty);
    }
    if content.len() > limits::REPLY_FILE_MAX_BYTES {
        return Err(OutgoingError::TooLarge);
    }
    match FileKind::sniff(content) {
        kind @ (FileKind::Jpeg | FileKind::Png | FileKind::Gif | FileKind::Webp | FileKind::Pdf) => Ok(kind),
        FileKind::Heic | FileKind::Mp4 | FileKind::Mov | FileKind::Webm | FileKind::Other => {
            Err(OutgoingError::Refused)
        }
    }
}

/// Nom de fichier sûr à afficher et à proposer au téléchargement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileName(String);

const DEFAULT_NAME: &str = "piece-jointe";
/// Place gardée pour l'extension ajoutée (un point et au plus quatre lettres) et le `_` devant un nom réservé.
const EXTENSION_ROOM: usize = 6;
/// Ponctuation gardée dans un nom, en plus des lettres et des chiffres de toutes les écritures.
const KEPT_PUNCTUATION: &str = " ._-()+,@&_";
/// Noms que Windows réserve à des périphériques, quelle que soit l'extension.
const RESERVED: [&str; 4] = ["con", "prn", "aux", "nul"];

fn trimmed(name: &str) -> &str {
    name.trim_matches(|c: char| c == ' ' || c == '.')
}

fn reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().to_lowercase();
    let numbered = |prefix: &str| stem.strip_prefix(prefix).is_some_and(|n| n.len() == 1 && n != "0");
    RESERVED.contains(&stem.as_str()) || numbered("com") || numbered("lpt")
}

impl FileName {
    /// Liste blanche : du dernier élément du chemin, on ne garde que les lettres et chiffres (toutes écritures) et
    /// `KEPT_PUNCTUATION`. Tout le reste disparaît : caractères de contrôle, invisibles ou d'inversion du sens
    /// d'écriture, guillemets, points et barres d'autres écritures. Les espaces répétés sont réduits, la longueur
    /// est bornée en octets, puis une extension du type réel `kind` est imposée (ajoutée si le nom en porte une autre).
    pub fn clean(raw: Option<&str>, kind: FileKind) -> FileName {
        let last = raw.unwrap_or_default().rsplit(['/', '\\']).next().unwrap_or_default();
        let room = limits::ATTACHMENT_NAME_MAX_BYTES.saturating_sub(EXTENSION_ROOM);
        let mut kept = String::new();
        for c in last.chars().filter(|c| c.is_alphanumeric() || KEPT_PUNCTUATION.contains(*c)) {
            let repeated_space = c == ' ' && kept.ends_with(' ');
            if !repeated_space && kept.len().saturating_add(c.len_utf8()) <= room {
                kept.push(c);
            }
        }
        let mut name = trimmed(&kept).to_owned();
        if name.is_empty() {
            DEFAULT_NAME.clone_into(&mut name);
        }
        if reserved(&name) {
            name.insert(0, '_');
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

/// Résultat de l'analyse d'une pièce jointe (colonne `attachments.scan`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scan {
    Pending,
    Clean,
    Infected,
    Rejected,
    Error,
}

impl Scan {
    /// Valeur de la base ; toute autre chaîne est refusée.
    pub fn parse(value: &str) -> Option<Scan> {
        match value {
            "pending" => Some(Scan::Pending),
            "clean" => Some(Scan::Clean),
            "infected" => Some(Scan::Infected),
            "rejected" => Some(Scan::Rejected),
            "error" => Some(Scan::Error),
            _ => None,
        }
    }
}

/// Ce que l'écran d'une demande montre d'une pièce jointe (P1-T7c1) ou d'un fichier envoyé (P1-T7d3). Seule `Visible` a
/// un lien et un aperçu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    /// Copie reconstruite saine, encore gardée.
    Visible,
    /// Pas encore de copie : analyse en cours, ou format dont la copie n'existe pas encore (PDF, vidéo).
    Waiting,
    /// Refusée, infectée ou illisible : jamais montrée.
    Unreadable,
    /// Refusée par l'antivirus (P1-T7c2) : ni copie ni original.
    Blocked,
    /// Contenu supprimé (reçu ou envoyé : durée réglée, P2-T40b et P2-T8b4) : le nom et la taille restent.
    Expired,
    /// Fichier que nous avons joint à une réponse partie (P1-T7d3) : nom et taille seulement, ni aperçu ni lien (aucun
    /// téléchargement sans antivirus, F-MAIL-IN-8).
    Sent,
}

/// Copie reconstruite rangée ou non (`attachments.rendered_sha256`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rendered {
    Yes,
    No,
}

/// Garde du contenu : encore gardé, ou fini (expiré ou déjà purgé).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retention {
    Kept,
    Ended,
}

/// État affiché : la fin de la garde l'emporte, puis le refus ; une copie n'est montrée que si l'analyse l'a dite saine.
pub fn shown(scan: Scan, antivirus: Antivirus, copy: Rendered, retention: Retention) -> Shown {
    if retention == Retention::Ended {
        return Shown::Expired;
    }
    if antivirus == Antivirus::Infected {
        return Shown::Blocked;
    }
    match scan {
        Scan::Clean if copy == Rendered::Yes => Shown::Visible,
        Scan::Clean | Scan::Pending => Shown::Waiting,
        Scan::Infected | Scan::Rejected | Scan::Error => Shown::Unreadable,
    }
}

/// Unité d'une taille affichée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeUnit {
    Bytes,
    Kib,
    Mib,
}

/// Taille affichée, arrondie au-dessus dans l'unité la plus grande qui donne au moins 1.
pub fn size_label(bytes: u64) -> (u64, SizeUnit) {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * KIB;
    if bytes >= MIB {
        (bytes.div_ceil(MIB), SizeUnit::Mib)
    } else if bytes >= KIB {
        (bytes.div_ceil(KIB), SizeUnit::Kib)
    } else {
        (bytes, SizeUnit::Bytes)
    }
}
