//! Fichier des articles repris d'un ancien outil (P4-T3a, MIGRATION §2), écrit hors de ce dépôt : collections, articles et
//! leurs langues, en JSON. L'enveloppe est lue en bloc, puis chaque objet à part : un article abîmé est nommé et les autres
//! passent. Aucune erreur ne répète une valeur du fichier, sauf un identifiant (`ImportKey`).
//!
//! Dans un texte, `![texte](images/<nom>)` cite une image du dossier et `[texte](article:<clé>)` un autre article du
//! fichier ; `local_links` les trouve, `rewrite` y met leurs adresses d'ici.

use std::ops::Range;

use domain::article::{ArticleBody, ArticleError, ArticleSlug, ArticleText, ArticleTitle};
use domain::import_key::ImportKey;
use domain::old_path::OldPath;
use domain::response::ResponseError;
use domain::{Locale, limits};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use serde::Deserialize;
use serde_json::Value;

use crate::article_html::too_deep;

pub const FORMAT: u32 = 1;
const IMAGE: &str = "images/";
const ARTICLE: &str = "article:";

/// Le fichier entier est refusé.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FileError {
    #[error("fichier trop gros")]
    TooLarge,
    #[error("JSON mal formé, ou clé inconnue, manquante ou de mauvais type (ligne {line}, colonne {column})")]
    Json { line: usize, column: usize },
    #[error("format inconnu")]
    Format,
    #[error("trop de collections ou d'articles")]
    TooMany,
}

/// Pourquoi un objet, ou une langue d'un article, est refusé.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Fault {
    #[error("clé inconnue, manquante ou de mauvais type")]
    Shape,
    #[error("identifiant invalide")]
    Key,
    #[error("déjà présent plus haut dans le fichier")]
    Twice,
    #[error("adresse de collection invalide")]
    Collection,
    #[error("langue invalide, en double ou trop de langues")]
    Language,
    #[error("texte manquant dans la langue d'origine")]
    Origin,
    #[error("{0}")]
    Text(ArticleError),
    #[error("lien vers une image du dossier ou un article mal écrit")]
    Link,
    #[error("ancienne adresse invalide, en double ou de trop")]
    OldPath,
    /// Texte d'une réponse type (P4-T3c).
    #[error("langue {0} : {1}")]
    Response(Locale, ResponseError),
}

/// Un objet refusé : sa place dans sa liste (à partir de 1) et son identifiant, s'il se lit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub place: usize,
    pub key: Option<ImportKey>,
    pub fault: Fault,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpFile {
    pub collections: Vec<Result<Collection, Refused>>,
    pub articles: Vec<Result<Article, Refused>>,
}

/// Une collection, reconnue par son adresse, qui est fixe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collection {
    pub slug: ArticleSlug,
    pub titles: Vec<(Locale, ArticleTitle)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Article {
    pub key: ImportKey,
    pub collection: ArticleSlug,
    /// La langue d'origine d'abord. Jamais vide ; chaque langue une fois.
    pub texts: Vec<Text>,
}

