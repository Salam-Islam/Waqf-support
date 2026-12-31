//! Identifiants typés : impossible de passer une conversation là où un agent est attendu.
//!
//! Une seule écriture en texte : UUID à tirets (8-4-4-4-12), rendu en minuscules. Ce module ne génère aucun
//! identifiant (la base le fait, `uuidv7()`), il ne fait que valider ceux qu'il reçoit.

use std::fmt;
use std::num::NonZeroU128;

use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum IdError {
    #[error("identifiant nul")]
    Nil,
    #[error("identifiant mal formé")]
    Malformed,
}

// Identifiants stockés en `u128` (même ordre que les octets) : une comparaison = une opération, preuves Kani rapides.
/// Longueur d'un UUID écrit avec tirets.
const HYPHENATED_LEN: usize = 36;

fn check(uuid: Uuid) -> Result<Uuid, IdError> {
    if uuid.is_nil() { Err(IdError::Nil) } else { Ok(uuid) }
}

fn parse_hyphenated(input: &str) -> Result<Uuid, IdError> {
    // Seule la forme à tirets fait 36 octets : les formes sans tirets, avec accolades ou `urn:uuid:` sont refusées.
    if input.len() != HYPHENATED_LEN {
        return Err(IdError::Malformed);
    }
    check(Uuid::try_parse(input).map_err(|_| IdError::Malformed)?)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConversationId(u128);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AgentId(u128);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContactId(u128);

/// Boîte mail relevée (table `mailboxes`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MailboxId(u128);

/// Message d'une conversation (table `messages`), réservé avant la décision (`store::conversation::new_message_id`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MessageId(u128);

/// Tag du catalogue (table `tags`) : on ne manipule que son identifiant, jamais son libellé.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TagId(u128);

/// Proposition d'étiquette en attente (table `tag_proposals`, P2-T26b).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TagProposalId(u128);

/// Passage de l'IA (table `ai_runs`, P6-T5b2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AiRunId(u128);

impl AiRunId {
    pub fn parse(input: &str) -> Result<Self, IdError> {
        parse_hyphenated(input).map(|u| Self(u.as_u128()))
    }
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        Uuid::from_u128(self.0)
    }
}

/// Essai de l'IA (table `ai_sandbox`, P6-T7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AiSandboxId(u128);

impl AiSandboxId {
    pub fn parse(input: &str) -> Result<Self, IdError> {
        parse_hyphenated(input).map(|u| Self(u.as_u128()))
    }
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        Uuid::from_u128(self.0)
    }
}

/// Texte écrit par l'IA pour un agent (table `ai_texts`, P6-T3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AiTextId(u128);

impl AiTextId {
    pub fn parse(input: &str) -> Result<Self, IdError> {
        parse_hyphenated(input).map(|u| Self(u.as_u128()))
    }
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        Uuid::from_u128(self.0)
    }
}

/// Ligne d'envoi (table `outbox`) d'un accusé de réception : son Message-ID la porte (`ack-<ligne>`, P1-T16c).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AckId(u128);

impl AckId {
    pub fn parse(input: &str) -> Result<Self, IdError> {
        parse_hyphenated(input).map(|u| Self(u.as_u128()))
    }
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        Uuid::from_u128(self.0)
    }
}

/// Liste sans demande (table `bot_lists`, P5-T16).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BotListId(u128);

impl BotListId {
    pub fn parse(input: &str) -> Result<Self, IdError> {
        parse_hyphenated(input).map(|u| Self(u.as_u128()))
    }
    pub fn from_uuid(uuid: Uuid) -> Result<Self, IdError> {
        check(uuid).map(|u| Self(u.as_u128()))
    }
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        Uuid::from_u128(self.0)
    }
}

/// Signalement d'un texte du bot (table `bot_reports`, P5-T5d).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BotReportId(u128);

impl BotReportId {
    pub fn parse(input: &str) -> Result<Self, IdError> {
        parse_hyphenated(input).map(|u| Self(u.as_u128()))
    }
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        Uuid::from_u128(self.0)
    }
}

/// Entrée d'une liste sans demande (table `bot_list_entries`, P5-T16).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ListEntryId(u128);

impl ListEntryId {
    pub fn parse(input: &str) -> Result<Self, IdError> {
        parse_hyphenated(input).map(|u| Self(u.as_u128()))
    }
    /// Numéro calculé par l'appelant (UUID version 8) : le même envoi, renvoyé, a le même.
    #[must_use]
    pub fn from_digest(digest: [u8; 16]) -> Self {
        Self(uuid::Builder::from_custom_bytes(digest).into_uuid().as_u128())
    }
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        Uuid::from_u128(self.0)
    }
}

/// Entrée du catalogue des produits, plateformes et thèmes (table `catalogue_items`, P2-T33). Jamais nul, comme `RuleId` et pour la même raison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CatalogueItemId(NonZeroU128);

impl CatalogueItemId {
    pub fn parse(input: &str) -> Result<Self, IdError> {
        NonZeroU128::new(parse_hyphenated(input)?.as_u128()).map(Self).ok_or(IdError::Nil)
    }
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        Uuid::from_u128(self.0.get())
    }
}

/// Règle de répartition des nouvelles demandes (table `routing_rules`, P1-T13e). Jamais nul, et le type le dit :
/// `Option<RuleId>` tient dans 16 octets, `decide::Event` ne grossit pas (les preuves Kani y perdaient la mémoire du runner).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RuleId(NonZeroU128);

