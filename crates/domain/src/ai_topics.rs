//! Sujets réservés par l'organisation (P6-T10, ADR 0014 §3) : l'IA n'y répond jamais, une personne s'en charge. Ils s'ajoutent
//! aux gardes de `ai::guard`, qui ne s'éteignent pas : cette liste ne peut qu'interdire davantage.

use crate::limits;
use crate::response::forbidden;
use crate::search::normalize;

/// Un sujet : son nom pour l'équipe, et les mots qui le font reconnaître.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Topic {
    name: String,
    words: Vec<String>,
}

impl Topic {
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn words(&self) -> &[String] {
        &self.words
    }

    /// La ligne telle qu'elle se tape et se garde.
    #[must_use]
    pub fn line(&self) -> String {
        format!("{} : {}", self.name, self.words.join(", "))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Topics(Vec<Topic>);

/// Ce qui ne va pas ; le nombre est celui de la ligne, à partir de 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TopicsError {
    #[error("trop de sujets")]
    TooMany,
    #[error("ligne {0} : trop longue, ou trop de mots")]
    TooLong(usize),
    /// Un mot d'une lettre écarterait presque toutes les demandes.
    #[error("ligne {0} : mot trop court ou absent")]
    TooShort(usize),
    /// `: don` : il manque le nom du sujet.
    #[error("ligne {0} : nom du sujet manquant")]
    NoName(usize),
    /// « Les », « the » : presque toutes les demandes le contiennent.
    #[error("ligne {0} : mot trop courant")]
    TooCommon(usize),
    #[error("ligne {0} : signe invisible")]
    Sign(usize),
}

impl TopicsError {
    /// La ligne en cause, s'il y en a une.
    #[must_use]
    pub fn line(self) -> Option<usize> {
        match self {
            Self::TooMany => None,
            Self::TooLong(line)
            | Self::TooShort(line)
            | Self::NoName(line)
            | Self::TooCommon(line)
            | Self::Sign(line) => Some(line),
        }
    }
}

impl Topics {
    /// Un sujet par ligne : `Dons : don, remboursement`, avec des virgules ou des points-virgules. Sans deux-points, la ligne est à la
    /// fois le nom et la liste. Les lignes vides et les mots répétés sont ignorés.
    pub fn parse(text: &str) -> Result<Self, TopicsError> {
        let mut topics = Vec::new();
        for (n, line) in text.lines().enumerate().filter(|(_, line)| !line.trim().is_empty()) {
            if topics.len() == limits::AI_TOPICS_MAX {
                return Err(TopicsError::TooMany);
            }
            topics.push(topic(line, n + 1)?);
        }
        Ok(Self(topics))
    }

    #[must_use]
    pub fn all(&self) -> &[Topic] {
        &self.0
    }

    /// Une entrée par ligne, que [`Topics::parse`] relit à l'identique.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        self.0.iter().map(Topic::line).collect()
    }
}

/// Mots qui, seuls, éteindraient l'IA, en forme normalisée.
const COMMON: &str = "les des une est pas pour par sur dans avec que qui mon mes ton nos vos votre notre mais sont son ses cette ces tout \
     fois bonjour merci the and for you your not can with this that have has are was from hello please thanks من في علي الي هل ما \
     هذا هذه انا لا مع عن السلام عليكم شكرا مرحبا";

fn topic(line: &str, n: usize) -> Result<Topic, TopicsError> {
    if line.chars().any(forbidden) {
        return Err(TopicsError::Sign(n));
    }
    let tidy = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let (name, list) = line.split_once(':').unwrap_or((line, line));
    let name = tidy(name);
    let mut words: Vec<String> = Vec::new();
    for word in list.split([',', '،', ';', '؛']).map(tidy).filter(|word| !word.is_empty()) {
        let bare = normalize(&word);
        if bare.chars().filter(|c| c.is_alphanumeric()).count() < limits::AI_TOPIC_WORD_MIN_LETTERS {
            return Err(TopicsError::TooShort(n));
        }
        if COMMON.split_whitespace().any(|one| one == bare) {
            return Err(TopicsError::TooCommon(n));
        }
        if !words.iter().any(|known| normalize(known) == bare) {
            words.push(word);
        }
    }
    let length = |text: &String, max: usize| text.chars().count() > max;
    if length(&name, limits::AI_TOPIC_NAME_MAX_CHARS)
        || words.len() > limits::AI_TOPIC_WORDS_MAX
        || words.iter().any(|word| length(word, limits::AI_TOPIC_WORD_MAX_CHARS))
    {
        return Err(TopicsError::TooLong(n));
    }
    if name.is_empty() {
        return Err(TopicsError::NoName(n));
    }
    if words.is_empty() {
        return Err(TopicsError::TooShort(n));
    }
    Ok(Topic { name, words })
}
