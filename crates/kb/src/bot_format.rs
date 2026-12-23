//! Fichier d'échange du bot (P5-T2, BOT §8) : le plan, ses textes courts et les réponses citées, en JSON canonique
//! numéroté par format. Lu en bloc ou refusé en bloc : taille bornée, format futur, clé inconnue ou en double, valeur
//! hors des règles du domaine. Une erreur ne répète aucune valeur du fichier (ni clé, ni texte, ni message de `serde`).
//! Le prochain identifiant n'est jamais lu du fichier : il suit le plus grand identifiant du plan.

use domain::bot::{BotError, Label, Line, Message, Outline, Texts, TopicId, TopicKind, TopicMark};
use domain::response::{AllowedLinks, ResponseError, ResponseText, ResponseTitle, TextKind};
use domain::{Locale, ResponseId, limits};
use serde::de::{MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

mod graph;
pub use graph::{GRAPH_FORMAT, GraphExchange, read_graph, write_graph};

/// Format écrit par cette version. Chaque format garde un fichier doré dans `crates/kb/tests/fixtures/`.
pub const FORMAT: u32 = 1;

/// Pourquoi un fichier est refusé. Ligne et colonne seulement : aucune valeur du fichier.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FormatError {
    #[error("fichier trop gros")]
    TooLarge,
    #[error("JSON mal formé (ligne {line}, colonne {column})")]
    Syntax { line: usize, column: usize },
    #[error("clé inconnue, en double, manquante ou de mauvais type (ligne {line}, colonne {column})")]
    Shape { line: usize, column: usize },
    #[error("format plus récent que cette version")]
    FutureFormat,
    #[error("format inconnu")]
    UnknownFormat,
    #[error("langue invalide ou en double")]
    Locale,
    #[error("identifiant de réponse invalide")]
    ResponseId,
    #[error("sorte de sujet et réponse incohérentes")]
    Kind,
    #[error("plan refusé : {0}")]
    Plan(BotError),
    #[error("réponse refusée : {0}")]
    Response(ResponseError),
    #[error("une réponse citée manque")]
    MissingResponse,
    #[error("une réponse n'est pas citée")]
    UncitedResponse,
    #[error("réponse en double")]
    DuplicateResponse,
    #[error("écriture impossible")]
    Write,
    /// Graphe refusé par `Graph::new` ; l'identifiant en cause reste dans la variante, jamais dans le message.
    #[error("graphe refusé")]
    Graph(domain::bot::graph::GraphError),
    #[error("conversion du format 1 refusée")]
    Convert(domain::bot::graph::ConvertError),
    #[error("étiquette invalide")]
    Tag,
    /// Format 2 : champ absent, ou présent alors qu'il n'est pas de cette sorte de bloc ou de parcours.
    #[error("champs incohérents avec la sorte du bloc ou du parcours")]
    Fields,
    /// Format 2 : identifiant trop grand pour qu'un suivant existe.
    #[error("identifiant hors limites")]
    Ids,
}

impl From<BotError> for FormatError {
    fn from(e: BotError) -> Self {
        Self::Plan(e)
    }
}

impl From<ResponseError> for FormatError {
    fn from(e: ResponseError) -> Self {
        Self::Response(e)
    }
}

/// Une réponse de la bibliothèque citée par le plan : titre, procédure officielle ou non, texte commun par langue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitedResponse {
    pub id: ResponseId,
    pub title: ResponseTitle,
    pub official: bool,
    pub texts: Vec<(Locale, ResponseText)>,
}

/// Un plan et exactement les réponses qu'il cite, chacune une fois, triées par identifiant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exchange {
    outline: Outline,
    responses: Vec<CitedResponse>,
}

impl Exchange {
    /// Les textes de chaque réponse sont triés par langue ; une langue en double, plus de `BOT_LANGUAGES_MAX` langues
    /// ou un texte d'email sont refusés, comme à la lecture : tout ce qui s'écrit se relit à l'identique.
    pub fn new(outline: Outline, responses: Vec<CitedResponse>) -> Result<Self, FormatError> {
        let cited: Vec<ResponseId> = outline
            .themes()
            .iter()
            .flat_map(domain::bot::Theme::topics)
            .filter_map(|t| match t.kind {
                TopicKind::Answer(id) => Some(id),
                TopicKind::Unanswered | TopicKind::Team => None,
            })
            .collect();
        let responses = sorted(&cited, responses)?;
        Ok(Self { outline, responses })
    }
    pub fn outline(&self) -> &Outline {
        &self.outline
    }
    pub fn responses(&self) -> &[CitedResponse] {
        &self.responses
    }

