//! Entrée du journal d'audit (P0-T6b) : codes, identifiants, nombres et booléens (INV-11). Les types refusent le texte
//! libre, les emails et les écritures non latines. Un code ne vient que d'un littéral du code source (`from_static`) : un nom
//! saisi ne peut pas devenir un code. Un nombre (`Int`) ou une empreinte d'IP reste sous la responsabilité de l'appelant.

use std::collections::BTreeMap;
use std::fmt;

use uuid::Uuid;

use crate::limits::{AUDIT_CODE_MAX_SEGMENTS, AUDIT_CODE_SEGMENT_MAX_BYTES, AUDIT_DETAILS_MAX_ENTRIES};
use crate::{AgentId, ContactId, Locale};

/// Les erreurs ne répètent jamais la valeur refusée.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AuditError {
    #[error("code d'audit mal formé")]
    InvalidCode,
    #[error("cible d'audit mal formée")]
    InvalidTarget,
    #[error("trop de détails d'audit")]
    TooManyDetails,
    #[error("détail d'audit en double")]
    DuplicateDetail,
}

/// Un segment : une minuscule ASCII, puis des minuscules, chiffres ou `_`, au plus 32 octets.
fn is_segment(segment: &str, allow_digits: bool) -> bool {
    let mut chars = segment.chars();
    segment.len() <= AUDIT_CODE_SEGMENT_MAX_BYTES
        && chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c == '_' || (allow_digits && c.is_ascii_digit()))
}

/// Code d'audit : action (`agent.login`), clé ou valeur de détail. De 1 à 4 segments séparés par des points.
/// Seulement un littéral : chaque nouveau code passe par une PR qui le montre (jamais `Box::leak` d'une saisie).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AuditCode(&'static str);

impl AuditCode {
    pub fn from_static(input: &'static str) -> Result<Self, AuditError> {
        let segments = input.split('.');
        let count = segments.clone().count();
        if count <= AUDIT_CODE_MAX_SEGMENTS && segments.into_iter().all(|s| is_segment(s, true)) {
            Ok(Self(input))
        } else {
            Err(AuditError::InvalidCode)
        }
    }

    pub fn as_str(&self) -> &'static str {
        self.0
    }
}

/// Qui a agi. Un agent ou un contact est toujours identifié ; un job ou le bot ne l'est jamais.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditActor {
    Agent(AgentId),
    Contact(ContactId),
    System,
    Bot,
}

impl AuditActor {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Agent(_) => "agent",
            Self::Contact(_) => "contact",
            Self::System => "system",
            Self::Bot => "bot",
        }
    }

    pub fn id(&self) -> Option<Uuid> {
        match self {
            Self::Agent(id) => Some(id.as_uuid()),
            Self::Contact(id) => Some(id.as_uuid()),
            Self::System | Self::Bot => None,
        }
    }
}

/// Sur quoi porte l'action : un genre (`agent`, `conversation`…) et un identifiant non nul. Rendu `genre:uuid`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditTarget {
    kind: String,
    id: Uuid,
}

impl AuditTarget {
    pub fn new(kind: &str, id: Uuid) -> Result<Self, AuditError> {
        if is_segment(kind, false) && !id.is_nil() {
            Ok(Self { kind: kind.to_owned(), id })
        } else {
            Err(AuditError::InvalidTarget)
        }
    }
}

impl fmt::Display for AuditTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.kind, self.id.hyphenated())
    }
}

/// Empreinte HMAC-SHA-256 à clé d'une IP, calculée hors du domaine (jamais `sha256(ip)`, réversible). Jamais affichée.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct IpHash([u8; 32]);

impl IpHash {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for IpHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("IpHash(…)")
    }
}

/// Valeur d'un détail : jamais de texte libre. `Int` est un compteur ou une quantité, jamais un identifiant externe
/// (téléphone, IP, numéro de pièce).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuditValue {
    Int(i64),
    Bool(bool),
    Code(AuditCode),
    Id(Uuid),
    /// Empreinte SHA-256 d'un contenu (version du bot) : elle le désigne sans le révéler.
    Digest([u8; 32]),
    /// Code de langue (2 ou 3 lettres) d'un texte, jamais celle d'une personne.
    Lang(Locale),
}

/// Détails d'une entrée : objet plat d'au plus `AUDIT_DETAILS_MAX_ENTRIES` clés distinctes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditDetails(BTreeMap<AuditCode, AuditValue>);

impl AuditDetails {
    pub fn new() -> Self {
        Self::default()
    }

    /// La clé est un code d'un seul segment (`passkeys`), comme l'exige `audit.details_ok`.
    pub fn insert(&mut self, key: AuditCode, value: AuditValue) -> Result<(), AuditError> {
        if key.as_str().contains('.') {
            return Err(AuditError::InvalidCode);
        }
        if self.0.contains_key(&key) {
            return Err(AuditError::DuplicateDetail);
        }
        if self.0.len() >= AUDIT_DETAILS_MAX_ENTRIES {
            return Err(AuditError::TooManyDetails);
        }
        self.0.insert(key, value);
        Ok(())
    }

    pub fn iter(&self) -> impl Iterator<Item = (&AuditCode, &AuditValue)> {
        self.0.iter()
    }
}

/// Une ligne d'audit à écrire. L'horodatage et la chaîne sont posés par la base (`audit_append`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEntry {
    pub actor: AuditActor,
    pub action: AuditCode,
    pub target: Option<AuditTarget>,
    pub ip_hash: Option<IpHash>,
    pub details: AuditDetails,
}
