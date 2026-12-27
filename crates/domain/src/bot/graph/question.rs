//! Question au visiteur (P5-T15b, F-BOT-14, BOT §17, ADR 0027) : le nom que l'équipe donne à la réponse, son type en liste
//! fermée, et la lecture de ce que le visiteur a saisi, avec les mêmes bornes pour la page et pour le serveur.

use std::collections::BTreeSet;
use std::fmt;

use super::BlockId;
use crate::bot::{BotError, one_line};
use crate::contact_form::{ContactMessage, ContactMessageError};
use crate::{EmailAddress, limits};

/// Nom de la réponse, vu de l'équipe seulement : une ligne, sans blanc au bord.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerName(String);

impl AnswerName {
    pub fn parse(input: &str) -> Result<Self, BotError> {
        one_line(input.trim(), limits::BOT_ANSWER_NAME_MAX_CHARS).map(Self)
    }
    /// Nom d'une question qui n'en avait pas (identifiant des formats 1 et 2) : unique, car le numéro du bloc l'est.
    pub fn numbered(id: BlockId) -> Self {
        Self(format!("Réponse {}", id.get()))
    }
    /// `name`, sinon « name 2 », « name 3 »… : le premier que `taken`, en minuscules, n'a pas ; raccourci s'il le faut.
    pub fn free(name: &str, taken: &BTreeSet<String>) -> Result<Self, BotError> {
        let base = Self::parse(name)?;
        let numbered = (1..=taken.len()).map(|n| {
            let end = format!(" {}", n + 1);
            let kept: String =
                base.0.chars().take(limits::BOT_ANSWER_NAME_MAX_CHARS.saturating_sub(end.len())).collect();
            format!("{}{end}", kept.trim_end())
        });
        // Avec le nom lui-même, un essai de plus que de noms pris : l'un d'eux au moins est libre.
        let free = std::iter::once(base.0.clone()).chain(numbered).find(|name| !taken.contains(&name.to_lowercase()));
        Self::parse(&free.unwrap_or_default())
    }
    /// Nom vide, pour les preuves Kani seulement (voir `Label::kani_blank`).
    #[cfg(kani)]
    pub(crate) fn kani_blank() -> Self {
        Self(String::new())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Ce que le visiteur saisit : liste fermée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerKind {
    ShortText,
    LongText,
    Number,
    Date,
    Email,
    /// Numéro d'un compte ou d'un appareil : des chiffres, zéros de tête compris.
    Identifier,
}

/// Pourquoi une saisie est refusée. Ne répète jamais ce qui a été saisi.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AnswerError {
    #[error("réponse vide")]
    Empty,
    #[error("réponse trop longue")]
    TooLong,
    #[error("réponse d'une autre forme que son type")]
    Malformed,
}

/// Réponse lue : du texte, jamais du balisage. Déclarée par le visiteur, donc masquée dans un journal.
#[derive(Clone, PartialEq, Eq)]
pub struct Answer(String);

impl Answer {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Answer(<masqué>)")
    }
}

impl AnswerKind {
    /// Octets d'une réponse lue, au plus.
    pub fn max_bytes(self) -> usize {
        match self {
            // Quatre octets par caractère en UTF-8, au plus.
            Self::ShortText => 4 * limits::BOT_SHORT_ANSWER_MAX_CHARS,
            Self::LongText => 4 * limits::BOT_LONG_ANSWER_MAX_CHARS,
            Self::Number | Self::Identifier => limits::BOT_DIGITS_ANSWER_MAX_CHARS,
            Self::Date => "AAAA-MM-JJ".len(),
            Self::Email => limits::EMAIL_MAX_BYTES,
        }
    }

