//! Contrat de sortie du modèle et ses vérifications V1 à V13 (AI §4, P6-T5) ; V14, le second avis, est un appel ([`crate::opinion`]). Pur : ni réseau, ni base, ni horloge.
//!
//! Le modèle rend un JSON strict ; ce module en fait une [`Outcome`] seulement si toutes les vérifications passent, sinon
//! un [`Blocked`] qui dit laquelle a échoué, sans contenu. Un brouillon accepté reste une proposition à l'agent.
//!
//! Limite de V3 : les citations existent dans les sources ; rien ne prouve que chaque phrase est soutenue.

use std::fmt;

use domain::ai_topics::Topics;
use domain::response::{AllowedLinks, ResponseError, ResponseText, TextKind};
use domain::richtext::{Inline, authored_line};
use domain::search::normalize;
use domain::source::SourceId;
use domain::{Locale, language, limits, script};
use serde_json::{Map, Value};

use crate::context::{SentSource, neutral};
use crate::guard;
use crate::profile::Profile;
use crate::redact::{Redacted, redact};

/// La vérification qui a échoué. Aucune variante ne porte de contenu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum Blocked {
    #[error("V1 : réponse mal formée ou trop longue")]
    Contract,
    #[error("V2 : aucune citation, ou source inconnue")]
    UnknownSource,
    #[error("V3 : citation absente de la source")]
    FakeQuote,
    #[error("V4 : adresse web non admise")]
    Link,
    #[error("V5 : heure absente des citations")]
    Time,
    #[error("V6 : avis religieux")]
    Religious,
    #[error("V7 : compte de mosquée")]
    MosqueAccount,
    #[error("V8 : mauvaise langue")]
    Language,
    #[error("V9 : donnée personnelle dans la réponse")]
    PersonalData,
    #[error("V10 : confiance trop basse")]
    LowConfidence,
    #[error("V11 : repère de masquage inconnu")]
    UnknownTag,
    #[error("V12 : action annoncée au nom de l'équipe")]
    Promise,
    #[error("V13 : sujet réservé par l'organisation")]
    Topic,
}

impl Blocked {
    /// Numéro de la vérification (AI §4) : V1 donne 1.
    #[must_use]
    pub fn number(self) -> u8 {
        match self {
            Self::Contract => 1,
            Self::UnknownSource => 2,
            Self::FakeQuote => 3,
            Self::Link => 4,
            Self::Time => 5,
            Self::Religious => 6,
            Self::MosqueAccount => 7,
            Self::Language => 8,
            Self::PersonalData => 9,
            Self::LowConfidence => 10,
            Self::UnknownTag => 11,
            Self::Promise => 12,
            Self::Topic => 13,
        }
    }
}

/// Pourquoi le modèle passe la main.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HandoffReason {
    NotCovered,
    Sensitive,
    Religious,
    Frustration,
    Unclear,
}

impl HandoffReason {
    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "not_covered" => Self::NotCovered,
            "sensitive" => Self::Sensitive,
            "religious" => Self::Religious,
            "frustration" => Self::Frustration,
            "unclear" => Self::Unclear,
            _ => return None,
        })
    }
}

/// Texte vérifié, valeurs du contact remises, et les sources citées, dans l'ordre et sans doublon. Du texte à montrer
/// échappé, jamais du HTML. `Debug` ne montre que des longueurs.
#[derive(Clone, PartialEq, Eq)]
pub struct Draft {
    text: String,
    /// Le même, valeurs du contact encore masquées : seul texte que le second avis reçoit.
    masked: Redacted,
    sources: Vec<SourceId>,
}

impl Draft {
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn masked(&self) -> &Redacted {
        &self.masked
    }

    #[must_use]
    pub fn sources(&self) -> &[SourceId] {
        &self.sources
    }
}

impl fmt::Debug for Draft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Draft")
            .field("chars", &self.text.chars().count())
            .field("sources", &self.sources.len())
            .finish()
    }
}

/// Ce que le modèle propose, une fois vérifié.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Answer(Draft),
    /// Question à poser au contact ; sans source.
    Clarify(Draft),
    Handoff(HandoffReason),
}

/// Ce que l'on avait demandé : la réponse se juge contre lui.
pub struct Asked<'a> {
    pub profile: &'a Profile,
    pub lang: Locale,
    pub question: &'a Redacted,
    pub sources: &'a [SentSource],
    pub allowed: &'a AllowedLinks,
    pub topics: &'a Topics,
}

struct Citation {
    source: String,
    quote: String,
}

enum Decision {
    Answer { text: String, citations: Vec<Citation> },
    Clarify(String),
    Handoff(HandoffReason),
}

