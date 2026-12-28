//! Un article découpé pour l'IA (P6-T2b2, ADR 0025 §2) : entier s'il est court, sinon une fiche par section. Une section va
//! d'un titre au suivant (niveaux 1 à 3) et part entière ou pas du tout, avec les textes d'introduction au-dessus d'elle et tous
//! les encadrés (citations) de l'article, dans leur ordre : un avertissement écrit ailleurs reste vrai.
//!
//! Le texte est réécrit depuis ce que la page montre, jamais recopié du Markdown : ce que le public ne voit pas (définition de
//! référence, titre d'un lien, langue d'un bloc de code) n'atteint pas l'IA. Une image devient son texte de remplacement, un
//! lien qui n'est pas en https son libellé : une réponse qui les recopierait serait bloquée (V4).

use domain::article::{ArticleBody, displayable};
use domain::limits;
use domain::richtext::is_web_address;
use domain::source::ArticlePart;
use pulldown_cmark::{Event, HeadingLevel, LinkType, Parser, Tag, TagEnd};

use crate::article_html::too_deep;

/// Un titre et les blocs qui le suivent, jusqu'au titre suivant. Le premier, sans titre, est l'introduction de l'article.
#[derive(Default)]
struct Node {
    level: u8,
    heading: String,
    blocks: Vec<Block>,
}

struct Block {
    text: String,
    /// Les encadrés de ce bloc : lui-même, ou ceux d'une liste.
    boxes: Vec<String>,
}

/// Plan d'un article.
pub struct Outline {
    nodes: Vec<Node>,
}

/// Fiches d'un article : numéro de la section (`None` : l'article entier) et son texte.
pub type Parts = Vec<(Option<u16>, ArticlePart)>;

/// Un conteneur ouvert, et son texte sans la marque qu'il ajoutera à ses lignes.
enum Frame {
    Page,
    /// Numéro du prochain point, si la liste en a.
    List(Option<u64>),
    Item,
    Quote,
}

struct Writer {
    nodes: Vec<Node>,
    frames: Vec<(Frame, String)>,
    /// Ce qui fermera chaque élément ouvert qui n'est pas un conteneur.
    open: Vec<String>,
    /// Encadrés du bloc en cours.
    boxes: Vec<String>,
    /// Images ouvertes : dedans, seul le texte compte.
    images: usize,
}

/// Lignes de `text`, la première après `first`, les autres après `rest`.
fn marked(text: &str, first: &str, rest: &str) -> String {
    let mark = |(n, line): (usize, &str)| format!("{}{line}", if n == 0 { first } else { rest });
    text.trim_end().lines().enumerate().map(mark).collect::<Vec<_>>().join("\n")
}

impl Writer {
    fn push(&mut self, text: &str) {
        if let Some((_, out)) = self.frames.last_mut() {
            out.extend(text.chars().filter(|c| displayable(*c)));
        }
    }

    /// Sépare un bloc du précédent : une ligne vide, ou un simple retour dans une liste.
    fn separate(&mut self) {
        if let Some((frame, out)) = self.frames.last_mut()
            && !out.is_empty()
        {
            out.push_str(if matches!(frame, Frame::List(_) | Frame::Item) { "\n" } else { "\n\n" });
        }
    }

    fn top_level(&self) -> bool {
        self.frames.len() == 1 && self.open.is_empty()
    }

    fn start(&mut self, tag: &Tag<'_>) {
        let frame = match tag {
            Tag::List(first) => Some(Frame::List(*first)),
            Tag::Item => Some(Frame::Item),
            Tag::BlockQuote(_) => Some(Frame::Quote),
            _ => None,
        };
        if let Some(frame) = frame {
            self.separate();
            self.frames.push((frame, String::new()));
            return;
        }
        let end = match tag {
            Tag::Heading { level, .. } if self.top_level() && *level <= HeadingLevel::H3 => {
                self.nodes.push(Node { level: *level as u8, ..Node::default() });
                String::new()
            }
            Tag::Heading { level, .. } => {
                self.separate();
                self.push(&format!("{} ", "#".repeat(*level as usize)));
                String::new()
            }
            Tag::Paragraph | Tag::HtmlBlock | Tag::CodeBlock(_) => {
                self.separate();
                String::new()
            }
            Tag::Image { .. } => {
                self.images += 1;
                if self.images == 1 {
                    self.push("(image : ");
                    ")".to_owned()
                } else {
                    String::new()
                }
            }
            Tag::Strong if self.images == 0 => {
                self.push("**");
                "**".to_owned()
            }
            Tag::Link { link_type, dest_url, .. }
                if self.images == 0
                    && !matches!(link_type, LinkType::Autolink | LinkType::Email)
                    && dest_url.starts_with("https://")
                    && is_web_address(dest_url) =>
            {
                self.push("[");
                format!("]({dest_url})")
            }
            _ => String::new(),
        };
        self.open.push(end);
    }