    /// Octets des textes que le visiteur reçoit dans cette langue (messages, boutons, réponses et leurs liens, une fois
    /// chacun) : la table d'écrans de cette langue ne peut pas être plus petite.
    pub fn text_bytes(&self, locale: &Locale) -> usize {
        let label = |t: &Texts<Label>| t.get(locale).map_or(0, |l| l.as_str().len());
        let message = |t: &Texts<Message>| t.get(locale).map_or(0, |m| m.as_str().len());
        let themes = self.outline.themes().iter().map(|theme| {
            let topics: usize = theme.topics().iter().map(|topic| label(&topic.label)).sum();
            label(&theme.label) + message(&theme.message) + topics
        });
        let texts = self.responses.iter().flat_map(|r| &r.texts).filter(|(l, _)| l == locale).map(|(_, text)| {
            let links: usize = text.links().iter().map(|link| link.host().len() + link.path().len()).sum();
            text.template().len() + links
        });
        message(self.outline.welcome()) + themes.sum::<usize>() + texts.sum::<usize>()
    }
}

/// Les réponses triées par identifiant, leurs textes triés par langue ; une langue en double, plus de
/// `BOT_LANGUAGES_MAX` langues, un texte d'email, une réponse en double, manquante ou non citée sont refusés.
fn sorted(cited: &[ResponseId], mut responses: Vec<CitedResponse>) -> Result<Vec<CitedResponse>, FormatError> {
    for r in &mut responses {
        r.texts.sort_by_key(|(l, _)| *l);
        if r.texts.len() > limits::BOT_LANGUAGES_MAX || r.texts.windows(2).any(|w| matches!(w, [a, b] if a.0 == b.0)) {
            return Err(FormatError::Locale);
        }
        if r.texts.iter().any(|(_, t)| t.kind() != TextKind::Common) {
            return Err(FormatError::Response(ResponseError::Malformed));
        }
    }
    responses.sort_by_key(|r| r.id);
    if responses.windows(2).any(|w| matches!(w, [a, b] if a.id == b.id)) {
        return Err(FormatError::DuplicateResponse);
    }
    if cited.iter().any(|id| !responses.iter().any(|r| r.id == *id)) {
        return Err(FormatError::MissingResponse);
    }
    if responses.iter().any(|r| !cited.contains(&r.id)) {
        return Err(FormatError::UncitedResponse);
    }
    Ok(responses)
}

/// Textes par langue, écrits comme un objet JSON. À la lecture, toutes les entrées sont gardées, doublons compris :
/// le domaine les refuse (un objet JSON ordinaire garderait la dernière sans rien dire).
struct Pairs(Vec<(String, String)>);

impl Serialize for Pairs {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

struct PairsVisitor;

impl<'de> Visitor<'de> for PairsVisitor {
    type Value = Pairs;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("un objet de textes par langue")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Pairs, A::Error> {
        let mut pairs = Vec::new();
        while let Some(entry) = map.next_entry::<String, String>()? {
            pairs.push(entry);
        }
        Ok(Pairs(pairs))
    }
}

impl<'de> Deserialize<'de> for Pairs {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(PairsVisitor)
    }
}