    /// Lit une saisie : nettoyée comme le message du formulaire, puis vérifiée selon le type. Les chiffres d'un nombre
    /// ou d'un identifiant deviennent des chiffres ordinaires, quelle que soit leur écriture.
    pub fn read(self, input: &str) -> Result<Answer, AnswerError> {
        let clean = ContactMessage::parse(input).map_err(|e| match e {
            ContactMessageError::Empty => AnswerError::Empty,
            ContactMessageError::TooLong => AnswerError::TooLong,
        })?;
        // Une date ou un numéro copié d'un texte arabe porte souvent des marques de direction, que personne ne voit.
        let bare = clean.as_str().replace(['\u{200E}', '\u{200F}', '\u{61C}'], "");
        let text = match self {
            Self::ShortText | Self::LongText => clean.as_str(),
            Self::Number | Self::Identifier | Self::Date | Self::Email => bare.trim(),
        };
        if text.is_empty() {
            return Err(AnswerError::Empty);
        }
        let within = |max: usize| if text.chars().count() > max { Err(AnswerError::TooLong) } else { Ok(()) };
        let kept = match self {
            Self::LongText => {
                within(limits::BOT_LONG_ANSWER_MAX_CHARS)?;
                text.to_owned()
            }
            Self::ShortText => {
                within(limits::BOT_SHORT_ANSWER_MAX_CHARS)?;
                if text.contains(['\n', '\t']) {
                    return Err(AnswerError::Malformed);
                }
                text.to_owned()
            }
            Self::Number | Self::Identifier => {
                let digits = text.chars().map(digit).collect::<Option<String>>().ok_or(AnswerError::Malformed)?;
                within(limits::BOT_DIGITS_ANSWER_MAX_CHARS)?;
                digits
            }
            Self::Date if is_day(text) => text.to_owned(),
            Self::Date => return Err(AnswerError::Malformed),
            Self::Email => EmailAddress::parse(text).map_err(|_| AnswerError::Malformed)?.as_str().to_owned(),
        };
        Ok(Answer(kept))
    }
}

/// Un jour du calendrier écrit `AAAA-MM-JJ`, comme l'envoie un champ de date ; une date de naissance peut être ancienne.
fn is_day(text: &str) -> bool {
    let number = |from: usize, to: usize| text.get(from..to)?.parse::<u32>().ok();
    let (Some(year), Some(month), Some(day)) = (number(0, 4), number(5, 7), number(8, 10)) else { return false };
    let last = match month {
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => 0,
    };
    (1..=last).contains(&day) && format!("{year:04}-{month:02}-{day:02}") == text
}

/// Zéro de chaque écriture dont les dix chiffres se suivent dans Unicode : celles du plan de base, plus le peul (adlam)
/// et le rohingya. La page publique lit les mêmes.
pub const DIGIT_ZEROS: [char; 39] = [
    '0',
    '\u{660}',
    '\u{6F0}',
    '\u{7C0}',
    '\u{966}',
    '\u{9E6}',
    '\u{A66}',
    '\u{AE6}',
    '\u{B66}',
    '\u{BE6}',
    '\u{C66}',
    '\u{CE6}',
    '\u{D66}',
    '\u{DE6}',
    '\u{E50}',
    '\u{ED0}',
    '\u{F20}',
    '\u{1040}',
    '\u{1090}',
    '\u{17E0}',
    '\u{1810}',
    '\u{1946}',
    '\u{19D0}',
    '\u{1A80}',
    '\u{1A90}',
    '\u{1B50}',
    '\u{1BB0}',
    '\u{1C40}',
    '\u{1C50}',
    '\u{A620}',
    '\u{A8D0}',
    '\u{A900}',
    '\u{A9D0}',
    '\u{A9F0}',
    '\u{AA50}',
    '\u{ABF0}',
    '\u{FF10}',
    '\u{10D30}',
    '\u{1E950}',
];

/// Le chiffre ordinaire de même valeur ; `None` pour tout autre signe, fractions et exposants compris.
fn digit(c: char) -> Option<char> {
    DIGIT_ZEROS.iter().find_map(|zero| char::from_digit(u32::from(c).checked_sub(u32::from(*zero))?, 10))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Chaque écriture donne ses dix chiffres dans l'ordre, et rien juste avant ni juste après n'en est un.
    #[test]
    fn ac_p5_t15_every_script_digit() {
        for zero in DIGIT_ZEROS {
            let at = |offset: u32| char::from_u32(u32::from(zero) + offset).unwrap();
            for value in 0..10 {
                assert!(at(value).is_numeric(), "{zero:?} + {value}");
                assert_eq!(digit(at(value)), char::from_digit(value, 10), "{zero:?} + {value}");
            }
            for beside in [char::from_u32(u32::from(zero) - 1), char::from_u32(u32::from(zero) + 10)] {
                let beside = beside.unwrap();
                // Deux écritures se suivent parfois (thaï lü) : leur zéro est alors un chiffre à part entière.
                assert_eq!(digit(beside).is_some(), DIGIT_ZEROS.contains(&beside), "{beside:?}");
            }
        }
    }
}
