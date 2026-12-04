//! Numéro public d'une conversation : `<préfixe>-1234`. Le préfixe vient de la configuration de l'instance
//! (`WS` pour Waqf Support, ADR 0014) : le numéro ne stocke que le nombre, l'analyse et l'affichage reçoivent le préfixe.

use crate::limits;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ConversationNumberError {
    #[error("format de numéro invalide")]
    Format,
    #[error("numéro hors limites")]
    OutOfRange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ConversationPrefixError {
    #[error("le préfixe de conversation doit faire 1 à 5 lettres majuscules ASCII")]
    Invalid,
}

/// Préfixe des numéros de conversation : 1 à `limits::CONVERSATION_PREFIX_MAX_CHARS` lettres de `A` à `Z`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ConversationPrefix(String);

impl ConversationPrefix {
    pub fn parse(input: &str) -> Result<Self, ConversationPrefixError> {
        let length_ok = (1..=limits::CONVERSATION_PREFIX_MAX_CHARS).contains(&input.len());
        if length_ok && input.bytes().all(|b| b.is_ascii_uppercase()) {
            Ok(Self(input.to_owned()))
        } else {
            Err(ConversationPrefixError::Invalid)
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConversationNumber(u64);

impl ConversationNumber {
    /// De 1 à `limits::CONVERSATION_NUMBER_MAX` (colonne `bigint`).
    pub fn new(number: u64) -> Result<Self, ConversationNumberError> {
        if (1..=limits::CONVERSATION_NUMBER_MAX).contains(&number) {
            Ok(Self(number))
        } else {
            Err(ConversationNumberError::OutOfRange)
        }
    }

    /// Une seule écriture : le préfixe configuré, `-`, puis des chiffres ASCII, sans zéro en tête, sans signe ni espace.
    /// Un numéro portant un autre préfixe (autre instance, faute de frappe) est refusé.
    pub fn parse(input: &str, prefix: &ConversationPrefix) -> Result<Self, ConversationNumberError> {
        let digits = input
            .strip_prefix(prefix.as_str())
            .and_then(|rest| rest.strip_prefix('-'))
            .ok_or(ConversationNumberError::Format)?;
        let all_digits = !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit());
        if !all_digits || (digits.len() > 1 && digits.starts_with('0')) {
            return Err(ConversationNumberError::Format);
        }
        // Seul un dépassement de `u64` peut échouer ici : le texte est déjà fait de chiffres.
        let number = digits.parse::<u64>().map_err(|_| ConversationNumberError::OutOfRange)?;
        Self::new(number)
    }

    /// Forme affichée : `<préfixe>-<nombre>`. Pas d'`impl Display` : aucun affichage sans le préfixe de l'instance.
    #[must_use]
    pub fn to_text(&self, prefix: &ConversationPrefix) -> String {
        format!("{}-{}", prefix.as_str(), self.0)
    }

    #[must_use]
    pub fn get(&self) -> u64 {
        self.0
    }
}