/// Une langue d'un article ; un texte refusé n'arrête pas les autres langues.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    pub locale: Locale,
    pub content: Result<(ArticleSlug, ArticleText), Fault>,
    /// Ses adresses dans l'ancien outil (P4-T3b), chacune une fois ; aucune si `content` est refusé.
    pub old_paths: Vec<OldPath>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    format: u32,
    collections: Vec<Value>,
    articles: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCollection {
    slug: String,
    titles: Vec<RawTitle>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTitle {
    lang: String,
    title: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawArticle {
    id: String,
    collection: String,
    origin: String,
    texts: Vec<RawText>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawText {
    lang: String,
    slug: String,
    title: String,
    body: String,
    #[serde(default)]
    old_paths: Vec<String>,
}

pub fn read(json: &[u8]) -> Result<HelpFile, FileError> {
    if json.len() > limits::HELP_IMPORT_MAX_BYTES {
        return Err(FileError::TooLarge);
    }
    let raw: RawFile =
        serde_json::from_slice(json).map_err(|e| FileError::Json { line: e.line(), column: e.column() })?;
    if raw.format != FORMAT {
        return Err(FileError::Format);
    }
    if raw.collections.len() > limits::KB_COLLECTIONS_MAX || raw.articles.len() > limits::ARTICLES_MAX {
        return Err(FileError::TooMany);
    }
    Ok(HelpFile {
        collections: each(raw.collections, "slug", collection, |c| c.slug.as_str().to_owned()),
        articles: each(raw.articles, "id", article, |a| a.key.as_str().to_owned()),
    })
}

/// Lit chaque objet à part ; le second du même nom est refusé.
pub(crate) fn each<T>(
    values: Vec<Value>,
    name: &str,
    parse: impl Fn(Value) -> Result<T, Fault>,
    key: fn(&T) -> String,
) -> Vec<Result<T, Refused>> {
    let mut seen = std::collections::HashSet::new();
    let one = |(at, value): (usize, Value)| {
        let named = value.get(name).and_then(Value::as_str).and_then(|key| ImportKey::parse(key).ok());
        let read = parse(value).and_then(|read| if seen.insert(key(&read)) { Ok(read) } else { Err(Fault::Twice) });
        read.map_err(|fault| Refused { place: at + 1, key: named, fault })
    };
    values.into_iter().enumerate().map(one).collect()
}

/// Une langue nouvelle dans `seen`, dans la limite d'un article.
pub(crate) fn language(code: &str, seen: &mut Vec<Locale>) -> Result<Locale, Fault> {
    let locale = Locale::parse(code).map_err(|_| Fault::Language)?;
    if seen.contains(&locale) || seen.len() == limits::ARTICLE_LANGUAGES_MAX {
        return Err(Fault::Language);
    }
    seen.push(locale);
    Ok(locale)
}

fn collection(value: Value) -> Result<Collection, Fault> {
    let raw: RawCollection = serde_json::from_value(value).map_err(|_| Fault::Shape)?;
    let mut seen = Vec::new();
    let title = |t: &RawTitle| Ok((language(&t.lang, &mut seen)?, ArticleTitle::parse(&t.title).map_err(Fault::Text)?));
    let titles: Vec<_> = raw.titles.iter().map(title).collect::<Result<_, _>>()?;
    if titles.is_empty() {
        return Err(Fault::Text(ArticleError::Title));
    }
    Ok(Collection { slug: ArticleSlug::parse(&raw.slug).map_err(|_| Fault::Collection)?, titles })
}

fn article(value: Value) -> Result<Article, Fault> {
    let raw: RawArticle = serde_json::from_value(value).map_err(|_| Fault::Shape)?;
    let key = ImportKey::parse(&raw.id).map_err(|_| Fault::Key)?;
    let collection = ArticleSlug::parse(&raw.collection).map_err(|_| Fault::Collection)?;
    let mut seen = Vec::new();
    let one = |t: &RawText| {
        let locale = language(&t.lang, &mut seen)?;
        let read = content(t).and_then(|content| Ok((content, old_paths(&t.old_paths)?)));
        let (content, old_paths) = read.map_or_else(|why| (Err(why), Vec::new()), |(content, old)| (Ok(content), old));
        Ok(Text { locale, content, old_paths })
    };
    let mut texts: Vec<Text> = raw.texts.iter().map(one).collect::<Result<_, _>>()?;
    let origin = Locale::parse(&raw.origin).map_err(|_| Fault::Language)?;
    let origin = texts.iter().position(|t| t.locale == origin).ok_or(Fault::Origin)?;
    texts.get_mut(..=origin).unwrap_or_default().rotate_right(1);
    Ok(Article { key, collection, texts })
}

fn old_paths(raw: &[String]) -> Result<Vec<OldPath>, Fault> {
    let mut paths = Vec::new();
    for path in raw {
        let path = OldPath::parse(path).map_err(|_| Fault::OldPath)?;
        if paths.contains(&path) || paths.len() == limits::ARTICLE_OLD_PATHS_MAX {
            return Err(Fault::OldPath);
        }
        paths.push(path);
    }
    Ok(paths)
}

fn content(raw: &RawText) -> Result<(ArticleSlug, ArticleText), Fault> {
    let slug = ArticleSlug::parse(&raw.slug).map_err(Fault::Text)?;
    let title = ArticleTitle::parse(&raw.title).map_err(Fault::Text)?;
    Ok((slug, ArticleText { title, body: ArticleBody::parse(&raw.body).map_err(Fault::Text)? }))
}

/// Ce que cite un lien local.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Local {
    Image(ImportKey),
    Article(ImportKey),
}

/// Les liens locaux d'un texte, dans son ordre, et où leur adresse est écrite. Lus par l'analyse Markdown : le même texte
/// dans du code n'est pas un lien. Refusé (`Link`) si l'adresse ne s'y lit pas telle quelle (lien par référence, nom
/// inconnu, autre chemin) ou si le lien est écrit d'une façon que l'analyse ne reconnaît pas (HTML, espace dans le nom) :
/// un lien ne se perd pas en silence. Un texte trop imbriqué est refusé avant toute lecture.
pub fn local_links(body: &ArticleBody) -> Result<Vec<(Range<usize>, Local)>, Fault> {
    let text = body.as_str();
    if too_deep(text) {
        return Err(Fault::Link);
    }
    let mut found = Vec::new();
    // Ce qui s'affichera comme du texte, hors du code.
    let (mut plain, mut code) = (String::new(), false);
    for (event, range) in Parser::new(text).into_offset_iter() {
        let (url, title, image) = match event {
            Event::Start(Tag::Image { dest_url, title, .. }) => (dest_url, title, true),
            Event::Start(Tag::Link { dest_url, title, .. }) => (dest_url, title, false),
            Event::Html(html) | Event::InlineHtml(html)
                if [IMAGE, ARTICLE].iter().any(|start| html.contains(start)) =>
            {
                return Err(Fault::Link);
            }
            Event::Text(part) if !code => {
                plain.push_str(&part);
                continue;
            }
            other => {
                match other {
                    Event::Start(Tag::CodeBlock(_)) => code = true,
                    Event::End(TagEnd::CodeBlock) => code = false,
                    _ => {}
                }
                plain.push('\n');
                continue;
            }
        };
        let key = |name: &str| ImportKey::parse(name).map_err(|_| Fault::Link);
        let local = match (url.strip_prefix(IMAGE), url.strip_prefix(ARTICLE)) {
            (Some(name), _) if image => Local::Image(key(name)?),
            (_, Some(name)) if !image => Local::Article(key(name)?),
            // Une image au chemin relatif (`./images/a.png`) serait dans le dossier, mais pas trouvée.
            (None, None) if !image || url.starts_with('/') || url.contains(':') => continue,
            _ => return Err(Fault::Link),
        };
        if title.contains("](") {
            return Err(Fault::Link); // l'adresse se chercherait dans le titre
        }
        // La dernière : le libellé d'un lien peut contenir une image, écrite avant l'adresse du lien.
        let written = text.get(range.clone()).unwrap_or_default();
        let at = written.rfind(&format!("]({url}")).ok_or(Fault::Link)? + "](".len() + range.start;
        found.push((at..at + url.len(), local));
    }
    if ["![", "](images/", "](article:"].iter().any(|start| plain.contains(start)) {
        return Err(Fault::Link);
    }
    found.sort_by_key(|(range, _)| range.start);
    Ok(found)
}

/// Le texte, chaque morceau de `changes` (dans l'ordre, sans chevauchement) remplacé ; il peut devenir trop long.
pub fn rewrite(body: &ArticleBody, changes: &[(Range<usize>, String)]) -> Result<ArticleBody, Fault> {
    let text = body.as_str();
    let (mut out, mut from) = (String::with_capacity(text.len()), 0);
    for (range, address) in changes {
        out.push_str(text.get(from..range.start).ok_or(Fault::Link)?);
        out.push_str(address);
        from = range.end;
    }
    out.push_str(text.get(from..).ok_or(Fault::Link)?);
    ArticleBody::parse(&out).map_err(Fault::Text)
}
