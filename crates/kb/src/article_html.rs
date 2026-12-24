//! Texte Markdown d'un article vers du HTML sûr (P4-T1d, SPEC F-KB-1). Deux barrières : ce module n'écrit que ses propres
//! balises et échappe tout le reste, puis `ammonia` n'en laisse passer que la même liste.
//!
//! CommonMark seul, sans extension. Le HTML écrit dans le Markdown s'affiche comme du texte. Rien n'est chargé
//! d'ailleurs : la seule image admise est une image envoyée (P4-T1e, `domain::article_image`), une vidéo YouTube est un
//! lien suivi de son minutage. Une image ou un lien refusé garde son texte, et `Rendered::dropped` le dit à l'auteur.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt;

use ammonia::{Builder, UrlRelative};
use domain::ArticleImageId;
use domain::article::{ArticleBody, displayable};
use domain::article_image::{address, cited, parse_address};
use domain::email::EmailAddress;
use domain::limits;
use domain::locale::Locale;
use domain::richtext::is_web_address;
use pulldown_cmark::{Event, HeadingLevel, LinkType, Parser, Tag, TagEnd};

/// HTML sorti de [`render`] : ce type seul peut être inséré tel quel dans une page.
#[derive(Clone, PartialEq, Eq)]
pub struct ArticleHtml(String);

impl ArticleHtml {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// La taille seulement, comme `ArticleBody` : un brouillon ne part pas au journal.
impl fmt::Debug for ArticleHtml {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ArticleHtml({} octets)", self.0.len())
    }
}

/// Ce que le rendu n'a pas montré comme écrit : à dire à l'auteur, jamais au public.
#[derive(Clone, PartialEq, Eq)]
pub enum Dropped {
    /// Le libellé d'un lien refusé ; seul ce texte s'affiche.
    Link(String),
    /// Le texte de remplacement d'une image qui n'est pas une image envoyée ; seul ce texte s'affiche.
    ImageAddress(String),
    /// Une image sans texte de remplacement (une lettre ou un chiffre au moins) : un lecteur d'écran n'en dirait rien.
    ImageText(ArticleImageId),
}

/// Le genre seulement, comme `ArticleHtml`.
impl fmt::Debug for Dropped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Link(_) => "Link",
            Self::ImageAddress(_) => "ImageAddress",
            Self::ImageText(_) => "ImageText",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    pub html: ArticleHtml,
    /// Dans l'ordre du texte, `ARTICLE_DROPPED_MAX` au plus.
    pub dropped: Vec<Dropped>,
    /// D'autres éléments ont été écartés au-delà de cette liste.
    pub more_dropped: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RenderError {
    #[error("listes, citations ou mises en forme trop imbriquées")]
    TooDeep,
    #[error("page trop lourde une fois mise en forme")]
    TooLarge,
    #[error("trop d'images dans l'article")]
    TooManyImages,
}

/// Balises d'un article ; `render` n'en écrit pas d'autre.
const TAGS: [&str; 20] = [
    "a",
    "blockquote",
    "br",
    "code",
    "div",
    "em",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "img",
    "li",
    "ol",
    "p",
    "pre",
    "span",
    "strong",
    "ul",
];
const REL: &str = "noopener noreferrer";
const VIDEO: &str = "video";
const VIDEO_START: &str = "video-start";
/// Devant chaque ancre : un titre ne peut pas prendre l'identifiant d'un autre élément de la page.
const ANCHOR_PREFIX: &str = "s-";

/// La boîte rendue porte la langue et le sens d'écriture de l'article, quels que soient ceux de la page autour.
/// Du calcul seulement, qui suit la taille du texte ; un texte hors bornes est refusé, jamais coupé.
pub fn render(body: &ArticleBody, locale: Locale) -> Result<Rendered, RenderError> {
    if body.as_str().lines().any(|line| containers(line) > limits::ARTICLE_HTML_MAX_DEPTH) {
        return Err(RenderError::TooDeep);
    }
    let cited = cited(body).map_err(|_| RenderError::TooManyImages)?;
    let mut page = Page { cited, ..Page::default() };
    for event in Parser::new(body.as_str()) {
        page.event(event)?;
    }
    let dir = if locale.is_rtl() { "rtl" } else { "ltr" };
    let html = clean(&format!("<div lang=\"{locale}\" dir=\"{dir}\">{}</div>", page.out)).map(ArticleHtml)?;
    Ok(Rendered { html, dropped: page.dropped, more_dropped: page.more_dropped })
}