struct Reply {
    decision: Decision,
    language: Locale,
    confidence: f64,
}

/// Langues que `domain::language::detect` reconnaît.
const DETECTED: [&str; 9] = ["fr", "en", "it", "es", "de", "nl", "pt", "tr", "ar"];

const FIELDS: [&str; 7] =
    ["decision", "language", "answer_markdown", "citations", "clarifying_question", "handoff_reason", "confidence"];

/// Texte d'au plus `max` caractères ; `null` vaut un texte vide.
fn text(map: &Map<String, Value>, field: &str, max: usize) -> Option<String> {
    match map.get(field)? {
        Value::Null => Some(String::new()),
        Value::String(text) if text.chars().count() <= max => Some(text.trim().to_owned()),
        _ => None,
    }
}

/// V1 : exactement les champs du contrat, bornés, et cohérents avec la décision. Tout texte autour du JSON (réflexion du
/// modèle, bloc de code) est refusé.
fn parse(reply: &str) -> Option<Reply> {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(reply) else { return None };
    if map.len() != FIELDS.len() || !FIELDS.iter().all(|field| map.contains_key(*field)) {
        return None;
    }
    let confidence = map.get("confidence")?.as_f64().filter(|c| (0.0..=1.0).contains(c))?;
    let language = Locale::parse(map.get("language")?.as_str()?).ok()?;
    let answer = text(&map, "answer_markdown", limits::AI_ANSWER_MAX_CHARS)?;
    let clarify = text(&map, "clarifying_question", limits::AI_CLARIFY_MAX_CHARS)?;
    let reason = match map.get("handoff_reason")? {
        Value::Null => None,
        value => Some(HandoffReason::parse(value.as_str()?)?),
    };
    let citations = map.get("citations")?.as_array()?;
    if citations.len() > limits::AI_CITATIONS_MAX {
        return None;
    }
    let citations = citations.iter().map(citation).collect::<Option<Vec<_>>>()?;
    let decision = match (map.get("decision")?.as_str()?, reason) {
        ("answer", None) if !answer.is_empty() && clarify.is_empty() => Decision::Answer { text: answer, citations },
        ("ask_clarification", None) if !clarify.is_empty() && answer.is_empty() => Decision::Clarify(clarify),
        // Un texte joint à un passage de main n'est jamais montré.
        ("handoff", Some(reason)) => Decision::Handoff(reason),
        _ => return None,
    };
    Some(Reply { decision, language, confidence })
}

fn citation(value: &Value) -> Option<Citation> {
    let map = value.as_object().filter(|map| map.len() == 2)?;
    let source = map.get("source_id")?.as_str()?.to_owned();
    Some(Citation { source, quote: text(map, "quote", limits::AI_QUOTE_MAX_CHARS)? })
}

/// Texte comparable d'une citation et d'une source : mêmes blancs, même casse, mêmes lettres arabes.
fn comparable(text: &str) -> String {
    normalize(&text.chars().map(neutral).collect::<String>()).trim().to_owned()
}

fn find<'a>(sources: &'a [SentSource], id: &str) -> Option<&'a SentSource> {
    sources.iter().find(|source| source.id.to_string().eq_ignore_ascii_case(id))
}

/// V2 et V3 : au moins une citation, chaque source fournie, chaque extrait présent mot pour mot. Rend les sources citées
/// et les heures que la réponse a le droit d'écrire : lues dans l'extrait **et** dans la source entière, car un extrait
/// coupé (`7:30` dans `17:30`) en ferait naître une autre.
fn cited(citations: &[Citation], sources: &[SentSource]) -> Result<(Vec<SourceId>, Vec<String>), Blocked> {
    if citations.is_empty() {
        return Err(Blocked::UnknownSource);
    }
    let (mut ids, mut times) = (Vec::new(), Vec::new());
    for citation in citations {
        let source = find(sources, &citation.source).ok_or(Blocked::UnknownSource)?;
        let (quote, whole) = (comparable(&citation.quote), comparable(&source.text));
        // Un extrait de quelques lettres se trouve partout : il ne prouve rien.
        let enough = limits::AI_QUOTE_MIN_CHARS.min(whole.chars().count()).max(1);
        if quote.chars().count() < enough || !whole.contains(&quote) {
            return Err(Blocked::FakeQuote);
        }
        let known = guard::times(&visible(&source.text));
        times.extend(guard::times(&visible(&citation.quote)).into_iter().filter(|time| known.contains(time)));
        if !ids.contains(&source.id) {
            ids.push(source.id);
        }
    }
    Ok((ids, times))
}

