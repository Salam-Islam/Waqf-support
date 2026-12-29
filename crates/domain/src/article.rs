//! Article du centre d'aide (P4-T1, SPEC F-KB-2 et F-KB-4). Un article est une page dans une langue : une copie de
//! travail, qui passe de brouillon à relecture, et des versions publiées, immuables et numérotées. Le public voit la
//! version désignée par `live`, jamais la copie de travail : corriger un article publié ne le retire pas.
//! Aucun filtre sur le fond : un article est écrit et relu par des personnes ; l'interdit « ni horaire ni avis
//! religieux » porte sur le bot et l'IA (SPEC F-AI-SAFETY, AI §3).

use std::fmt;

use crate::limits;
use crate::response::{check_chars, forbidden};
use crate::timestamp::Timestamp;

/// Aucune variante ne recopie le texte refusé : une erreur peut être journalisée.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ArticleError {
    #[error("geste impossible dans cet état")]
    State,
    #[error("numéro de version invalide")]
    Version,
    #[error("état stocké invalide")]
    Stored,
    #[error("titre invalide")]
    Title,
    #[error("texte vide")]
    EmptyBody,
    #[error("texte trop long")]
    TooLong,
    #[error("caractère de contrôle, de direction ou invisible")]
    ForbiddenChar,
    #[error("adresse de page invalide")]
    Slug,
    #[error("trop d'images dans l'article")]
    TooManyImages,
}

/// Numéro d'une version publiée d'un article : 1, puis +1 à chaque publication (colonne `integer`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ArticleVersion(i32);

impl ArticleVersion {
    pub fn new(number: i64) -> Result<Self, ArticleError> {
        i32::try_from(number).ok().filter(|n| *n >= 1).map(Self).ok_or(ArticleError::Version)
    }
    /// Le numéro qui suit la dernière version publiée ; 1 s'il n'y en a pas.
    pub fn after(latest: Option<Self>) -> Result<Self, ArticleError> {
        Self::new(latest.map_or(0, |v| i64::from(v.0)) + 1)
    }
    #[must_use]
    pub fn get(self) -> i32 {
        self.0
    }
}

/// Gestes de qui modifie (D13), en plus d'écrire (`ArticleState::revised`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditStep {
    Submit,
    SendBack,
}

/// Gestes de qui publie (D14), en plus de publier (`ArticleState::published`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishStep {
    Unpublish,
    Archive,
    Restore,
}

/// `live` : la version que voit le public. Un article publié en a toujours une, un article archivé jamais.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArticleState {
    Draft { live: Option<ArticleVersion> },
    Review { live: Option<ArticleVersion> },
    Published { live: ArticleVersion },
    Archived,
}

impl ArticleState {
    pub fn from_parts(status: &str, live: Option<ArticleVersion>) -> Result<Self, ArticleError> {
        match (status, live) {
            ("draft", live) => Ok(Self::Draft { live }),
            ("review", live) => Ok(Self::Review { live }),
            ("published", Some(live)) => Ok(Self::Published { live }),
            ("archived", None) => Ok(Self::Archived),
            _ => Err(ArticleError::Stored),
        }
    }

    #[must_use]
    pub fn status(self) -> &'static str {
        match self {
            Self::Draft { .. } => "draft",
            Self::Review { .. } => "review",
            Self::Published { .. } => "published",
            Self::Archived => "archived",
        }
    }

    #[must_use]
    pub fn live(self) -> Option<ArticleVersion> {
        match self {
            Self::Draft { live } | Self::Review { live } => live,
            Self::Published { live } => Some(live),
            Self::Archived => None,
        }
    }

    /// Le texte change : retour au brouillon, même pendant la relecture (on ne publie que ce qui a été relu).
    pub fn revised(self) -> Result<Self, ArticleError> {
        match self {
            Self::Archived => Err(ArticleError::State),
            _ => Ok(Self::Draft { live: self.live() }),
        }
    }

    pub fn edit_step(self, step: EditStep) -> Result<Self, ArticleError> {
        match (self, step) {
            (Self::Draft { live }, EditStep::Submit) => Ok(Self::Review { live }),
            (Self::Review { live }, EditStep::SendBack) => Ok(Self::Draft { live }),
            _ => Err(ArticleError::State),
        }
    }

    /// Publie la copie relue sous le numéro `version`, plus grand que celui de la version visible.
    pub fn published(self, version: ArticleVersion) -> Result<Self, ArticleError> {
        match self {
            Self::Review { live } if live.is_none_or(|live| live < version) => Ok(Self::Published { live: version }),
            Self::Review { .. } => Err(ArticleError::Version),
            _ => Err(ArticleError::State),
        }
    }

    /// Dépublier retire l'article au public et en fait un brouillon ; restaurer aussi : jamais de retour direct en ligne.
    pub fn publish_step(self, step: PublishStep) -> Result<Self, ArticleError> {
        match (self, step) {
            (Self::Archived, PublishStep::Restore) => Ok(Self::Draft { live: None }),
            (Self::Archived, _) | (_, PublishStep::Restore) => Err(ArticleError::State),
            (_, PublishStep::Archive) => Ok(Self::Archived),
            (_, PublishStep::Unpublish) if self.live().is_some() => Ok(Self::Draft { live: None }),
            (_, PublishStep::Unpublish) => Err(ArticleError::State),
        }
    }
}