/// Marques de citation et de liste au début d'une ligne : `> - 1. a` en a trois. Comptées avant la lecture : des
/// milliers de blocs ouverts sur une ligne sont relus à chaque ligne suivante, un temps au carré que cette borne réduit.
/// Un bloc de code est compté aussi, sans être lu.
fn containers(line: &str) -> usize {
    let mut count = 0;
    let mut rest = line.trim_start();
    loop {
        let after = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        let marks: &[char] = if after.len() < rest.len() { &['.', ')'] } else { &['-', '+', '*'] };
        let item = after.strip_prefix(marks).filter(|r| r.is_empty() || r.starts_with([' ', '\t']));
        let Some(next) = rest.strip_prefix('>').or(item) else { return count };
        count += 1;
        rest = next.trim_start();
    }
}

/// La seconde barrière, seule : elle ne suppose rien de ce qui a écrit `html`, sauf sa taille, refusée au-delà de
/// `ARTICLE_HTML_MAX_BYTES` à l'entrée comme à la sortie. Nettoyer deux fois ne change rien.
pub fn clean(html: &str) -> Result<String, RenderError> {
    let bounded =
        |html: &str| if html.len() > limits::ARTICLE_HTML_MAX_BYTES { Err(RenderError::TooLarge) } else { Ok(()) };
    bounded(html)?;
    let headings = ["h2", "h3", "h4", "h5", "h6"].map(|h| (h, HashSet::from(["id"])));
    let attributes = HashMap::from([
        ("a", HashSet::from(["href", "dir"])),
        ("code", HashSet::from(["dir"])),
        ("div", HashSet::from(["lang", "dir"])),
        ("img", HashSet::from(["src", "alt", "loading"])),
        ("ol", HashSet::from(["start"])),
        ("pre", HashSet::from(["dir"])),
        ("span", HashSet::from(["dir"])),
    ]);
    let clean = Builder::empty()
        .tags(TAGS.into_iter().collect())
        .clean_content_tags(HashSet::from([
            "script", "style", "svg", "math", "iframe", "template", "noscript", "title",
        ]))
        .tag_attributes(attributes.into_iter().chain(headings).collect())
        .allowed_classes(HashMap::from([("a", HashSet::from([VIDEO])), ("span", HashSet::from([VIDEO_START]))]))
        .url_schemes(HashSet::from(["https", "mailto"]))
        .url_relative(UrlRelative::PassThrough)
        .link_rel(Some(REL))
        .strip_comments(true)
        .attribute_filter(|_, attribute, value| {
            let kept = match attribute {
                "href" => destination(value).is_some(),
                "src" => parse_address(value).is_some(),
                "loading" => value == "lazy",
                "id" => value.starts_with(ANCHOR_PREFIX),
                _ => true,
            };
            kept.then_some(Cow::Borrowed(value))
        })
        .clean(html)
        .to_string();
    let clean = without_unknown_images(clean);
    bounded(&clean)?;
    Ok(clean)
}

/// `ammonia` retire l'adresse refusée d'une image, pas sa balise : ici, l'image part entière. Il échappe `<`, `>` et `"`
/// dans un texte comme dans un attribut : `<img` ne commence qu'une vraie balise, et ` src="` qu'un vrai attribut.
fn without_unknown_images(html: String) -> String {
    let mut parts = html.split("<img");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let (tag, rest) = part.split_once('>').unwrap_or_default();
        if tag.contains(" src=\"") {
            out.push_str(&format!("<img{tag}>"));
        }
        out.push_str(rest);
    }
    out
}

/// Où mène un lien, une fois admis.
enum Destination {
    Link(String),
    Video { url: String, start: Option<u32> },
}

