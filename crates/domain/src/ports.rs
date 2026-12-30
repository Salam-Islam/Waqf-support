//! Ports : ce dont le cœur pur a besoin du monde extérieur (ARCHITECTURE.md §3). Le cœur ne lit jamais l'heure
//! ni le hasard lui-même : on les lui donne.

use crate::email::EmailAddress;
use crate::mailbox::{FetchBatch, ImapUid, MailCursor, MailFolder, SentMessageId, SourceError, UidValidity};
use crate::timestamp::Timestamp;

/// Heure courante. Production : horloge système (dans `app`) ; tests : `testkit::FakeClock`.
pub trait Clock {
    fn now(&self) -> Timestamp;
}

/// Santé des tâches de fond (P1-T18b) : noms des tâches dont la boucle ne donne plus signe de vie à `now`.
/// Production : `jobs::heartbeat::Heartbeats` ; la sonde interne `/tasksz` de `web` ne connaît que ce port.
pub trait TaskHealth {
    fn stalled(&self, now: Timestamp) -> Vec<&'static str>;
}

/// Aléa **non secret** : simulation, délais aléatoires (jitter), choix d'un élément. Reproductible depuis une graine
/// (`testkit::SeededRng`). Ne JAMAIS l'utiliser pour un jeton, un identifiant de session ou un code de récupération :
/// ces secrets exigent un [`SecretRng`].
pub trait Rng {
    fn next_u64(&mut self) -> u64;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SecretRngError {
    #[error("source d'aléa secret indisponible")]
    Unavailable,
}

/// Octets **secrets** (jetons, identifiants de session, codes de récupération), tirés du système d'exploitation.
///
/// Ce trait est volontairement distinct de [`Rng`] et aucun type constructible depuis une graine ne doit l'implémenter :
/// un code qui exige un `SecretRng` refuse ainsi, à la compilation, un générateur déterministe.
/// Seule l'adaptateur de production (P0-T8a, adossé à `getrandom`) l'implémente ; un test du dépôt le vérifie.
pub trait SecretRng {
    fn fill_secret(&mut self, buf: &mut [u8]) -> Result<(), SecretRngError>;
}

/// Source d'emails entrants (ARCHITECTURE §3) : IMAP (`ImapIdleSource`, T1b) ou mémoire (`MemorySource`, tests et
/// simulation). Contrat commun à toutes les implémentations, vérifié par les mêmes tests :
/// - `fetch` lit sans rien marquer (`BODY.PEEK[]`) les emails d'UID supérieur à `after.last_uid`, par UID croissant,
///   dans un [`FetchBatch`] borné. Si l'UIDVALIDITY du dossier n'est plus celle de `after`, la relève repart du début
///   (l'idempotence de l'ingestion écarte les doublons). Sans `after`, elle part du début.
/// - Un email annoncé au-delà de `MAX_RAW_EMAIL_BYTES` n'est jamais chargé ; la lecture réelle est **aussi** bornée à
///   `MAX_RAW_EMAIL_BYTES + 1` octets : un serveur qui ment sur la taille ne fait jamais charger plus (`TooLarge`).
/// - `mark_seen` pose `\Seen`, et seulement après le COMMIT de l'ingestion ; refusé si l'UIDVALIDITY a changé.
/// - `wait_for_new` rend la main quand du nouveau peut être arrivé (IDLE, ou délai de scrutation) ; jamais d'attente
///   sans fin côté appelant.
pub trait InboundMailSource {
    fn fetch(
        &mut self,
        folder: MailFolder,
        after: Option<MailCursor>,
    ) -> impl Future<Output = Result<FetchBatch, SourceError>> + Send;
    fn mark_seen(
        &mut self,
        folder: MailFolder,
        uid_validity: UidValidity,
        uid: ImapUid,
    ) -> impl Future<Output = Result<(), SourceError>> + Send;
    fn wait_for_new(&mut self, folder: MailFolder) -> impl Future<Output = Result<(), SourceError>> + Send;
}

/// Empreinte SHA-256 du brut d'un email : son seul nom dans le stockage, et la clé d'idempotence de la réception.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RawSha256([u8; 32]);

impl RawSha256 {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
    /// 64 chiffres hexadécimaux en minuscules.
    pub fn to_hex(&self) -> String {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        let mut hex = String::with_capacity(64);
        for byte in self.0 {
            for nibble in [byte >> 4, byte & 0x0f] {
                hex.push(char::from(DIGITS.get(usize::from(nibble)).copied().unwrap_or(b'0')));
            }
        }
        hex
    }
}

/// Échecs du stockage des bruts. Ne contient jamais de chemin ni de contenu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BlobError {
    #[error("stockage des emails indisponible")]
    Unavailable,
    /// Le contenu relu n'a plus l'empreinte sous laquelle il est rangé (ou dépasse la limite).
    #[error("email stocké corrompu")]
    Corrupted,
    #[error("email plus gros que la limite")]
    TooLarge,
}