    fn end(&mut self, tag: TagEnd) {
        if matches!(tag, TagEnd::List(_) | TagEnd::Item | TagEnd::BlockQuote(_)) {
            let Some((frame, text)) = self.frames.pop() else { return };
            let text = match frame {
                Frame::Item => match self.frames.last_mut() {
                    Some((Frame::List(Some(next)), _)) => {
                        let mark = format!("{next}. ");
                        *next = next.saturating_add(1);
                        marked(&text, &mark, "  ")
                    }
                    _ => marked(&text, "- ", "  "),
                },
                Frame::Quote => {
                    let quote = marked(&text, "> ", "> ");
                    // Un encadré dans un autre part déjà avec lui.
                    if !self.frames.iter().any(|(frame, _)| matches!(frame, Frame::Quote)) && !quote.is_empty() {
                        self.boxes.push(quote.clone());
                    }
                    quote
                }
                Frame::List(_) | Frame::Page => text,
            };
            if let Some((_, out)) = self.frames.last_mut() {
                out.push_str(&text);
            }
        } else {
            let end = self.open.pop().unwrap_or_default();
            self.push(&end);
            if tag == TagEnd::Image {
                self.images = self.images.saturating_sub(1);
            }
        }
        if self.top_level() {
            self.end_block(tag);
        }
    }

    /// Un bloc de premier niveau est complet : un titre qui coupe nomme sa section, tout autre bloc s'y ajoute.
    fn end_block(&mut self, tag: TagEnd) {
        let text = self.frames.last_mut().map(|(_, out)| std::mem::take(out)).unwrap_or_default();
        let boxes = std::mem::take(&mut self.boxes);
        let Some(node) = self.nodes.last_mut() else { return };
        if matches!(tag, TagEnd::Heading(level) if level <= HeadingLevel::H3) {
            node.heading = text.split_whitespace().collect::<Vec<_>>().join(" ");
        } else if !text.trim().is_empty() {
            node.blocks.push(Block { text: text.trim_end().to_owned(), boxes });
        }
    }
}

/// Assemble ces textes ; `None` : rien, ou plus de `AI_SECTION_MAX_CHARS`. S'arrête dès que c'est trop long.
fn join<'a>(texts: impl Iterator<Item = &'a str>) -> Option<String> {
    let (mut out, mut chars) = (String::new(), 0);
    for text in texts {
        let gap = if out.is_empty() { "" } else { "\n\n" };
        chars += gap.len() + text.chars().count();
        if chars > limits::AI_SECTION_MAX_CHARS {
            return None;
        }
        out.push_str(gap);
        out.push_str(text);
    }
    (!out.is_empty()).then_some(out)
}

impl Outline {
    /// `None` : trop imbriqué pour être lu, comme pour `article_html::render`.
    #[must_use]
    pub fn read(body: &ArticleBody) -> Option<Self> {
        if too_deep(body.as_str()) {
            return None;
        }
        let mut writer = Writer {
            nodes: vec![Node::default()],
            frames: vec![(Frame::Page, String::new())],
            open: Vec::new(),
            boxes: Vec::new(),
            images: 0,
        };
        for event in Parser::new(body.as_str()) {
            match event {
                Event::Start(tag) => writer.start(&tag),
                Event::End(tag) => writer.end(tag),
                Event::Text(words) | Event::Code(words) | Event::Html(words) | Event::InlineHtml(words) => {
                    writer.push(&words);
                }
                Event::SoftBreak => writer.push(" "),
                Event::HardBreak => writer.push(if writer.images == 0 { "\n" } else { " " }),
                // Un trait, et les extensions jamais demandées à l'analyse.
                _ => {}
            }
            if writer.frames.len() + writer.open.len() > limits::ARTICLE_HTML_MAX_DEPTH {
                return None;
            }
        }
        Some(Self { nodes: writer.nodes })
    }