impl RuleId {
    pub fn parse(input: &str) -> Result<Self, IdError> {
        NonZeroU128::new(parse_hyphenated(input)?.as_u128()).map(Self).ok_or(IdError::Nil)
    }
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        Uuid::from_u128(self.0.get())
    }
}

/// Équipe, destination d'une règle de répartition (table `teams`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TeamId(u128);

impl TeamId {
    pub fn parse(input: &str) -> Result<Self, IdError> {
        parse_hyphenated(input).map(|u| Self(u.as_u128()))
    }
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        Uuid::from_u128(self.0)
    }
}

/// Réponse de la bibliothèque (table `responses`, P1-T12) : identifiant stable, gardé par toutes ses révisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResponseId(u128);

impl ResponseId {
    pub fn parse(input: &str) -> Result<Self, IdError> {
        parse_hyphenated(input).map(|u| Self(u.as_u128()))
    }
    pub fn from_uuid(uuid: Uuid) -> Result<Self, IdError> {
        check(uuid).map(|u| Self(u.as_u128()))
    }
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        Uuid::from_u128(self.0)
    }
}

/// Article du centre d'aide (table `articles`, P4-T1) : une page dans une langue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ArticleId(u128);

impl ArticleId {
    pub fn parse(input: &str) -> Result<Self, IdError> {
        parse_hyphenated(input).map(|u| Self(u.as_u128()))
    }
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        Uuid::from_u128(self.0)
    }
}

/// Image du centre d'aide (table `article_images`, P4-T1e) ; son adresse : `domain::article_image`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ArticleImageId(u128);

impl ArticleImageId {
    pub fn parse(input: &str) -> Result<Self, IdError> {
        parse_hyphenated(input).map(|u| Self(u.as_u128()))
    }
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        Uuid::from_u128(self.0)
    }
}

/// Collection du centre d'aide (table `kb_collections`, P4-T1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CollectionId(u128);

impl CollectionId {
    pub fn parse(input: &str) -> Result<Self, IdError> {
        parse_hyphenated(input).map(|u| Self(u.as_u128()))
    }
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        Uuid::from_u128(self.0)
    }
}

/// Bulletin d'incident (table `bulletins`, P4-T4). Jamais nul, comme `RuleId` et pour la même raison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BulletinId(NonZeroU128);

impl BulletinId {
    pub fn parse(input: &str) -> Result<Self, IdError> {
        NonZeroU128::new(parse_hyphenated(input)?.as_u128()).map(Self).ok_or(IdError::Nil)
    }
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        Uuid::from_u128(self.0.get())
    }
}

/// Identifiant d'une opération sur le bot, choisi par le navigateur : une opération rejouée (double clic, renvoi après
/// coupure) n'a pas de second effet (BOT §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BotOpId(u128);

impl BotOpId {
    pub fn parse(input: &str) -> Result<Self, IdError> {
        parse_hyphenated(input).map(|u| Self(u.as_u128()))
    }
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        Uuid::from_u128(self.0)
    }
}

impl ConversationId {
    pub fn from_uuid(uuid: Uuid) -> Result<Self, IdError> {
        check(uuid).map(|u| Self(u.as_u128()))
    }
    pub fn parse(input: &str) -> Result<Self, IdError> {
        parse_hyphenated(input).map(|u| Self(u.as_u128()))
    }
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        Uuid::from_u128(self.0)
    }
}
impl fmt::Display for ConversationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_uuid().hyphenated())
    }
}

impl AgentId {
    pub fn from_uuid(uuid: Uuid) -> Result<Self, IdError> {
        check(uuid).map(|u| Self(u.as_u128()))
    }
    pub fn parse(input: &str) -> Result<Self, IdError> {
        parse_hyphenated(input).map(|u| Self(u.as_u128()))
    }
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        Uuid::from_u128(self.0)
    }
}
impl fmt::Display for AgentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_uuid().hyphenated())
    }
}

impl ContactId {
    pub fn from_uuid(uuid: Uuid) -> Result<Self, IdError> {
        check(uuid).map(|u| Self(u.as_u128()))
    }
    pub fn parse(input: &str) -> Result<Self, IdError> {
        parse_hyphenated(input).map(|u| Self(u.as_u128()))
    }
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        Uuid::from_u128(self.0)
    }
}
impl fmt::Display for ContactId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_uuid().hyphenated())
    }
}

impl TagId {
    pub fn parse(input: &str) -> Result<Self, IdError> {
        parse_hyphenated(input).map(|u| Self(u.as_u128()))
    }
    pub fn from_uuid(uuid: Uuid) -> Result<Self, IdError> {
        check(uuid).map(|u| Self(u.as_u128()))
    }
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        Uuid::from_u128(self.0)
    }
}

impl TagProposalId {
    pub fn parse(input: &str) -> Result<Self, IdError> {
        parse_hyphenated(input).map(|u| Self(u.as_u128()))
    }
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        Uuid::from_u128(self.0)
    }
}

impl MessageId {
    pub fn from_uuid(uuid: Uuid) -> Result<Self, IdError> {
        check(uuid).map(|u| Self(u.as_u128()))
    }
    pub fn parse(input: &str) -> Result<Self, IdError> {
        parse_hyphenated(input).map(|u| Self(u.as_u128()))
    }
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        Uuid::from_u128(self.0)
    }
}
impl fmt::Display for MessageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_uuid().hyphenated())
    }
}

impl MailboxId {
    pub fn parse(input: &str) -> Result<Self, IdError> {
        parse_hyphenated(input).map(|u| Self(u.as_u128()))
    }
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        Uuid::from_u128(self.0)
    }
}
impl fmt::Display for MailboxId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_uuid().hyphenated())
    }
}