#[derive(Deserialize)]
struct Head {
    format: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    format: u32,
    welcome: Pairs,
    themes: Vec<ThemeFile>,
    responses: Vec<ResponseFile>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ThemeFile {
    id: u32,
    label: Pairs,
    message: Pairs,
    topics: Vec<TopicFile>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TopicFile {
    id: u32,
    label: Pairs,
    kind: KindFile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    response: Option<String>,
    mark: MarkFile,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum KindFile {
    Answer,
    Unanswered,
    Team,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum MarkFile {
    Ordinary,
    Sensitive,
    CatchAll,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResponseFile {
    id: String,
    title: String,
    official: bool,
    texts: Pairs,
}

fn json_error(e: &serde_json::Error) -> FormatError {
    let (line, column) = (e.line(), e.column());
    match e.classify() {
        serde_json::error::Category::Data => FormatError::Shape { line, column },
        _ => FormatError::Syntax { line, column },
    }
}

/// Écrit le plan seul (sans réponses), compact, pour le stockage des changements en attente (P5-T3a) ; refusé
/// au-delà de `BOT_FILE_MAX_BYTES` pour rester relisible par [`read_plan`].
pub fn write_plan(outline: &Outline) -> Result<Vec<u8>, FormatError> {
    let mut file = file(outline);
    file.responses.clear();
    bounded(serde_json::to_vec(&file).map_err(|_| FormatError::Write)?)
}

fn bounded(bytes: Vec<u8>) -> Result<Vec<u8>, FormatError> {
    if bytes.len() > limits::BOT_FILE_MAX_BYTES { Err(FormatError::TooLarge) } else { Ok(bytes) }
}

/// Relit un plan écrit par [`write_plan`] ; son prochain identifiant suit le plus grand du plan (un plancher).
pub fn read_plan(bytes: &[u8]) -> Result<Outline, FormatError> {
    let (outline, responses) = parse(bytes)?;
    if responses.is_empty() { Ok(outline) } else { Err(FormatError::UncitedResponse) }
}

/// Lit un fichier d'échange ; les liens des réponses sont relus avec la liste autorisée du jour. Le prochain
/// identifiant du plan rendu suit le plus grand du fichier : ce n'est qu'un plancher, l'import (P5-T3d) prend le plus
/// grand de cette valeur et du prochain identifiant gardé en base. Un fichier qui commence par une marque d'ordre des
/// octets (BOM) est refusé comme JSON mal formé.
pub fn read(bytes: &[u8], allowed: &AllowedLinks) -> Result<Exchange, FormatError> {
    let (outline, files) = parse(bytes)?;
    let responses = files.into_iter().map(|r| response(r, allowed)).collect::<Result<_, _>>()?;
    Exchange::new(outline, responses)
}

/// Une réponse du fichier, ses liens relus avec la liste du jour.
fn response(r: ResponseFile, allowed: &AllowedLinks) -> Result<CitedResponse, FormatError> {
    // Nombre de langues vérifié avant d'analyser les textes ; doublons et tri dans `sorted`.
    if r.texts.0.len() > limits::BOT_LANGUAGES_MAX {
        return Err(FormatError::Locale);
    }
    let mut texts = Vec::new();
    for (code, text) in r.texts.0 {
        texts.push((locale(&code)?, ResponseText::parse(&text, TextKind::Common, allowed)?));
    }
    let title = ResponseTitle::parse(&r.title)?;
    Ok(CitedResponse { id: response_id(&r.id)?, title, official: r.official, texts })
}

/// Les réponses du fichier, qui doivent être exactement celles que `ids` cite, chacune une fois.
fn cited(
    ids: Vec<ResponseId>,
    files: Vec<ResponseFile>,
    allowed: &AllowedLinks,
) -> Result<Vec<CitedResponse>, FormatError> {
    let responses = files.into_iter().map(|r| response(r, allowed)).collect::<Result<_, _>>()?;
    sorted(&ids, responses)
}

/// Une réponse citée et ses textes par code de langue, tels qu'écrits.
pub type RawResponse = (ResponseId, Vec<(String, String)>);

/// Le plan et le texte de chaque réponse par code de langue, tels qu'écrits, sans relire les liens : pour comparer deux
/// versions (retour arrière, P5-T3b4b), jamais pour servir ni mettre en ligne.
pub fn read_for_compare(bytes: &[u8]) -> Result<(Outline, Vec<RawResponse>), FormatError> {
    let (outline, files) = parse(bytes)?;
    let responses =
        files.into_iter().map(|r| Ok((response_id(&r.id)?, r.texts.0))).collect::<Result<_, FormatError>>()?;
    Ok((outline, responses))
}

/// Le plan et les réponses du fichier, encore à vérifier.
fn parse(bytes: &[u8]) -> Result<(Outline, Vec<ResponseFile>), FormatError> {
    if bytes.len() > limits::BOT_FILE_MAX_BYTES {
        return Err(FormatError::TooLarge);
    }
    let head: Head = serde_json::from_slice(bytes).map_err(|e| json_error(&e))?;
    if head.format > u64::from(FORMAT) {
        return Err(FormatError::FutureFormat);
    }
    if head.format != 1 {
        return Err(FormatError::UnknownFormat);
    }
    let file: File = serde_json::from_slice(bytes).map_err(|e| json_error(&e))?;
    let mut lines = vec![Line::Welcome { message: texts(file.welcome, Message::parse)? }];
    let mut last = 0;
    for theme in file.themes {
        last = last.max(theme.id);
        let label = texts(theme.label, Label::parse)?;
        let message = texts(theme.message, Message::parse)?;
        lines.push(Line::Theme { id: TopicId::new(theme.id)?, label, message });
        for topic in theme.topics {
            last = last.max(topic.id);
            let kind = match (topic.kind, topic.response) {
                (KindFile::Answer, Some(id)) => TopicKind::Answer(response_id(&id)?),
                (KindFile::Unanswered, None) => TopicKind::Unanswered,
                (KindFile::Team, None) => TopicKind::Team,
                _ => return Err(FormatError::Kind),
            };
            let mark = match topic.mark {
                MarkFile::Ordinary => TopicMark::Ordinary,
                MarkFile::Sensitive => TopicMark::Sensitive,
                MarkFile::CatchAll => TopicMark::CatchAll,
            };
            let label = texts(topic.label, Label::parse)?;
            lines.push(Line::Topic { id: TopicId::new(topic.id)?, label, kind, mark });
        }
    }
    let next_id = last.checked_add(1).ok_or(BotError::Id)?;
    Ok((Outline::from_lines(lines, next_id)?, file.responses))
}

/// Écrit le fichier canonique : clés dans un ordre fixe, langues et réponses triées, retrait de deux espaces. Refusé
/// au-delà de `BOT_FILE_MAX_BYTES`, la limite de [`read`] : ce qui est écrit, et gardé dans une version, se relit.
pub fn write(exchange: &Exchange) -> Result<Vec<u8>, FormatError> {
    let mut file = file(exchange.outline());
    file.responses = exchange.responses().iter().map(response_file).collect();
    let mut out = serde_json::to_vec_pretty(&file).map_err(|_| FormatError::Write)?;
    out.push(b'\n');
    bounded(out)
}

fn response_file(r: &CitedResponse) -> ResponseFile {
    ResponseFile {
        id: r.id.as_uuid().hyphenated().to_string(),
        title: r.title.as_str().to_owned(),
        official: r.official,
        texts: Pairs(r.texts.iter().map(|(l, t)| (l.as_str().to_owned(), t.authored())).collect()),
    }
}

/// Le plan dans la forme du fichier, sans réponses.
fn file(outline: &Outline) -> File {
    File {
        format: FORMAT,
        welcome: pairs(outline.welcome()),
        themes: outline
            .themes()
            .iter()
            .map(|theme| ThemeFile {
                id: theme.id.get(),
                label: pairs(&theme.label),
                message: pairs(&theme.message),
                topics: theme
                    .topics()
                    .iter()
                    .map(|t| {
                        let (kind, response) = match t.kind {
                            TopicKind::Answer(id) => (KindFile::Answer, Some(id.as_uuid().hyphenated().to_string())),
                            TopicKind::Unanswered => (KindFile::Unanswered, None),
                            TopicKind::Team => (KindFile::Team, None),
                        };
                        let mark = match t.mark {
                            TopicMark::Ordinary => MarkFile::Ordinary,
                            TopicMark::Sensitive => MarkFile::Sensitive,
                            TopicMark::CatchAll => MarkFile::CatchAll,
                        };
                        TopicFile { id: t.id.get(), label: pairs(&t.label), kind, response, mark }
                    })
                    .collect(),
            })
            .collect(),
        responses: Vec::new(),
    }
}

fn pairs<T: AsRef<str>>(texts: &Texts<T>) -> Pairs {
    Pairs(texts.entries().iter().map(|(l, t)| (l.as_str().to_owned(), t.as_ref().to_owned())).collect())
}

/// Une langue écrite telle que le fichier canonique l'écrit (`fr`, jamais `FR` ni `fr-FR`).
fn locale(code: &str) -> Result<Locale, FormatError> {
    Locale::parse(code).ok().filter(|l| l.as_str() == code).ok_or(FormatError::Locale)
}

fn response_id(text: &str) -> Result<ResponseId, FormatError> {
    ResponseId::parse(text)
        .ok()
        .filter(|id| id.as_uuid().hyphenated().to_string() == text)
        .ok_or(FormatError::ResponseId)
}

fn texts<T: AsRef<str>>(pairs: Pairs, parse: impl Fn(&str) -> Result<T, BotError>) -> Result<Texts<T>, FormatError> {
    let mut all = Vec::new();
    for (code, text) in pairs.0 {
        all.push((locale(&code)?, parse(&text)?));
    }
    Ok(Texts::new(all)?)
}

#[cfg(test)]
mod tests {
    use super::{FormatError, Pairs, bounded};
    use domain::limits::BOT_FILE_MAX_BYTES;

    #[test]
    fn ac_p5_t3_plan_written_within_file_limit() {
        assert_eq!(bounded(vec![b' '; BOT_FILE_MAX_BYTES]).map(|b| b.len()), Ok(BOT_FILE_MAX_BYTES));
        assert_eq!(bounded(vec![b' '; BOT_FILE_MAX_BYTES + 1]), Err(FormatError::TooLarge));
    }

    #[test]
    fn ac_p5_t2_texts_must_be_an_object() {
        let error = serde_json::from_str::<Pairs>("[]").err().map(|e| e.to_string());
        assert!(error.is_some_and(|e| e.contains("un objet de textes par langue")));
    }
}