/// V4 à V9 et V11 à V13, sur le texte encore masqué ; rend le texte avec les valeurs du contact, et sans elles.
fn checked(asked: &Asked<'_>, language: Locale, text: &str, times: &[String]) -> Result<(String, Redacted), Blocked> {
    // V4 : les règles d'une réponse écrite par l'équipe (liens nommés vers la liste blanche seulement, aucun signe
    // invisible, ni adresse ni long numéro). Un repère d'adresse web remettrait celle du contact : refusé aussi.
    let parsed = ResponseText::parse_input(text, TextKind::Common, asked.allowed).map_err(|error| match error {
        ResponseError::EmailAddress | ResponseError::Number => Blocked::PersonalData,
        ResponseError::WebAddress | ResponseError::LinkNotAllowed | ResponseError::TooManyLinks => Blocked::Link,
        _ => Blocked::Contract,
    })?;
    if parsed.links().len() > limits::AI_DRAFT_LINKS_MAX || asked.question.brings_link(text) {
        return Err(Blocked::Link);
    }
    let draft = asked.question.restore(text).map_err(|_| Blocked::UnknownTag)?;
    // Les gardes lisent ce que l'agent verra, valeurs du contact comprises : du gras au milieu d'une heure ne la cache pas.
    if guard::times(&visible(&draft)).iter().any(|time| !times.contains(time)) {
        return Err(Blocked::Time);
    }
    let (text, shown) = (&visible(text), &visible(&draft));
    if guard::religious(text) || guard::religious(shown) {
        return Err(Blocked::Religious);
    }
    if guard::mosque_account(text) || guard::mosque_account(shown) {
        return Err(Blocked::MosqueAccount);
    }
    // Sans les repères : `[FEMME_1]` n'est pas un mot de la réponse.
    if guard::on_topic(&guard::words(shown), asked.topics) {
        return Err(Blocked::Topic);
    }
    if guard::promises(shown) {
        return Err(Blocked::Promise);
    }
    // Un texte court ne se détecte pas : son écriture, au moins, doit être celle de la langue (si on la connaît).
    let right_to_left = |c: char| ('\u{590}'..='\u{8FF}').contains(&c);
    let wrong_script = script::fits(&asked.lang, "") && !script::fits(&asked.lang, text)
        || asked.lang.is_rtl() && !text.contains(right_to_left);
    // Sur une ligne et sans `>` : la détection saute les citations et la signature d'un email.
    let one_line = text.replace(['\n', '>'], " ");
    let other = match language::detect("", &one_line, None) {
        Some(found) => found != asked.lang,
        // Un long texte dans une langue que la détection connaît est reconnu ; sinon il est dans une autre langue.
        None => {
            DETECTED.contains(&asked.lang.as_str())
                && text.chars().filter(|c| c.is_alphabetic()).count() >= limits::AI_LANGUAGE_SURE_LETTERS
        }
    };
    if language != asked.lang || other || wrong_script {
        return Err(Blocked::Language);
    }
    let personal = redact(asked.profile, text, &[]).map_err(|_| Blocked::Contract)?;
    if personal.holds_contact_details() {
        return Err(Blocked::PersonalData);
    }
    Ok((draft, personal))
}

/// Texte tel qu'il s'affiche : gras et libellés sans leurs marques, adresses des liens retirées.
pub(crate) fn visible(text: &str) -> String {
    let line = |line: &str| -> String {
        authored_line(line)
            .into_iter()
            .map(|part| match part {
                Inline::Text(s) | Inline::Bold(s) | Inline::Link(s) | Inline::Named { label: s, .. } => s,
            })
            .collect()
    };
    text.lines().map(line).collect::<Vec<_>>().join("\n")
}

/// Vérifie la réponse du modèle. Une seule vérification échouée bloque tout.
pub fn verify(reply: &str, asked: &Asked<'_>) -> Result<Outcome, Blocked> {
    let Reply { decision, language, confidence } = parse(reply).ok_or(Blocked::Contract)?;
    let sure = |outcome| {
        if confidence * 100.0 < f64::from(limits::AI_CONFIDENCE_MIN_PERCENT) {
            Err(Blocked::LowConfidence)
        } else {
            Ok(outcome)
        }
    };
    match decision {
        Decision::Handoff(reason) => Ok(Outcome::Handoff(reason)),
        Decision::Clarify(question) => {
            let (text, masked) = checked(asked, language, &question, &[])?;
            sure(Outcome::Clarify(Draft { text, masked, sources: Vec::new() }))
        }
        Decision::Answer { text, citations } => {
            let (sources, times) = cited(&citations, asked.sources)?;
            let (text, masked) = checked(asked, language, &text, &times)?;
            sure(Outcome::Answer(Draft { text, masked, sources }))
        }
    }
}