/// Stockage du brut des emails, adressé par son contenu (ARCHITECTURE §3) : disque local (`store::blobs`), objet S3
/// plus tard. Bloquant : l'appelant asynchrone le confie à un fil dédié.
/// - `put` calcule lui-même l'empreinte (une clé fausse est impossible), écrit de façon atomique et durable, et refuse
///   plus de `MAX_RAW_EMAIL_BYTES` octets. Écrire deux fois le même contenu est sans effet.
/// - `get` relit au plus `MAX_RAW_EMAIL_BYTES + 1` octets et revérifie l'empreinte ; `None` si le contenu est absent.
pub trait BlobStore {
    fn put(&self, raw: &[u8]) -> Result<RawSha256, BlobError>;
    fn get(&self, key: RawSha256) -> Result<Option<Vec<u8>>, BlobError>;
    /// Supprime le contenu ; sans effet s'il est déjà absent (la purge peut être rejouée). Réservé à la purge des pièces
    /// jointes : la copie brute d'un email n'est jamais supprimée par ce chemin.
    fn delete(&self, key: RawSha256) -> Result<(), BlobError>;
}

/// Un message prêt à partir (P1-T9b2) : l'enveloppe, puis le brut MIME composé par `mail::compose`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingMail {
    pub from: EmailAddress,
    pub to: EmailAddress,
    pub raw: Vec<u8>,
}

/// Échec d'un envoi. Ne porte jamais le texte du serveur : il peut citer l'adresse du destinataire (`DATA_MODEL`
/// `outbox.send_error`). Seul le code SMTP à trois chiffres est gardé.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SendFailure {
    /// 5xx : refus définitif, pas de relance.
    #[error("refus définitif du serveur")]
    Permanent { code: Option<u16> },
    /// 4xx : refus temporaire, à relancer.
    #[error("refus temporaire du serveur")]
    Transient { code: Option<u16> },
    /// Connexion impossible, ou coupure ou délai avant le contenu : rien n'est parti.
    #[error("erreur réseau")]
    Network,
    /// Chiffrement impossible ou refusé : rien n'est parti en clair.
    #[error("chiffrement impossible")]
    Tls,
    /// Identifiants de la boîte refusés à `AUTH` (mot de passe expiré ou changé) : rien n'est parti, et le refus vise la
    /// boîte, pas le message. À relancer, comme `Tls`, le temps que l'exploitant corrige.
    #[error("identifiants de la boîte refusés")]
    Auth { code: Option<u16> },
    /// Coupure ou délai **après** le début du contenu (`DATA` accepté) : le message a pu arriver. Jamais relancé
    /// automatiquement (EMAIL §4.4) : un humain vérifie le dossier « Envoyés » avant de renvoyer.
    #[error("résultat inconnu")]
    Unknown,
}

impl SendFailure {
    /// Valeur de `outbox.send_error` : `smtp_permanent:550`, `smtp_transient:451`, `network`, `tls`. Un code SMTP
    /// hors des familles 2xx, 4xx et 5xx est omis. Des identifiants refusés s'écrivent `smtp_transient:535`, ou
    /// `smtp_transient` seul sans réponse du serveur : aucun autre échec relancé n'a de code 5xx ni d'absence de code.
    #[must_use]
    pub fn error_code(&self) -> String {
        let (kind, code) = match self {
            Self::Permanent { code } => ("smtp_permanent", *code),
            Self::Transient { code } | Self::Auth { code } => ("smtp_transient", *code),
            Self::Network => return "network".to_owned(),
            Self::Tls => return "tls".to_owned(),
            Self::Unknown => return "unknown_result".to_owned(),
        };
        match code.filter(|c| matches!(c, 200..=299 | 400..=599)) {
            Some(code) => format!("{kind}:{code}"),
            None => kind.to_owned(),
        }
    }
}

impl SendFailure {
    /// Délai avant la relance, après `attempts` tentatives faites (celle-ci comprise) : `None` pour un refus définitif et un résultat
    /// inconnu, et après `OUTBOX_MAX_ATTEMPTS` tentatives.
    #[must_use]
    pub fn retry_after(&self, attempts: u32) -> Option<std::time::Duration> {
        if matches!(self, Self::Permanent { .. } | Self::Unknown) || attempts >= crate::limits::OUTBOX_MAX_ATTEMPTS {
            return None;
        }
        let index = usize::try_from(attempts.saturating_sub(1)).unwrap_or(usize::MAX);
        let last = crate::limits::OUTBOX_BACKOFF_SECS.len().saturating_sub(1);
        let secs = crate::limits::OUTBOX_BACKOFF_SECS.get(index.min(last)).copied()?;
        Some(std::time::Duration::from_secs(secs))
    }

