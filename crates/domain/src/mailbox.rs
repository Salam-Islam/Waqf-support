//! Boîtes mail (P1-T1) : relève (dossiers, UID IMAP, curseur de reprise, lots bornés) et nom du secret d'une boîte.
//! Types purs : l'adaptateur IMAP (T1b) et `MemorySource` les produisent, le job de réception (P1-T2) les consomme.

use std::num::NonZeroU32;

use crate::limits;

/// Dossier relevé (F-MAIL-IN-1) : la réception, et les indésirables, dont les emails seront classés `Spam`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailFolder {
    Inbox,
    Junk,
}

/// Longueur maximale d'un nom de domaine (RFC 1035) ; borne le `Message-ID` cherché dans « Envoyés ».
const SENT_ID_DOMAIN_MAX: usize = 253;

/// `Message-ID` d'une réponse écrit par l'application (`<uuid@domaine-de-réponse>`, EMAIL §4.1), reparsé à la frontière
/// avant d'entrer dans une commande IMAP de recherche (EMAIL §4.4) : un identifiant tiers (`client-1@example.net`) ou
/// tout texte qui pourrait modifier la commande (guillemet, espace, retour à la ligne, `\`, `(`, `{`, `*`) est refusé.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentMessageId(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("Message-ID de réponse invalide")]
pub struct SentMessageIdError;

impl SentMessageId {
    pub fn parse(text: &str) -> Result<Self, SentMessageIdError> {
        let inner = text.strip_prefix('<').and_then(|t| t.strip_suffix('>')).ok_or(SentMessageIdError)?;
        let (uuid, domain) = inner.split_once('@').ok_or(SentMessageIdError)?;
        let uuid_ok = matches!(uuid.len(), 32 | 36) && uuid.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
        let domain_ok = !domain.is_empty()
            && domain.len() <= SENT_ID_DOMAIN_MAX
            && !domain.starts_with(['.', '-'])
            && domain.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
        if uuid_ok && domain_ok { Ok(Self(text.to_owned())) } else { Err(SentMessageIdError) }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// UID IMAP d'un email : entier de 32 bits non nul (RFC 9051 §2.3.1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ImapUid(NonZeroU32);

impl ImapUid {
    pub fn new(uid: u32) -> Option<Self> {
        NonZeroU32::new(uid).map(Self)
    }
    pub fn get(self) -> u32 {
        self.0.get()
    }
}

/// UIDVALIDITY d'un dossier : si elle change, les anciens UID ne désignent plus les mêmes emails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UidValidity(NonZeroU32);

impl UidValidity {
    pub fn new(value: u32) -> Option<Self> {
        NonZeroU32::new(value).map(Self)
    }
    pub fn get(self) -> u32 {
        self.0.get()
    }
}

/// Où reprendre : le dernier UID traité (0 si aucun) sous une UIDVALIDITY donnée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MailCursor {
    pub uid_validity: UidValidity,
    pub last_uid: u32,
}

/// Un email lu (sans le marquer comme lu), ou refusé sans être chargé parce qu'il dépasse `MAX_RAW_EMAIL_BYTES`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fetched {
    Message {
        uid: ImapUid,
        raw: Vec<u8>,
    },
    /// `size` : la taille annoncée par le serveur, ou la quantité lue au moment du dépassement.
    TooLarge {
        uid: ImapUid,
        size: u64,
    },
    /// Présent dans la boîte, mais que le serveur ne rend toujours pas après `IMAP_UNREADABLE_PATIENCE`, alors qu'il
    /// rend un email plus récent : dépassé, pour ne pas bloquer la boîte, et signalé.
    Unreadable {
        uid: ImapUid,
    },
}

impl Fetched {
    pub fn uid(&self) -> ImapUid {
        match self {
            Fetched::Message { uid, .. } | Fetched::TooLarge { uid, .. } | Fetched::Unreadable { uid } => *uid,
        }
    }
}

/// Un lot relevé : UID strictement croissants, au plus `INGEST_BATCH_MAX_MESSAGES` emails et `INGEST_BATCH_MAX_BYTES`
/// octets (le premier email est toujours admis), aucun `Message` au-delà de `MAX_RAW_EMAIL_BYTES`. Vide : rien de nouveau.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchBatch {
    uid_validity: UidValidity,
    items: Vec<Fetched>,
    bytes: usize,
}