/// Version de l'original qu'une traduction peut dire traduire : la dernière publiée, ou celle qu'elle citait déjà
/// (corriger une faute dans une traduction en retard ne la déclare pas à jour).
#[must_use]
pub fn may_cite(given: ArticleVersion, current: Option<ArticleVersion>, latest: Option<ArticleVersion>) -> bool {
    Some(given) == latest || Some(given) == current
}

/// Admis dans un article en plus des caractères d'une réponse : les liants (persan, émojis composés), les marques de
/// direction simples (arabe mêlé de latin), les sélecteurs de variante des émojis et la fin de verset (۝).
fn extra(c: char) -> bool {
    matches!(c, '\u{200C}'..='\u{200F}' | '\u{FE0E}' | '\u{FE0F}' | '\u{6DD}')
}

/// Un caractère qui peut s'afficher dans un article. Le rendu refait ce contrôle : `&#8238;` écrit en Markdown un signe
/// de direction forcée que le texte source ne contient pas.
#[must_use]
pub fn displayable(c: char) -> bool {
    extra(c) || !forbidden(c)
}

/// Règles de caractères de la bibliothèque de réponses, sauf `extra`, qui ne fait pas un texte à lui seul (`EmptyBody`).
fn check_text(text: &str) -> Result<(), ArticleError> {
    let kept: String = text.chars().filter(|c| !extra(*c)).collect();
    if kept.trim().is_empty() {
        return Err(ArticleError::EmptyBody);
    }
    check_chars(&kept).map_err(|_| ArticleError::ForbiddenChar)
}

/// Titre : espaces de bord retirés, 1 à `ARTICLE_TITLE_MAX_CHARS` caractères sur une ligne.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArticleTitle(String);

impl ArticleTitle {
    pub fn parse(input: &str) -> Result<Self, ArticleError> {
        let title = input.trim();
        let ok = title.chars().count() <= limits::ARTICLE_TITLE_MAX_CHARS
            && !title.contains(['\n', '\t'])
            && check_text(title).is_ok();
        if ok { Ok(Self(title.to_owned())) } else { Err(ArticleError::Title) }
    }
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Texte Markdown tel qu'écrit (`\r\n` devient `\n`). Il n'est pas sûr à afficher : `kb::article_html` en fait du HTML.
#[derive(Clone, PartialEq, Eq)]
pub struct ArticleBody(String);

/// La taille seulement : un brouillon ne part pas au journal.
impl fmt::Debug for ArticleBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ArticleBody({} octets)", self.0.len())
    }
}

impl ArticleBody {
    pub fn parse(input: &str) -> Result<Self, ArticleError> {
        let body = input.replace("\r\n", "\n");
        if body.len() > limits::ARTICLE_BODY_MAX_BYTES {
            return Err(ArticleError::TooLong);
        }
        check_text(&body)?;
        Ok(Self(body))
    }
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct ArticleText {
    pub title: ArticleTitle,
    pub body: ArticleBody,
}

impl fmt::Debug for ArticleText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ArticleText").finish_non_exhaustive()
    }
}

/// L'article est à relire (F-KB-3) : le public le lit et sa dernière relecture date de `due` ou d'avant
/// (`service_settings::Reminders::articles_due` ; `None` : aucun rappel).
#[must_use]
pub fn review_due(state: ArticleState, last_reviewed_at: Option<Timestamp>, due: Option<Timestamp>) -> bool {
    state.live().is_some() && last_reviewed_at.zip(due).is_some_and(|(seen, due)| seen <= due)
}

/// Morceau d'adresse d'un article ou d'une collection (`/{lang}/{collection}/{slug}`, F-HC-1) : minuscules ASCII,
/// chiffres et tirets simples. Ni accent ni arabe : une adresse se copie et se lit partout sans encodage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArticleSlug(String);

/// Adresse de la recherche publique (`/{langue}/search`, P4-T2b) : aucune collection ne la prend, sa page serait cachée.
pub const SEARCH_SLUG: &str = "search";

impl ArticleSlug {
    pub fn parse(input: &str) -> Result<Self, ArticleError> {
        let word = |w: &str| !w.is_empty() && w.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        let ok = input.len() <= limits::ARTICLE_SLUG_MAX_BYTES && input.split('-').all(word);
        if ok { Ok(Self(input.to_owned())) } else { Err(ArticleError::Slug) }
    }
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
