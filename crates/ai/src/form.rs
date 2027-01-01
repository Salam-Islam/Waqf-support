//! Fiche à choix fermés (ADR 0026, P6-T9c) : la seule chose tirée d'un message qui peut partir vers un modèle externe. Le
//! modèle local la remplit, ce module la relit : une valeur hors liste, un champ en trop, et rien ne part. Branchée par [`crate::outside`].
//!
//! Aucun champ ne garde un texte du modèle : chaque valeur est **recopiée de notre liste** ([`Choices`]) ou d'une énumération,
//! version comprise : écrite librement, elle pourrait porter une date de naissance. Un nom oublié par le masquage n'a pas de place où passer.

use std::collections::BTreeSet;

use domain::limits;
use serde_json::{Map, Value};

/// Pourquoi rien ne part. Sans contenu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FormError {
    #[error("liste de choix vide, trop longue ou mal formée")]
    Choices,
    #[error("fiche illisible, champ manquant ou en trop")]
    Malformed,
    #[error("valeur hors liste")]
    NotListed,
    /// Le sujet n'est pas dans nos listes : modèle local ou agent.
    #[error("sujet « autre »")]
    OtherTopic,
}

/// Codes tenus par l'équipe (catalogue publié), jamais tirés d'une demande : une lettre ASCII minuscule, puis lettres,
/// chiffres et tirets. Versions : celles que l'équipe a publiées (`6.12`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choices {
    topics: Vec<String>,
    products: Vec<String>,
    steps: Vec<String>,
    versions: Vec<String>,
}

impl Choices {
    /// Au moins un sujet ; `other` y est refusé, il a son propre sens.
    pub fn new(topics: &[&str], products: &[&str], steps: &[&str], versions: &[&str]) -> Result<Self, FormError> {
        if topics.is_empty() || topics.contains(&OTHER) {
            return Err(FormError::Choices);
        }
        let code = |text: &str| {
            text.starts_with(|c: char| c.is_ascii_lowercase())
                && text.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        };
        let version = |text: &str| text.bytes().all(|b| b.is_ascii_digit() || b == b'.');
        Ok(Self {
            topics: listed(topics, code)?,
            products: listed(products, code)?,
            steps: listed(steps, code)?,
            versions: listed(versions, version)?,
        })
    }
}

const OTHER: &str = "other";

fn listed(list: &[&str], good: impl Fn(&str) -> bool) -> Result<Vec<String>, FormError> {
    let short = |text: &str| (1..=limits::AI_FORM_CODE_MAX_BYTES).contains(&text.len());
    if list.len() > limits::AI_FORM_CHOICES_MAX || !list.iter().all(|text| short(text) && good(text)) {
        return Err(FormError::Choices);
    }
    Ok(list.iter().map(|text| (*text).to_owned()).collect())
}

/// Langue de la réponse. Une liste, pas [`domain::Locale`], qui accepte trois lettres quelconques.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    French,
    Arabic,
    English,
}

impl Language {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::French => "fr",
            Self::Arabic => "ar",
            Self::English => "en",
        }
    }
}

/// Fiche relue. Se construit seulement par [`Form::parse`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Form {
    topic: String,
    product: Option<String>,
    language: Language,
    version: Option<String>,
    /// Étapes déjà essayées, chacune une fois.
    tried: Vec<String>,
}

const FIELDS: [&str; 5] = ["topic", "product", "language", "version", "tried"];

/// La valeur de **notre** liste égale à celle du modèle.
fn pick(list: &[String], value: &Value) -> Result<String, FormError> {
    let text = value.as_str().ok_or(FormError::Malformed)?;
    list.iter().find(|one| *one == text).cloned().ok_or(FormError::NotListed)
}

fn optional(list: &[String], value: &Value) -> Result<Option<String>, FormError> {
    if value.is_null() { Ok(None) } else { pick(list, value).map(Some) }
}

fn field<'a>(map: &'a Map<String, Value>, name: &str) -> Result<&'a Value, FormError> {
    map.get(name).ok_or(FormError::Malformed)
}

impl Form {
    /// Relit la fiche rendue par le modèle local : JSON strict, exactement ces champs, chaque valeur dans sa liste.
    pub fn parse(reply: &str, choices: &Choices) -> Result<Self, FormError> {
        let Ok(Value::Object(map)) = serde_json::from_str::<Value>(reply) else { return Err(FormError::Malformed) };
        if map.len() != FIELDS.len() {
            return Err(FormError::Malformed);
        }
        let topic = field(&map, "topic")?;
        if topic.as_str() == Some(OTHER) {
            return Err(FormError::OtherTopic);
        }
        let language = match field(&map, "language")?.as_str() {
            Some("fr") => Language::French,
            Some("ar") => Language::Arabic,
            Some("en") => Language::English,
            Some(_) => return Err(FormError::NotListed),
            None => return Err(FormError::Malformed),
        };
        let tried = field(&map, "tried")?.as_array().ok_or(FormError::Malformed)?;
        if tried.len() > limits::AI_FORM_CHOICES_MAX {
            return Err(FormError::Malformed);
        }
        let tried = tried.iter().map(|value| pick(&choices.steps, value)).collect::<Result<BTreeSet<_>, _>>()?;
        Ok(Self {
            topic: pick(&choices.topics, topic)?,
            product: optional(&choices.products, field(&map, "product")?)?,
            language,
            version: optional(&choices.versions, field(&map, "version")?)?,
            tried: tried.into_iter().collect(),
        })
    }

    pub(crate) fn language(&self) -> Language {
        self.language
    }

    /// Le texte exact qui part, et rien d'autre du message : une ligne par champ rempli.
    #[must_use]
    pub fn text(&self) -> String {
        let mut lines = vec![format!("sujet: {}", self.topic), format!("langue: {}", self.language.code())];
        lines.extend(self.product.iter().map(|product| format!("produit: {product}")));
        lines.extend(self.version.iter().map(|version| format!("version: {version}")));
        if !self.tried.is_empty() {
            lines.push(format!("essais: {}", self.tried.join(", ")));
        }
        lines.join("\n")
    }
}