/// Pourquoi un email n'entre pas dans le lot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchRefused {
    /// Le lot est plein : l'email viendra au lot suivant.
    Full,
    /// UID pas plus grand que le précédent : erreur de l'adaptateur.
    UidNotIncreasing,
}

impl FetchBatch {
    pub fn new(uid_validity: UidValidity) -> Self {
        Self { uid_validity, items: Vec::new(), bytes: 0 }
    }

    /// Ajoute un email. Un `Message` trop gros devient `TooLarge` : un lot ne transporte jamais plus que la limite.
    pub fn push(&mut self, item: Fetched) -> Result<(), BatchRefused> {
        if self.items.last().is_some_and(|last| last.uid() >= item.uid()) {
            return Err(BatchRefused::UidNotIncreasing);
        }
        let item = match item {
            Fetched::Message { uid, raw } if raw.len() > limits::MAX_RAW_EMAIL_BYTES => {
                Fetched::TooLarge { uid, size: u64::try_from(raw.len()).unwrap_or(u64::MAX) }
            }
            other => other,
        };
        let size = match &item {
            Fetched::Message { raw, .. } => raw.len(),
            Fetched::TooLarge { .. } | Fetched::Unreadable { .. } => 0,
        };
        let admitted = self.items.is_empty()
            || (self.items.len() < limits::INGEST_BATCH_MAX_MESSAGES
                && self.bytes.saturating_add(size) <= limits::INGEST_BATCH_MAX_BYTES);
        if !admitted {
            return Err(BatchRefused::Full);
        }
        self.bytes = self.bytes.saturating_add(size);
        self.items.push(item);
        Ok(())
    }

    pub fn uid_validity(&self) -> UidValidity {
        self.uid_validity
    }
    pub fn items(&self) -> &[Fetched] {
        &self.items
    }
}

/// Échecs d'une source. Ne contient jamais le message du serveur, une adresse ou un contenu d'email.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SourceError {
    #[error("serveur de messagerie injoignable")]
    Unavailable,
    #[error("authentification refusée par le serveur de messagerie")]
    AuthFailed,
    #[error("dossier introuvable, ou refusé par le serveur de messagerie")]
    FolderMissing,
    #[error("réponse du serveur de messagerie non conforme")]
    Protocol,
    /// Un email présent dans la boîte n'est ni décrit ni rendu : rien n'est relevé après lui, nouvel essai plus tard.
    #[error("email présent dans la boîte mais non rendu par le serveur de messagerie")]
    Unreadable,
    /// Comme `Unreadable`, depuis plus de `IMAP_UNREADABLE_PATIENCE`, et aucun email plus récent n'est rendu non plus :
    /// le dossier est bloqué, une personne doit regarder la boîte.
    #[error("dossier bloqué : aucun email rendu par le serveur de messagerie depuis trop longtemps")]
    Blocked,
    /// L'UIDVALIDITY a changé depuis la relève : l'UID ne désigne plus le même email, rien n'est marqué.
    #[error("UIDVALIDITY changée depuis la relève")]
    UidValidityMismatch,
    /// Le secret de la boîte est illisible (fichier, droits, encodage) : jamais sa valeur.
    #[error("secret de la boîte illisible")]
    SecretUnavailable,
    /// Rapprochement (P2-T10b) : plus d'emails sur la période que `RECONCILE_MAX_UIDS`.
    #[error("trop d'emails dans le dossier pour un rapprochement")]
    TooMany,
    /// Copie d'une réponse plus grosse que `MAX_RAW_EMAIL_BYTES` (P1-T9b3) : jamais déposée, rien ne sert de réessayer.
    #[error("email trop gros pour être déposé")]
    TooLarge,
    /// Archivage (P2-T16) : le serveur ne sait pas déplacer (`MOVE`, RFC 6851). Rien n'est rangé : copier puis supprimer
    /// pourrait perdre un email.
    #[error("le serveur de messagerie ne sait pas déplacer un email")]
    MoveUnsupported,
    /// Archivage (P2-T16) : le serveur refuse de déplacer ces emails-là (dossier plein, email verrouillé). Ils restent.
    #[error("le serveur de messagerie refuse de déplacer ces emails")]
    MoveRefused,
}