/// `https://` vers un hôte lisible, `mailto:` vers une adresse sans rien d'autre (ni copie ni objet), un chemin du site
/// (`/fr/aide`) ou un titre de la page (`#s-…`). Tout le reste est refusé.
fn destination(url: &str) -> Option<Destination> {
    let link = |ok: bool| ok.then(|| Destination::Link(url.to_owned()));
    if url.starts_with("https://") {
        return if is_web_address(url) { video(url).or_else(|| link(true)) } else { None };
    }
    if let Some(address) = url.strip_prefix("mailto:") {
        return link(!address.contains(['?', '&', '%']) && EmailAddress::parse(address).is_ok());
    }
    if url.chars().count() > limits::RICH_LINK_MAX_CHARS {
        return None;
    }
    if let Some(anchor) = url.strip_prefix('#') {
        return link(!anchor.is_empty() && anchor.chars().all(|c| c.is_alphanumeric() || c == '-'));
    }
    let path = |b: u8| b.is_ascii_graphic() && !b"\"'<>\\`".contains(&b);
    link(url.starts_with('/') && !url.starts_with("//") && url.bytes().all(path))
}

/// Une vidéo YouTube, sous une seule écriture : son identifiant et son minutage, sans liste ni paramètre de suivi.
fn video(url: &str) -> Option<Destination> {
    let (host, rest) = url.strip_prefix("https://")?.split_once('/')?;
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let parameter = |name: &str| query.split('&').find_map(|pair| pair.split_once('=').filter(|(n, _)| *n == name));
    let id = match (host, path) {
        ("youtu.be", id) => id,
        ("www.youtube.com" | "youtube.com" | "m.youtube.com", "watch") => parameter("v")?.1,
        _ => return None,
    };
    if id.len() != 11 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) {
        return None;
    }
    let start = parameter("t")
        .or_else(|| parameter("start"))
        .and_then(|(_, time)| seconds(time))
        .filter(|s| (1..=limits::ARTICLE_VIDEO_START_MAX_SECONDS).contains(s));
    let at = start.map(|s| format!("&t={s}s")).unwrap_or_default();
    Some(Destination::Video { url: format!("https://www.youtube.com/watch?v={id}{at}"), start })
}

/// `90`, `90s`, `1m30s` ou `1h2m3s`.
fn seconds(time: &str) -> Option<u32> {
    let mut total = 0_u32;
    let mut rest = time;
    for (mark, unit) in [('h', 3_600), ('m', 60)] {
        if let Some((number, after)) = rest.split_once(mark) {
            total = total.checked_add(number.parse::<u32>().ok()?.checked_mul(unit)?)?;
            rest = after;
        }
    }
    let last = rest.strip_suffix('s').unwrap_or(rest);
    if last.is_empty() { Some(total) } else { total.checked_add(last.parse().ok()?) }
}

