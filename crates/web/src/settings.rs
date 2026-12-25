//! Réglages du serveur web, convertis en types sûrs à la frontière (parse, don't validate).

use std::fmt;

use url::Url;

/// Taille minimale d'une clé HMAC (CSRF, empreinte des IP) : 256 bits.
const HMAC_KEY_MIN_BYTES: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SettingsError {
    #[error(
        "public_origin doit être une origine seule (sans chemin, requête ni identifiants), en https hors machine locale"
    )]
    InvalidOrigin,
    #[error("la clé CSRF doit être en hexadécimal et faire au moins 32 octets")]
    InvalidCsrfKey,
    #[error("la clé ip_hash_key doit être en hexadécimal et faire au moins 32 octets")]
    InvalidIpHashKey,
    #[error("client_ip doit valoir \"proxy\" (derrière Caddy) ou \"peer\" (origine locale seulement)")]
    InvalidClientIp,
    #[error("help_center doit valoir \"off\", \"preview\" ou \"public\"")]
    InvalidHelpCenter,
    #[error("bot_source doit valoir \"off\", \"example\" ou \"live\"")]
    InvalidBotSource,
}

/// Ce que l'adresse publique du bot sert (P5-T4, réglage `bot_source`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BotSource {
    /// Rien : elle mène au formulaire.
    #[default]
    Off,
    /// Le bot d'exemple du dépôt, quelle que soit la base : pour un site d'essai.
    Example,
    /// La version en marche, contrôlée avec le journal d'audit (rôle `app_ro`).
    Live,
}

impl BotSource {
    pub fn parse(value: &str) -> Result<Self, SettingsError> {
        match value {
            "off" => Ok(Self::Off),
            "example" => Ok(Self::Example),
            "live" => Ok(Self::Live),
            _ => Err(SettingsError::InvalidBotSource),
        }
    }
}

/// Le centre d'aide public (P4-T2a, réglage `help_center`). Seul le propriétaire choisit `public`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HelpCenter {
    /// Ses adresses répondent 404, comme si elles n'existaient pas.
    #[default]
    Off,
    /// Servi, mais interdit aux moteurs de recherche.
    Preview,
    Public,
}

impl HelpCenter {
    pub fn parse(value: &str) -> Result<Self, SettingsError> {
        match value {
            "off" => Ok(Self::Off),
            "preview" => Ok(Self::Preview),
            "public" => Ok(Self::Public),
            _ => Err(SettingsError::InvalidHelpCenter),
        }
    }
}

pub struct Settings {
    pub public_origin: PublicOrigin,
    pub csrf_key: CsrfKey,
    /// Clé CSRF précédente, pendant une rotation : ses jetons restent acceptés (formulaires déjà ouverts), jamais émis.
    pub csrf_key_previous: Option<CsrfKey>,
    /// Source de l'IP du client (limitation des tentatives, audit).
    pub client_ip: crate::client_ip::ClientIpSource,
    /// Clé de l'empreinte HMAC des IP : l'IP en clair n'est jamais gardée.
    pub ip_hash_key: IpHashKey,
    /// Préfixe des numéros de conversation de cette instance (ADR 0014), pour les afficher et les lire.
    pub conversation_prefix: domain::ConversationPrefix,
    /// Liens permis dans les réponses de la bibliothèque (BOT §4, P1-T12c) : hôte exact et début de chemin.
    pub allowed_links: domain::response::AllowedLinks,
    /// Délai d'annulation d'une réponse (P1-T9c5) sans réglage de l'application (P2-T8a, `Shared::service`).
    pub reply_cancel: domain::reply::CancelWindow,
    /// Objectifs SLA par priorité (F-SLA-1, P2-T4c), de même.
    pub sla: domain::sla::SlaPolicy,
}

/// Origine publique du service (`https://support.example.org`), comparée à l'en-tête `Origin` des requêtes qui modifient un état.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicOrigin(String);

impl PublicOrigin {
    pub fn parse(input: &str) -> Result<Self, SettingsError> {
        let url = Url::parse(input).map_err(|_| SettingsError::InvalidOrigin)?;
        // `http://` seulement pour la machine locale (développement, tests) : ailleurs, le cookie et le jeton CSRF passeraient en clair.
        let local = is_local(&url);
        let bare = (url.scheme() == "https" || (url.scheme() == "http" && local))
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none();
        bare.then(|| Self(url.origin().ascii_serialization())).ok_or(SettingsError::InvalidOrigin)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Origine de la machine locale (développement, tests).
    pub(crate) fn is_local(&self) -> bool {
        Url::parse(&self.0).is_ok_and(|url| is_local(&url))
    }
}

fn is_local(url: &Url) -> bool {
    matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}

/// Clé HMAC en hexadécimal, d'au moins `HMAC_KEY_MIN_BYTES` octets.
fn hmac_key(hex: &str) -> Option<Vec<u8>> {
    let key = data_encoding::HEXLOWER_PERMISSIVE.decode(hex.as_bytes()).ok()?;
    (key.len() >= HMAC_KEY_MIN_BYTES).then_some(key)
}

/// Clé secrète qui signe les jetons CSRF. Son `Debug` ne la montre jamais.
#[derive(Clone)]
pub struct CsrfKey(Vec<u8>);

impl CsrfKey {
    pub fn from_hex(hex: &str) -> Result<Self, SettingsError> {
        hmac_key(hex).map(Self).ok_or(SettingsError::InvalidCsrfKey)
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for CsrfKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CsrfKey(<masquée>)")
    }
}

/// Clé secrète de l'empreinte HMAC-SHA-256 des IP (secret `ip_hash_key`). Son `Debug` ne la montre jamais.
#[derive(Clone)]
pub struct IpHashKey(Vec<u8>);

impl IpHashKey {
    pub fn from_hex(hex: &str) -> Result<Self, SettingsError> {
        hmac_key(hex).map(Self).ok_or(SettingsError::InvalidIpHashKey)
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for IpHashKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("IpHashKey(<masquée>)")
    }
}
