//! Email entrant analysé (P1-T3b, EMAIL §2 étapes 3 et 4) : ce que la suite (classification, rattachement, affichage)
//! lit d'un email, sans jamais revenir au brut. Toutes les listes et tous les textes sont bornés (`domain::limits`).

use crate::auth::AuthResults;
use crate::classify::ReportKind;
use crate::{EmailAddress, Locale};

/// Clé d'idempotence (F-MAIL-IN-3, décision D1) : Message-ID normalisé et expéditeur, ou, sans Message-ID, l'empreinte
/// du brut. Ces octets sont hachés (SHA-256) pour `email_meta.message_id_hash` (P1-T5).
/// La classe d'authentification fait partie de la clé (règle D7 de P1-T5c) : une copie usurpée, arrivée la première,
/// ne fait jamais passer la vraie (DMARC `pass` pour le domaine exact du `From`) pour un doublon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdempotenceKey {
    MessageId { id: String, from: String, auth: KeyAuth },
    Raw,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAuth {
    DmarcAligned,
    Unverified,
}

impl IdempotenceKey {
    /// Octets à hacher ; `raw_sha256` sert quand le Message-ID manque.
    pub fn material(&self, raw_sha256: &[u8; 32]) -> Vec<u8> {
        match self {
            Self::MessageId { id, from, auth } => {
                let auth: &[u8] = if *auth == KeyAuth::DmarcAligned { b"\0dmarc" } else { b"\0none" };
                [b"mid\0".as_slice(), id.as_bytes(), b"\0", from.as_bytes(), auth].concat()
            }
            Self::Raw => [b"raw\0".as_slice(), raw_sha256.as_slice()].concat(),
        }
    }
}

/// L'expéditeur tel que reçu, et à côté l'adresse validée quand elle passe `EmailAddress` (EMAIL §2bis) : un
/// expéditeur illisible ne fait jamais perdre l'email.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sender {
    pub raw: Option<String>,
    /// Nom affiché du `From`, décodé (RFC 2047) et borné.
    pub display_name: Option<String>,
    pub address: Option<EmailAddress>,
}

impl Sender {
    /// Domaine de l'adresse brute, en minuscules (règle « suspect » de F-MAIL-IN-7).
    pub fn domain(&self) -> Option<String> {
        let raw = self.raw.as_deref()?;
        raw.rsplit_once('@').map(|(_, domain)| domain.trim_end_matches('>').to_ascii_lowercase())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    pub name: Option<String>,
    pub declared_mime: String,
    pub size_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedEmail {
    pub message_id: Option<String>,
    pub key: IdempotenceKey,
    pub in_reply_to: Vec<String>,
    pub references: Vec<String>,
    pub from: Sender,
    /// `Delivered-To`, `To` et `Cc`, dans cet ordre, adresses brutes.
    pub recipients: Vec<String>,
    pub subject: String,
    /// Date annoncée par l'expéditeur (secondes Unix), jamais utilisée comme heure de réception.
    pub date: Option<i64>,
    /// En-têtes utiles à la classification (P1-T4) : `(nom en minuscules, valeur)`.
    pub classification_headers: Vec<(String, String)>,
    /// Rapport MIME de la partie principale (`multipart/report`) : DSN ou accusé de lecture (P1-T4).
    pub report: Option<ReportKind>,
    pub text: Option<String>,
    /// HTML décodé, **non nettoyé** : jamais affiché avant ammonia (P1-T8).
    pub html: Option<String>,
    pub attachments: Vec<Attachment>,
    pub auth: AuthResults,
    /// Pourquoi l'email est suspect (F-MAIL-IN-7, P1-T4b) : vide si rien n'est suspect ; chaque raison au plus une fois.
    pub suspicion: Vec<SuspicionReason>,
    /// Détails d'un DSN standard (RFC 3464), pour rattacher le bounce et marquer l'adresse (P1-T5, P1-T6).
    pub dsn: Option<DsnReport>,
    /// Langue lue dans l'email (P1-T13c, `language::detect`) : `None` si elle reste inconnue.
    pub language: Option<Locale>,
}

impl ParsedEmail {
    pub fn is_suspicious(&self) -> bool {
        !self.suspicion.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SuspicionReason {
    /// Se réclame d'un domaine protégé sans DMARC `pass` pour ce domaine exact.
    DmarcNotPass,
    /// Zéro ou plusieurs `From`, ou plusieurs adresses dans le `From`.
    AmbiguousFrom,
    /// Domaine extérieur, mais nom affiché qui imite un domaine protégé (homoglyphes compris).
    DisplayNameImpersonation,
}

/// Destinataires d'un DSN par action (bornés à `PARSED_MAX_RECIPIENTS` en tout) et Message-ID de l'email d'origine.
/// Rien n'y est vérifié : une adresse n'est marquée en échec que si ce Message-ID est l'un des nôtres (D5).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DsnReport {
    pub failed: Vec<String>,
    pub delayed: Vec<String>,
    /// Ceux de `failed` dont le code étendu dit l'adresse morte (`EnhancedStatus::address_gone`, P2-T27).
    pub gone: Vec<String>,
    pub original_message_id: Option<String>,
}

/// Pourquoi un email stocké n'est pas analysé (décision D4) : son brut reste pour un humain, sans réponse automatique.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseRefusal {
    MimeTooDeep,
    TooManyParts,
    Unparsable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseOutcome {
    Parsed(Box<ParsedEmail>),
    Refused(ParseRefusal),
}
