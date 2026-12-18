//! Bot à boutons (P5-T1a, BOT §1, §3 et §4) : le plan indenté et ses règles « bien formé ». Un plan qui ne les tient
//! pas ne peut pas être construit, quel que soit le chemin (écran, requête forgée, import).
//!
//! Le plan est une liste de lignes : l'accueil d'abord, puis chaque thème suivi de ses sujets. La profondeur d'une ligne
//! se déduit de sa sorte (accueil 0, thème 1, sujet 2) : un troisième niveau, un cycle ou un sujet sans thème ne
//! peuvent pas s'écrire. Les textes du bot (boutons, messages) suivent les règles de caractères et de coordonnées des
//! réponses de la bibliothèque ; le texte d'une réponse vit dans la bibliothèque, le plan n'en garde que l'identifiant.
//! Les textes sont enregistrés en forme normalisée NFC et leurs longueurs se comptent sur cette forme. Les réponses
//! de la bibliothèque gardent pour l'instant leurs propres comptes (texte brut) : les changer rendrait illisibles des
//! réponses déjà enregistrées.

use crate::bot_flow::{Node, NodeKind};
use crate::limits;
use crate::response::{ResponseError, check_chars, check_contact_details};
use crate::{Locale, ResponseId, script};
use unicode_normalization::UnicodeNormalization;

mod diff;
mod edit;
pub mod graph;
pub mod graph_ready;
mod ready;
pub use diff::{Change, TextAt, diff};
pub use edit::{Draft, Edit, MessageAt};
pub use ready::{Code, Finding, Level, Place, Ready, ResponseUse, check, ready};

/// Pourquoi un texte ou un plan est refusé. Aucune variante ne recopie un texte du bot : une erreur peut être journalisée.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BotError {
    #[error("texte refusé : {0}")]
    Text(ResponseError),
    #[error("retour à la ligne ou tabulation dans le texte d'un bouton")]
    NotOneLine,
    #[error("langue en double ou trop de langues")]
    Languages,
    #[error("identifiant de sujet invalide")]
    Id,
    #[error("identifiant de sujet en double")]
    DuplicateId,
    #[error("le plan doit commencer par l'accueil, et lui seul")]
    Welcome,
    #[error("sujet hors d'un thème")]
    Orphan,
    #[error("trop de thèmes")]
    TooManyThemes,
    #[error("trop de sujets dans un thème")]
    TooManyTopics,
    #[error("écriture non admise pour la langue du texte")]
    Script,
    #[error("sujet ou thème introuvable, ou d'une autre sorte")]
    Unknown,
    #[error("thème encore garni de sujets")]
    NotEmpty,
    #[error("déjà en première ou en dernière place")]
    Edge,
    #[error("le sujet est déjà dans ce thème")]
    AlreadyThere,
    #[error("identifiants ou révisions épuisés")]
    Exhausted,
}

/// Longueur d'un texte du bot (BOT §4) : points de code après normalisation NFC, seule mesure que le navigateur
/// calcule à l'identique (`[...texte.normalize("NFC")].length`), à version d'Unicode égale (fichier d'exemples commun).
pub fn length(text: &str) -> usize {
    text.nfc().count()
}

impl From<ResponseError> for BotError {
    fn from(error: ResponseError) -> Self {
        Self::Text(error)
    }
}

/// Texte saisi : `\r\n` devient `\n`, puis forme normalisée NFC ; vide, trop long, caractère interdit ou
/// coordonnées refusés. Les signes diacritiques se comptent sur la forme NFD (lettre et signes séparés, quelle que
/// soit la saisie) ; les coordonnées se cherchent aussi sur la forme NFKC (formes compatibles repliées : pleine chasse,
/// lettres cerclées, chiffres stylisés), où le point médian et le point arabe valent un point.
fn parse_text(input: &str, max_chars: usize) -> Result<String, BotError> {
    let text: String = input.replace("\r\n", "\n").nfc().collect();
    if text.trim().is_empty() {
        return Err(ResponseError::Empty.into());
    }
    if length(&text) > max_chars {
        return Err(ResponseError::TooLong.into());
    }
    check_chars(&text.nfd().collect::<String>())?;
    check_contact_details(&text)?;
    let folded: String = text.nfkc().map(|c| if matches!(c, '\u{B7}' | '\u{6D4}') { '.' } else { c }).collect();
    check_contact_details(&folded)?;
    Ok(text)
}