/// `1:30`, ou `1:02:03` à partir d'une heure.
fn clock(seconds: u32) -> String {
    let (hours, minutes, seconds) = (seconds / 3_600, seconds / 60 % 60, seconds % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

struct Heading {
    level: u8,
    /// Où commence son contenu dans `Page::out`.
    from: usize,
    text: String,
}

struct Image {
    /// L'image envoyée ; absente si l'adresse est refusée.
    id: Option<ArticleImageId>,
    /// Où commence son texte dans `Page::out`.
    from: usize,
    text: String,
}

#[derive(Default)]
struct Page {
    out: String,
    /// Ce qui fermera chaque élément ouvert ; vide pour un élément qui n'écrit rien (lien refusé).
    open: Vec<Cow<'static, str>>,
    heading: Option<Heading>,
    /// Niveaux écrits des titres au-dessus du titre en cours.
    above: Vec<HeadingLevel>,
    anchors: HashSet<String>,
    /// Dernier numéro donné à une ancre : mille titres pareils ne se comparent pas deux à deux.
    numbers: HashMap<String, usize>,
    /// Images que la publication vérifie : aucune autre ne s'affiche.
    cited: Vec<ArticleImageId>,
    /// Images ouvertes : celle du dehors s'affiche, les autres ne donnent que leur texte.
    images: usize,
    image: Option<Image>,
    /// Libellé du lien refusé en cours (un lien n'en contient pas d'autre).
    refused_link: Option<String>,
    dropped: Vec<Dropped>,
    more_dropped: bool,
}

impl Page {
    fn event(&mut self, event: Event<'_>) -> Result<(), RenderError> {
        match event {
            Event::Start(Tag::Image { dest_url, .. }) => {
                if self.images == 0 {
                    let id = parse_address(&dest_url).filter(|id| self.cited.contains(id));
                    self.image = Some(Image { id, from: self.out.len(), text: String::new() });
                }
                self.images += 1;
            }
            Event::End(TagEnd::Image) => {
                self.images = self.images.saturating_sub(1);
                if self.images == 0 {
                    self.end_image();
                }
            }
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => self.text(&text),
            Event::SoftBreak => self.text("\n"),
            Event::Code(text) if self.images > 0 => self.text(&text),
            // Dans une image, aucune balise : un lien y serait dans un autre lien.
            _ if self.images > 0 => {}
            Event::Start(tag) => {
                if self.open.len() == limits::ARTICLE_HTML_MAX_DEPTH {
                    return Err(RenderError::TooDeep);
                }
                let close = self.start(tag);
                self.open.push(close);
            }
            Event::End(TagEnd::Heading(_)) => {
                self.open.pop();
                self.end_heading();
            }
            Event::End(end) => {
                if end == TagEnd::Link
                    && let Some(label) = self.refused_link.take()
                {
                    self.report(Dropped::Link(label));
                }
                let close = self.open.pop().unwrap_or_default();
                self.out.push_str(&close);
            }
            Event::Code(text) => {
                self.out.push_str("<code dir=\"ltr\">");
                self.text(&text);
                self.out.push_str("</code>");
            }
            Event::HardBreak => self.out.push_str("<br>"),
            Event::Rule => self.out.push_str("<hr>\n"),
            // Extensions de CommonMark, jamais demandées à l'analyse.
            Event::InlineMath(_) | Event::DisplayMath(_) | Event::FootnoteReference(_) | Event::TaskListMarker(_) => {}
        }
        Ok(())
    }

    /// Écrit le début d'un élément et rend sa fin.
    fn start(&mut self, tag: Tag<'_>) -> Cow<'static, str> {
        let (begin, end) = match tag {
            Tag::Heading { level, .. } => {
                self.heading = Some(Heading { level: self.level(level), from: self.out.len(), text: String::new() });
                return Cow::default();
            }
            Tag::Link { link_type, dest_url, .. } => {
                let close = self.link(link_type, &dest_url);
                self.refused_link = close.is_none().then(String::new);
                return close.unwrap_or_default();
            }
            Tag::List(Some(first)) if first != 1 => {
                self.out.push_str(&format!("<ol start=\"{first}\">\n"));
                return Cow::Borrowed("</ol>\n");
            }
            Tag::Paragraph | Tag::HtmlBlock => ("<p>", "</p>\n"),
            Tag::BlockQuote(_) => ("<blockquote>\n", "</blockquote>\n"),
            Tag::CodeBlock(_) => ("<pre dir=\"ltr\"><code>", "</code></pre>\n"),
            Tag::List(Some(_)) => ("<ol>\n", "</ol>\n"),
            Tag::List(None) => ("<ul>\n", "</ul>\n"),
            Tag::Item => ("<li>", "</li>\n"),
            Tag::Emphasis => ("<em>", "</em>"),
            Tag::Strong => ("<strong>", "</strong>"),
            // Une extension, jamais demandée : son texte seul.
            _ => ("", ""),
        };
        self.out.push_str(begin);
        Cow::Borrowed(end)
    }

    /// Le titre d'un lien est jeté : il peut annoncer une autre adresse que la vraie.
    fn link(&mut self, kind: LinkType, url: &str) -> Option<Cow<'static, str>> {
        let to = if kind == LinkType::Email { destination(&format!("mailto:{url}")) } else { destination(url) }?;
        let (class, url, start) = match to {
            Destination::Link(url) => ("", url, None),
            Destination::Video { url, start } => (" class=\"video\"", url, start),
        };
        // La seconde barrière lit l'adresse plus strictement (`https://y.0` : hôte illisible) et la retirerait en silence,
        // laissant un lien mort : ce qu'elle ne garderait pas est refusé ici, et dit à l'auteur.
        let kept = clean(&format!("<a href=\"{}\"></a>", escape(&url))).is_ok_and(|a| a.contains(" href="));
        if !kept {
            return None;
        }
        // Une adresse montrée telle quelle se lit de gauche à droite, même dans une phrase arabe.
        let dir = if matches!(kind, LinkType::Autolink | LinkType::Email) { " dir=\"ltr\"" } else { "" };
        self.out.push_str(&format!("<a{class} href=\"{}\"{dir}>", escape(&url)));
        Some(match start {
            Some(start) => format!("</a> <span class=\"{VIDEO_START}\" dir=\"ltr\">({})</span>", clock(start)).into(),
            None => Cow::Borrowed("</a>"),
        })
    }

    fn text(&mut self, text: &str) {
        let shown: String = text.chars().filter(|c| displayable(*c)).collect();
        if let Some(heading) = &mut self.heading {
            heading.text.push_str(&shown);
        }
        if let Some(image) = &mut self.image {
            image.text.push_str(&shown);
        }
        if let Some(label) = &mut self.refused_link {
            label.push_str(&shown);
        }
        self.out.push_str(&escape(&shown));
    }

    fn report(&mut self, dropped: Dropped) {
        if self.dropped.len() < limits::ARTICLE_DROPPED_MAX {
            self.dropped.push(dropped);
        } else {
            self.more_dropped = true;
        }
    }

    /// Le texte d'une image est déjà écrit : une image admise le remplace, une image refusée le laisse.
    fn end_image(&mut self) {
        let Some(Image { id, from, text }) = self.image.take() else { return };
        match id {
            None => self.report(Dropped::ImageAddress(text)),
            Some(id) if !text.contains(char::is_alphanumeric) => self.report(Dropped::ImageText(id)),
            Some(id) => {
                self.out.truncate(from);
                self.out.push_str(&format!("<img src=\"{}\" alt=\"{}\" loading=\"lazy\">", address(id), escape(&text)));
            }
        }
    }

    /// Le h1 est le titre de la page : le plus haut titre écrit donne h2, quel que soit son niveau, et un niveau sauté
    /// dans le texte ne l'est pas ici (un lecteur d'écran annonce les niveaux).
    fn level(&mut self, written: HeadingLevel) -> u8 {
        while self.above.pop_if(|above| *above >= written).is_some() {}
        self.above.push(written);
        u8::try_from(self.above.len()).map_or(6, |depth| depth.saturating_add(1).min(6))
    }

    /// Un titre ne contient ni bloc ni autre titre : sa balise s'écrit quand son texte, donc son ancre, est connu.
    fn end_heading(&mut self) {
        let Some(Heading { level, from, text }) = self.heading.take() else { return };
        let content = self.out.split_off(from);
        let anchor = self.anchor(&text);
        self.out.push_str(&format!("<h{level} id=\"{ANCHOR_PREFIX}{anchor}\">{content}</h{level}>\n"));
    }

    /// Lettres et chiffres du titre, en minuscules, séparés par des tirets ; un numéro départage deux titres pareils.
    fn anchor(&mut self, title: &str) -> String {
        let title = title.to_lowercase();
        let words: Vec<&str> = title.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
        let base: String = words.join("-").chars().take(limits::ARTICLE_ANCHOR_MAX_CHARS).collect();
        let base = if base.is_empty() { "section".to_owned() } else { base };
        let last = self.numbers.get(&base).copied().unwrap_or(1);
        for number in last..=usize::MAX {
            let anchor = if number == 1 { base.clone() } else { format!("{base}-{number}") };
            if self.anchors.insert(anchor.clone()) {
                self.numbers.insert(base, number);
                return anchor;
            }
        }
        base
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}