    /// L'échec vient de la boîte ou de son serveur (injoignable, 421 « service indisponible », identifiants ou chiffrement
    /// refusés), pas du message : le suivant de la même boîte échouerait autant, et on sait que rien n'est parti.
    #[must_use]
    pub fn mailbox_down(&self) -> bool {
        matches!(self, Self::Network | Self::Tls | Self::Auth { .. } | Self::Transient { code: Some(421) })
    }

    /// Comme `retry_after` pour une réponse en file depuis `waited` : quand la boîte est inutilisable (`mailbox_down`), le
    /// barème épuisé continue à son dernier délai jusqu'à `OUTBOX_HOLD_MAX`. Réécrire la réponse n'y changerait rien.
    #[must_use]
    pub fn reply_retry_after(&self, attempts: u32, waited: std::time::Duration) -> Option<std::time::Duration> {
        let held = self.mailbox_down() && waited < crate::limits::OUTBOX_HOLD_MAX;
        self.retry_after(if held { attempts.min(crate::limits::OUTBOX_MAX_ATTEMPTS - 1) } else { attempts })
    }
}

/// Contrôle du dossier « Envoyés » d'une boîte (EMAIL §4.4) : la copie d'une réponse y est-elle ? Lecture seule, rien
/// n'est marqué ni déplacé. `FolderMissing` si la boîte n'a pas de dossier réglé ou si le serveur ne le connaît pas :
/// jamais « absent », qui ferait conclure à tort que le message n'est pas parti.
pub trait SentLookup {
    fn has_message_id(&mut self, id: &SentMessageId) -> impl Future<Output = Result<bool, SourceError>> + Send;
}

/// Ce qu'a donné un dépôt dans « Envoyés ».
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deposited {
    Added,
    /// La copie y était déjà (le serveur la dépose lui-même, ou un essai précédent dont l'accord s'est perdu) : rien d'ajouté.
    AlreadyThere,
}

/// Dépôt de la copie d'une réponse envoyée dans « Envoyés » (F-MAIL-OUT-6, EMAIL §4.4), marquée lue. Le `Message-ID` est
/// cherché d'abord : refaire un dépôt ne fait jamais de doublon. `FolderMissing` : ni dossier réglé ou connu du serveur,
/// ni dossier annoncé `\Sent`.
pub trait SentDeposit {
    fn deposit_sent(
        &mut self,
        id: &SentMessageId,
        raw: &[u8],
    ) -> impl Future<Output = Result<Deposited, SourceError>> + Send;
}

/// Liste d'un dossier de la boîte pour le rapprochement (P2-T10b, EMAIL §4.7) : les emails arrivés depuis le jour UTC de
/// `since` (recherche `SINCE`), avec leur `Message-ID`. Lecture seule (`EXAMINE`) : rien n'est marqué ni déplacé. Plus de
/// `RECONCILE_MAX_UIDS` emails : `SourceError::TooMany`, rien n'est rendu.
pub trait MailboxListing {
    fn list_since(
        &mut self,
        folder: MailFolder,
        since: Timestamp,
    ) -> impl Future<Output = Result<crate::reconcile::Listing, SourceError>> + Send;
}

/// Rangement des vieux emails de la réception dans le dossier d'archives de la même boîte (P2-T16, EMAIL §4.8). Aucune
/// commande de suppression n'existe ici : un email rangé reste dans la boîte.
pub trait MailboxArchive {
    /// Numérotation de la réception, et UID croissants des emails arrivés avant le jour UTC de `before`. Lecture seule.
    fn arrived_before(
        &mut self,
        before: Timestamp,
    ) -> impl Future<Output = Result<(UidValidity, Vec<ImapUid>), SourceError>> + Send;
    /// Déplace ces emails. `UidValidityMismatch` : dossier renuméroté depuis, rien n'est déplacé.
    fn archive(
        &mut self,
        uid_validity: UidValidity,
        uids: &[ImapUid],
    ) -> impl Future<Output = Result<(), SourceError>> + Send;
}

/// Envoi d'un message (SMTP en production, faux en mémoire dans les tests).
pub trait OutboundMail {
    fn send(&self, mail: &OutgoingMail) -> impl Future<Output = Result<(), SendFailure>> + Send;
}