/// Texte d'un bouton (thème ou sujet), sur une ligne.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label(String);

impl Label {
    /// Libellé vide, pour les preuves Kani seulement : `parse` (normalisation Unicode) est hors de portée du vérificateur
    /// et les preuves du graphe ne lisent pas les textes.
    #[cfg(kani)]
    pub(crate) fn kani_blank() -> Self {
        Self(String::new())
    }
    pub fn parse(input: &str) -> Result<Self, BotError> {
        if input.contains(['\n', '\r', '\t']) {
            return Err(BotError::NotOneLine);
        }
        parse_text(input, limits::BOT_LABEL_MAX_CHARS).map(Self)
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Message de l'accueil ou d'un thème.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message(String);

impl Message {
    pub fn parse(input: &str) -> Result<Self, BotError> {
        parse_text(input, limits::BOT_MESSAGE_MAX_CHARS).map(Self)
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for Label {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for Message {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Un texte du bot dans chaque langue écrite, une fois par langue, rangé par langue, dans une écriture admise pour
/// sa langue. Une langue manquante n'empêche pas d'enregistrer : la vérification « prêt » (P5-T1b) la signale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Texts<T>(Vec<(Locale, T)>);

impl<T: AsRef<str> + Clone> Texts<T> {
    /// Les mêmes textes, celui de `locale` remplacé ou ajouté ; mêmes contrôles que [`Texts::new`].
    pub fn with(&self, locale: Locale, text: T) -> Result<Self, BotError> {
        let mut entries: Vec<(Locale, T)> = self.0.iter().filter(|(l, _)| *l != locale).cloned().collect();
        entries.push((locale, text));
        Self::new(entries)
    }
}

impl<T: AsRef<str>> Texts<T> {
    pub fn new(mut entries: Vec<(Locale, T)>) -> Result<Self, BotError> {
        entries.sort_by_key(|(locale, _)| *locale);
        let distinct = entries.windows(2).all(|pair| matches!(pair, [(a, _), (b, _)] if a != b));
        if entries.len() > limits::BOT_LANGUAGES_MAX || !distinct {
            return Err(BotError::Languages);
        }
        if !entries.iter().all(|(locale, text)| script::fits(locale, text.as_ref())) {
            return Err(BotError::Script);
        }
        Ok(Self(entries))
    }
    pub fn get(&self, locale: &Locale) -> Option<&T> {
        self.0.iter().find(|(l, _)| l == locale).map(|(_, text)| text)
    }
    pub fn entries(&self) -> &[(Locale, T)] {
        &self.0
    }
}

/// Identifiant d'un thème ou d'un sujet : numéro attribué une fois, jamais réutilisé, déplacement compris (zéro exclu).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TopicId(u32);

impl TopicId {
    pub fn new(n: u32) -> Result<Self, BotError> {
        if n == 0 { Err(BotError::Id) } else { Ok(Self(n)) }
    }
    pub fn get(self) -> u32 {
        self.0
    }
}

/// Ce qui suit le clic sur un sujet (BOT §3). L'identifiant numérique de l'équipe viendra avec le formulaire (P5-T4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TopicKind {
    /// Une réponse de la bibliothèque.
    Answer(ResponseId),
    /// Une réponse pas encore choisie : le plan s'enregistre, mais il n'est pas « prêt ».
    Unanswered,
    /// Le formulaire de contact.
    Team,
}

/// Marque d'un sujet (BOT §3 et §4) : « demande délicate » (F-SENSITIVE-3 : il ne mène qu'à l'équipe ou à une
/// procédure officielle) ou « pour tout le reste » (conseillé en dernier).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopicMark {
    Ordinary,
    Sensitive,
    CatchAll,
}

/// Motif d'un arrêt du bot (BOT §7), en liste fermée : jamais de texte libre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// Doute sérieux, compte peut-être volé.
    AccountAtRisk,
    /// Une réponse en ligne est fausse.
    WrongAnswer,
    /// Le bot ne fonctionne plus comme prévu.
    Broken,
    Other,
}

impl StopReason {
    /// Code stocké et écrit à l'audit.
    pub fn code(self) -> &'static str {
        match self {
            Self::AccountAtRisk => "account_at_risk",
            Self::WrongAnswer => "wrong_answer",
            Self::Broken => "broken",
            Self::Other => "other",
        }
    }

    pub fn parse(code: &str) -> Option<Self> {
        [Self::AccountAtRisk, Self::WrongAnswer, Self::Broken, Self::Other].into_iter().find(|r| r.code() == code)
    }
}

/// Une ligne du plan, telle qu'un import ou une requête la décrit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    Welcome { message: Texts<Message> },
    Theme { id: TopicId, label: Texts<Label>, message: Texts<Message> },
    Topic { id: TopicId, label: Texts<Label>, kind: TopicKind, mark: TopicMark },
}

/// Un sujet d'un thème.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Topic {
    pub id: TopicId,
    pub label: Texts<Label>,
    pub kind: TopicKind,
    pub mark: TopicMark,
}