impl SourceError {
    /// Code court sans donnée personnelle, écrit dans un rapport de rapprochement impossible (P2-T10b).
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::AuthFailed => "auth_failed",
            Self::FolderMissing => "folder_missing",
            Self::Protocol | Self::Unreadable | Self::Blocked | Self::UidValidityMismatch | Self::TooLarge => {
                "protocol"
            }
            Self::SecretUnavailable => "secret_unavailable",
            Self::TooMany => "too_many",
            Self::MoveUnsupported => "move_unsupported",
            Self::MoveRefused => "move_refused",
        }
    }
}

/// Pourquoi un email est rejeté avant d'être stocké (EMAIL §2, étape 1) : inscrit au registre, jamais traité.
/// Profondeur MIME et nombre de parties : vérifiées au parsing (P1-T3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RejectReason {
    #[error("email plus gros que la limite")]
    TooLarge,
    #[error("en-têtes plus gros que la limite")]
    HeadersTooLarge,
}

/// Bornes vérifiables sans parseur : taille totale, et taille des en-têtes, jusqu'à la première ligne vide incluse
/// (`\n\n` ou `\n\r\n`) ; sans ligne vide, tout l'email est en-tête. Ne lit jamais plus de `MAX_HEADERS_BYTES + 2`
/// octets : une ligne vide qui commence au plus tard à `MAX_HEADERS_BYTES - 1` tient dans cette fenêtre.
pub fn check_raw_email(raw: &[u8]) -> Result<(), RejectReason> {
    if raw.len() > limits::MAX_RAW_EMAIL_BYTES {
        return Err(RejectReason::TooLarge);
    }
    let window = raw.get(..limits::MAX_HEADERS_BYTES.saturating_add(2)).unwrap_or(raw);
    let blank_line = (0..window.len().min(limits::MAX_HEADERS_BYTES)).find(|&i| {
        let rest = window.get(i..).unwrap_or_default();
        rest.starts_with(b"\n\n") || rest.starts_with(b"\n\r\n")
    });
    if blank_line.is_some() || raw.len() <= limits::MAX_HEADERS_BYTES {
        Ok(())
    } else {
        Err(RejectReason::HeadersTooLarge)
    }
}

/// Nom d'un secret de `$CREDENTIALS_DIRECTORY` (colonne `mailboxes.secret_ref`, même règle en SQL) : jamais le secret.
/// Toujours `mailbox-…` : une boîte ne désigne jamais un secret du serveur (`csrf_key`, `db_password`…), qui partirait
/// vers son serveur IMAP. Après le préfixe, jamais de point en premier : ni `.`, ni `..`, ni fichier caché.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretName(String);

/// Préfixe obligatoire des secrets de boîte (même règle en SQL, migration 0012).
pub const SECRET_NAME_PREFIX: &str = "mailbox-";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SecretNameError {
    #[error(
        "nom de secret invalide : « mailbox- » puis a-z, 0-9, « _ », « - » ou « . » (64 au plus, sans point après le préfixe)"
    )]
    Invalid,
}

impl SecretName {
    pub fn parse(input: &str) -> Result<Self, SecretNameError> {
        let allowed = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.');
        let valid = input.len() <= limits::SECRET_NAME_MAX_BYTES
            && input.strip_prefix(SECRET_NAME_PREFIX).is_some_and(|rest| !rest.is_empty() && !rest.starts_with('.'))
            && input.bytes().all(allowed);
        if valid { Ok(Self(input.to_owned())) } else { Err(SecretNameError::Invalid) }
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Mode d'envoi d'une boîte (P2-T10, colonne `mailboxes.send_mode`, même liste en SQL). En marche parallèle, la boîte
/// reçoit et traite tout, l'équipe peut répondre, mais aucune réponse ne part au public : elle est retenue, et ne part
/// jamais plus tard, même si l'envoi est rallumé (EMAIL §4.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendMode {
    /// Les réponses partent (mode ordinaire).
    Live,
    /// Marche parallèle : les réponses sont retenues.
    Parallel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("mode d'envoi inconnu : « live » ou « parallel »")]
pub struct SendModeError;

impl SendMode {
    pub fn parse(input: &str) -> Result<Self, SendModeError> {
        match input {
            "live" => Ok(Self::Live),
            "parallel" => Ok(Self::Parallel),
            _ => Err(SendModeError),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Parallel => "parallel",
        }
    }
}