    /// Les fiches de l'article, et combien de morceaux sont trop longs pour en être une.
    #[must_use]
    pub fn parts(&self) -> (Parts, usize) {
        let short =
            |p: &ArticlePart| self.nodes.len() == 1 || p.text.chars().count() <= limits::AI_ARTICLE_WHOLE_MAX_CHARS;
        if let Some(whole) = self.part(None).filter(short) {
            return (vec![(None, whole)], 0);
        }
        if self.nodes.len() == 1 || self.nodes.len() > limits::AI_ARTICLE_SECTIONS_MAX {
            return (Vec::new(), 1);
        }
        let (mut parts, mut too_long) = (Vec::new(), 0);
        for number in self.leaves() {
            match self.part(Some(number)) {
                Some(part) => parts.push((Some(number), part)),
                None => too_long += 1,
            }
        }
        (parts, too_long)
    }

    /// L'article entier ou une de ses sections ; `None` : elle n'existe pas, n'a pas de texte, ou dépasse
    /// `AI_SECTION_MAX_CHARS` (ses titres : `AI_SECTION_HEADING_MAX_CHARS`).
    #[must_use]
    pub fn part(&self, section: Option<u16>) -> Option<ArticlePart> {
        let Some(number) = section else { return self.whole() };
        if !self.leaves().contains(&number) {
            return None;
        }
        let number = usize::from(number);
        let node = self.nodes.get(number)?;
        // Les titres au-dessus : chacun est le dernier d'un niveau plus haut que le suivant.
        let mut path = vec![number];
        let mut level = node.level;
        for (above, node) in self.nodes.iter().enumerate().take(number).rev() {
            if node.level < level {
                path.push(above);
                level = node.level;
            }
        }
        path.reverse();
        let headings = path.iter().filter_map(|n| self.nodes.get(*n)).map(|node| node.heading.as_str());
        let heading = headings.filter(|h| !h.is_empty()).collect::<Vec<_>>().join(" › ");
        if heading.chars().count() > limits::AI_SECTION_HEADING_MAX_CHARS {
            return None;
        }
        let texts = self.nodes.iter().enumerate().flat_map(|(n, node)| {
            let inside = path.contains(&n);
            node.blocks.iter().flat_map(move |block| {
                let (own, boxes) = if inside { (Some(&block.text), &[][..]) } else { (None, &block.boxes[..]) };
                own.into_iter().chain(boxes).map(String::as_str)
            })
        });
        Some(ArticlePart {
            heading,
            text: join(texts)?,
            own: join(node.blocks.iter().map(|block| block.text.as_str()))?,
        })
    }

    fn whole(&self) -> Option<ArticlePart> {
        let headings: Vec<String> =
            self.nodes.iter().map(|node| format!("{} {}", "#".repeat(node.level.into()), node.heading)).collect();
        let texts = self.nodes.iter().zip(&headings).flat_map(|(node, heading)| {
            let heading = (!node.heading.is_empty()).then_some(heading.as_str());
            heading.into_iter().chain(node.blocks.iter().map(|block| block.text.as_str()))
        });
        let text = join(texts)?;
        Some(ArticlePart { heading: String::new(), own: text.clone(), text })
    }

    /// Mêmes titres, aux mêmes niveaux : la section `n` de l'un traduit la section `n` de l'autre.
    #[must_use]
    pub fn same_shape(&self, other: &Self) -> bool {
        self.nodes.iter().map(|node| node.level).eq(other.nodes.iter().map(|node| node.level))
    }

    /// Les titres avec du texte, sauf ceux dont un sous-titre en a aussi : leur texte part avec lui.
    fn leaves(&self) -> Vec<u16> {
        let leaf = |(n, node): (u16, &Node)| {
            let mut below = self.nodes.iter().skip(usize::from(n) + 1).take_while(|below| below.level > node.level);
            (!node.blocks.is_empty() && below.all(|below| below.blocks.is_empty())).then_some(n)
        };
        (0..).zip(&self.nodes).filter_map(leaf).collect()
    }
}
