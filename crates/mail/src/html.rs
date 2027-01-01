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
use tokio::sync::Semaphore;
use tokio::task::JoinError;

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
    /// Au-delà d'une limite `EMAIL_HTML_*` de `domain::limits`, à l'entrée ou à la sortie : afficher le texte.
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

/// Nettoyages au plus avant de trouver un résultat qui ne change plus.
const MAX_PASSES: usize = 5;

/// Assez petit pour être analysé. La taille de l'entrée ne borne pas ce que coûte l'analyse HTML5, qui recopie dans chaque
/// paragraphe la mise en forme restée ouverte : voir `html_copies`.
fn admissible(html: &str) -> bool {
    if html.len() > limits::EMAIL_HTML_MAX_KIB * 1024 || html.matches('<').count() > limits::EMAIL_HTML_MAX_TAGS {
        return false;
    }
    let cost = html_copies::cost(html);
    cost.copied_bytes <= limits::EMAIL_HTML_MAX_COPIED_KIB * 1024
        && cost.attributes <= limits::EMAIL_HTML_MAX_ATTRIBUTES
        && cost.depth <= limits::EMAIL_HTML_MAX_DEPTH
}

/// Contrôles bidirectionnels retirés partout (texte, liens) : ils retourneraient l'affichage d'une adresse ou d'un nom de
/// fichier. L'arabe n'en a pas besoin (ordre implicite).
pub(crate) fn without_bidi_controls(text: &str) -> String {
    text.chars().filter(|c| !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')).collect()
}

/// Coûte du calcul (jusqu'à une seconde environ pour un email hostile) : dans du code asynchrone, [`sanitize_apart`].
///
/// Le HTML rendu est stable : nettoyé de nouveau à l'affichage, il est accepté et ne change pas. Une balise retirée peut
/// changer la lecture de ce qui l'entourait (`<p><button><p>`) : le nettoyage est donc refait jusqu'à ne plus rien
/// changer, deux fois pour un email ordinaire.
#[must_use]
pub fn sanitize(html: &str) -> Sanitized {
    // Avant tout retrait : un HTML trop grand a pu être coupé à l'analyse de l'email.
    if html.len() > limits::EMAIL_HTML_MAX_KIB * 1024 {
        return Sanitized::TooLarge;
    }
    let html = without_bidi_controls(html);
    // Les images retirées se comptent au premier passage : il n'en reste aucune au suivant.
    let Some((mut clean, remote_images, inline_images)) = pass(&html) else { return Sanitized::TooLarge };
    for _ in 1..MAX_PASSES {
        // Écrits en entités (`&#x202E;`), ils n'existent qu'après l'analyse.
        clean = without_bidi_controls(&clean);
        let Some((again, ..)) = pass(&clean) else { return Sanitized::TooLarge };
        if again == clean {
            return Sanitized::Clean { html: CleanHtml(clean), remote_images, inline_images };
        }
        clean = again;
    }
    Sanitized::TooLarge
}

static CLEANINGS: Semaphore = Semaphore::const_new(limits::EMAIL_HTML_MAX_CLEANINGS);

/// [`sanitize`] hors de la boucle asynchrone, `EMAIL_HTML_MAX_CLEANINGS` à la fois au plus dans tout le programme. Une
/// demande abandonnée garde sa place jusqu'à la fin de son calcul, qui ne s'interrompt pas.
pub async fn sanitize_apart(html: String) -> Result<Sanitized, JoinError> {
    let place = CLEANINGS.acquire().await;
    tokio::task::spawn_blocking(move || {
        let _place = place;
        sanitize(&html)
    })
    .await
}

/// Un nettoyage : le HTML, les images distantes retirées et les images `cid:` retirées. `None` : trop grand.
fn pass(html: &str) -> Option<(String, u32, u32)> {
    if !admissible(html) {
        return None;
    }
    let remote = Arc::new(AtomicU32::new(0));
    let inline = Arc::new(AtomicU32::new(0));
    let (remote_seen, inline_seen) = (Arc::clone(&remote), Arc::clone(&inline));
    // `bgcolor` : une couleur seulement ; sans lui, un texte blanc prévu sur une cellule foncée devient illisible.
    let table = HashSet::from([
        "align",
        "valign",
        "colspan",
        "rowspan",
        "width",
        "border",
        "cellpadding",
        "cellspacing",
        "bgcolor",
    ]);
    let tag_attributes = HashMap::from([
        ("a", HashSet::from(["href"])),
        ("img", HashSet::from(["src", "alt", "width", "height"])),
        ("font", HashSet::from(["color", "face", "size"])),
        ("table", table.clone()),
        ("tr", HashSet::from(["bgcolor"])),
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
                (_, "bgcolor") => is_colour(&lower).then_some(Cow::Borrowed(value)),
                (_, "style") if lower.contains("url(") || lower.contains("expression(") => None,
                // Avec ammonia 4.2.9, une fonction qu'il ne connaît pas, dont ces deux-là, coupe le style à cet endroit : un texte
                // blanc perdrait son fond. Les noms sans « a » disent la même couleur (CSS Color 4).
                (_, "style") if lower.contains("rgba(") || lower.contains("hsla(") => {
                    Some(Cow::Owned(lower.replace("rgba(", "rgb(").replace("hsla(", "hsl(")))
                }
                _ => Some(Cow::Borrowed(value)),
            }
        })
        .clean(html)
        .to_string();
    Some((clean, remote.load(Ordering::Relaxed), inline.load(Ordering::Relaxed)))
}

/// Une couleur `#rgb` ou `#rrggbb`, ou un nom : des lettres seulement, au plus 20 (le plus long nom CSS).
fn is_colour(value: &str) -> bool {
    match value.strip_prefix('#') {
        Some(hex) => matches!(hex.len(), 3 | 6) && hex.bytes().all(|b| b.is_ascii_hexdigit()),
        None => (1..=20).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphabetic()),
    }
}