/// Un thème et ses sujets, dans l'ordre des boutons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    pub id: TopicId,
    pub label: Texts<Label>,
    pub message: Texts<Message>,
    topics: Vec<Topic>,
}

impl Theme {
    pub fn topics(&self) -> &[Topic] {
        &self.topics
    }
}

/// Plan bien formé : champs privés, construit seulement par [`Outline::from_lines`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outline {
    welcome: Texts<Message>,
    themes: Vec<Theme>,
    next_id: u32,
}

impl Outline {
    /// Lit un plan. `next_id` est le prochain identifiant à attribuer : tous ceux du plan lui sont inférieurs, et un
    /// identifiant retiré n'est donc jamais rendu.
    pub fn from_lines(lines: Vec<Line>, next_id: u32) -> Result<Self, BotError> {
        let mut lines = lines.into_iter();
        let Some(Line::Welcome { message: welcome }) = lines.next() else {
            return Err(BotError::Welcome);
        };
        let mut themes: Vec<Theme> = Vec::new();
        let mut ids = Vec::new();
        for line in lines {
            let id = match line {
                Line::Welcome { .. } => return Err(BotError::Welcome),
                Line::Theme { id, label, message } => {
                    if themes.len() == limits::BOT_THEMES_MAX {
                        return Err(BotError::TooManyThemes);
                    }
                    themes.push(Theme { id, label, message, topics: Vec::new() });
                    id
                }
                Line::Topic { id, label, kind, mark } => {
                    let theme = themes.last_mut().ok_or(BotError::Orphan)?;
                    if theme.topics.len() == limits::BOT_TOPICS_PER_THEME_MAX {
                        return Err(BotError::TooManyTopics);
                    }
                    theme.topics.push(Topic { id, label, kind, mark });
                    id
                }
            };
            if id.get() >= next_id {
                return Err(BotError::Id);
            }
            if ids.contains(&id) {
                return Err(BotError::DuplicateId);
            }
            ids.push(id);
        }
        Ok(Self { welcome, themes, next_id })
    }

    /// Les lignes du plan, dans l'ordre : l'accueil, puis chaque thème suivi de ses sujets.
    pub fn lines(&self) -> Vec<Line> {
        let mut lines = vec![Line::Welcome { message: self.welcome.clone() }];
        for theme in &self.themes {
            lines.push(Line::Theme { id: theme.id, label: theme.label.clone(), message: theme.message.clone() });
            lines.extend(theme.topics.iter().map(|t| Line::Topic {
                id: t.id,
                label: t.label.clone(),
                kind: t.kind.clone(),
                mark: t.mark,
            }));
        }
        lines
    }

    /// Forme du plan sans texte, pour le moteur du parcours (`bot_flow`) : thèmes et sujets dans l'ordre du plan.
    pub fn nodes(&self) -> Vec<Node> {
        let mut nodes = Vec::new();
        for theme in &self.themes {
            nodes.push(Node { id: theme.id, kind: NodeKind::Theme });
            nodes.extend(theme.topics.iter().map(|t| {
                let kind = match t.kind {
                    TopicKind::Answer(_) => NodeKind::Answer,
                    TopicKind::Unanswered => NodeKind::Unanswered,
                    TopicKind::Team => NodeKind::Team,
                };
                Node { id: t.id, kind }
            }));
        }
        nodes
    }

    pub fn welcome(&self) -> &Texts<Message> {
        &self.welcome
    }
    pub fn themes(&self) -> &[Theme] {
        &self.themes
    }
    pub fn next_id(&self) -> u32 {
        self.next_id
    }
}
