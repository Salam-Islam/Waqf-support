//! Nettoyage du HTML reçu (P1-T6b, EMAIL §6, plan P1-T6 D2, D4, D5, D6) : liste blanche `ammonia` stricte. Ni script,
//! ni formulaire, ni CSS qui positionne ou charge une ressource, ni image distante (pixel de suivi), ni URL relative ;
//! liens `http`, `https` et `mailto` seulement, ouverts dans un nouvel onglet sans `opener` ni Referer.
//! Le résultat est nettoyé de nouveau à l'affichage (D1) : une règle durcie s'applique aussi aux anciens messages.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use ammonia::{Builder, UrlRelative};
use domain::limits;

use crate::html_copies;

/// HTML sorti de [`sanitize`] : seul ce type peut être inséré tel quel dans une page (`|safe`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanHtml(String);

impl CleanHtml {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn into_string(self) -> String {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sanitized {
    /// `remote_images` : images distantes retirées ; `inline_images` : images `cid:` retirées en attendant P1-T7.
    Clean { html: CleanHtml, remote_images: u32, inline_images: u32 },
    /// Au-delà de `EMAIL_HTML_MAX_KIB`, `EMAIL_HTML_MAX_TAGS` ou `EMAIL_HTML_MAX_COPIED_KIB` : afficher le texte.
    TooLarge,
}

const TAGS: [&str; 49] = [
    "a",
    "abbr",
    "b",
    "blockquote",
    "br",
    "caption",
    "center",
    "cite",
    "code",
    "col",
    "colgroup",
    "dd",
    "del",
    "div",
    "dl",
    "dt",
    "em",
    "font",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "i",
    "img",
    "ins",
    "kbd",
    "li",
    "ol",
    "p",
    "pre",
    "q",
    "s",
    "small",
    "span",
    "strong",
    "sub",
    "sup",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "u",
    "ul",
];
/// Balises dont le contenu est jeté avec elles (le texte d'un script ne doit pas apparaître).
const DROP_WITH_CONTENT: [&str; 14] = [
    "script", "style", "template", "noscript", "title", "textarea", "xmp", "iframe", "noembed", "noframes", "object",
    "svg", "math", "select",
];
/// Propriétés CSS gardées dans `style` : ni `position`, `z-index`, `transform`, `display`, ni `background` (url), ni
/// `unicode-bidi` (avec `direction`, `bidi-override` retournerait le texte comme U+202E).
const STYLE_PROPERTIES: [&str; 16] = [
    "color",
    "background-color",
    "font-weight",
    "font-style",
    "font-size",
    "font-family",
    "text-decoration",
    "text-align",
    "direction",
    "line-height",
    "margin",
    "padding",
    "border",
    "border-left",
    "width",
    "max-width",
];

#[must_use]
pub fn sanitize(html: &str) -> Sanitized {
    if html.len() > limits::EMAIL_HTML_MAX_KIB * 1024 || html.matches('<').count() > limits::EMAIL_HTML_MAX_TAGS {
        return Sanitized::TooLarge;
    }
    // Contrôles bidirectionnels retirés partout (texte, liens) : ils retourneraient l'affichage d'une adresse ou d'un
    // nom de fichier. L'arabe n'en a pas besoin (ordre implicite).
    let html: String =
        html.chars().filter(|c| !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')).collect();
    // La taille de l'entrée ne borne pas celle du résultat : l'analyse HTML5 recopie dans chaque paragraphe la mise en
    // forme restée ouverte. Après le retrait ci-dessus : le majorant lit le texte même que l'analyse lira.
    if html_copies::copied_bytes(&html) > limits::EMAIL_HTML_MAX_COPIED_KIB * 1024 {
        return Sanitized::TooLarge;
    }
    let remote = Arc::new(AtomicU32::new(0));
    let inline = Arc::new(AtomicU32::new(0));
    let (remote_seen, inline_seen) = (Arc::clone(&remote), Arc::clone(&inline));
    let table =
        HashSet::from(["align", "valign", "colspan", "rowspan", "width", "border", "cellpadding", "cellspacing"]);
    let tag_attributes = HashMap::from([
        ("a", HashSet::from(["href"])),
        ("img", HashSet::from(["src", "alt", "width", "height"])),
        ("font", HashSet::from(["color", "face", "size"])),
        ("table", table.clone()),
        ("td", table.clone()),
        ("th", table),
    ]);
    let clean = Builder::empty()
        .tags(TAGS.into_iter().collect())
        .clean_content_tags(DROP_WITH_CONTENT.into_iter().collect())
        .tag_attributes(tag_attributes)
        .generic_attributes(HashSet::from(["dir", "lang", "title", "style"]))
        .filter_style_properties(STYLE_PROPERTIES.into_iter().collect())
        .url_schemes(HashSet::from(["http", "https", "mailto", "cid"]))
        .url_relative(UrlRelative::Deny)
        .link_rel(Some("noopener noreferrer"))
        .set_tag_attribute_value("a", "target", "_blank")
        .strip_comments(true)
        .attribute_filter(move |element, attribute, value| {
            let lower = value.trim().to_ascii_lowercase();
            match (element, attribute) {
                // Aucune image chargée : distante, ce serait un pixel de suivi (D6) ; `cid:` attend l'analyse (D5).
                ("img", "src") => {
                    let seen = if lower.starts_with("cid:") { &inline_seen } else { &remote_seen };
                    seen.fetch_add(1, Ordering::Relaxed);
                    None
                }
                ("a", "href") => ["http:", "https:", "mailto:"]
                    .iter()
                    .any(|scheme| lower.starts_with(scheme))
                    .then_some(Cow::Borrowed(value)),
                // Un titre de lien peut afficher une autre adresse que la vraie.
                ("a", "title") => None,
                (_, "style") if lower.contains("url(") || lower.contains("expression(") => None,
                _ => Some(Cow::Borrowed(value)),
            }
        })
        .clean(&html)
        .to_string();
    // Même limite pour la sortie : elle est nettoyée de nouveau à l'affichage, qui la refuserait.
    if clean.len() > limits::EMAIL_HTML_MAX_KIB * 1024 {
        return Sanitized::TooLarge;
    }
    Sanitized::Clean {
        html: CleanHtml(clean),
        remote_images: remote.load(Ordering::Relaxed),
        inline_images: inline.load(Ordering::Relaxed),
    }
}
