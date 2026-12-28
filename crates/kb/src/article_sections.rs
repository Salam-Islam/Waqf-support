//! Un article découpé pour l'IA (P6-T2b2, ADR 0025 §2) : entier s'il est court, sinon une fiche par section. Une section va
//! d'un titre au suivant (niveaux 1 à 3) et part entière ou pas du tout, avec les textes d'introduction au-dessus d'elle et tous
//! les encadrés (citations) de l'article, dans leur ordre : un avertissement écrit ailleurs reste vrai.
//!
//! Une image devient son texte de remplacement, un lien interne ou refusé son libellé : le modèle n'en ferait rien, et une
//! réponse qui les recopierait serait bloquée (V4).

use std::ops::Range;
use std::slice;

use domain::article::{ArticleBody, displayable};
use domain::limits;
use domain::source::ArticlePart;
use pulldown_cmark::{Event, HeadingLevel, LinkType, Parser, Tag};

use crate::article_html::too_deep;

/// Un titre et le texte qui le suit, jusqu'au titre suivant. Le premier, sans titre, est l'introduction de l'article.
struct Node {
    level: u8,
    heading: String,
    content: Range<usize>,
}

/// Une image ou un lien à remplacer par ses mots.
struct Swap {
    at: Range<usize>,
    words: String,
}

/// Plan d'un article.
pub struct Outline {
    body: String,
    nodes: Vec<Node>,
    boxes: Vec<Range<usize>>,
    swaps: Vec<Swap>,
}

/// Fiches d'un article : numéro de la section (`None` : l'article entier) et son texte.
pub type Parts = Vec<(Option<u16>, ArticlePart)>;

fn one_line(words: &str) -> String {
    let shown: String = words.chars().filter(|c| displayable(*c)).collect();
    shown.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Les mots qui remplacent cet élément : `Some(true)` pour une image, `Some(false)` pour un lien, `None` s'il reste écrit tel quel.
fn swapped(tag: &Tag<'_>) -> Option<bool> {
    match tag {
        Tag::Image { .. } => Some(true),
        Tag::Link { link_type: LinkType::Autolink | LinkType::Email, .. } => None,
        // Un lien par référence perdrait son adresse, écrite ailleurs dans l'article.
        Tag::Link { link_type: LinkType::Inline, dest_url, .. } if dest_url.starts_with("https://") => None,
        Tag::Link { .. } => Some(false),
        _ => None,
    }
}

impl Outline {
    /// `None` : trop imbriqué pour être lu, comme pour `article_html::render`.
    #[must_use]
    pub fn read(body: &ArticleBody) -> Option<Self> {
        let body = body.as_str();
        if too_deep(body) {
            return None;
        }
        let mut nodes = vec![Node { level: 0, heading: String::new(), content: 0..body.len() }];
        let (mut boxes, mut swaps): (Vec<Range<usize>>, Vec<Swap>) = (Vec::new(), Vec::new());
        let mut depth = 0_usize;
        // Profondeur du titre en cours, et de l'élément à remplacer.
        let (mut heading, mut swap): (Option<usize>, Option<usize>) = (None, None);
        for (event, at) in Parser::new(body).into_offset_iter() {
            match event {
                Event::Start(tag) => {
                    match &tag {
                        Tag::Heading { level, .. } if depth == 0 && *level <= HeadingLevel::H3 => {
                            if let Some(before) = nodes.last_mut() {
                                before.content.end = at.start;
                            }
                            nodes.push(Node {
                                level: *level as u8,
                                heading: String::new(),
                                content: at.end..body.len(),
                            });
                            heading = Some(depth);
                        }
                        Tag::BlockQuote(_) if depth == 0 => boxes.push(at.clone()),
                        _ => {}
                    }
                    if swap.is_none()
                        && let Some(image) = swapped(&tag)
                    {
                        swaps.push(Swap { at, words: if image { "image : ".to_owned() } else { String::new() } });
                        swap = Some(depth);
                    }
                    depth += 1;
                }
                Event::End(_) => {
                    depth = depth.saturating_sub(1);
                    heading = heading.filter(|opened| *opened != depth);
                    swap = swap.filter(|opened| *opened != depth);
                }
                Event::Text(words) | Event::Code(words) | Event::InlineHtml(words) => {
                    if let (Some(_), Some(node)) = (heading, nodes.last_mut()) {
                        node.heading.push_str(&words);
                    }
                    if let (Some(_), Some(swap)) = (swap, swaps.last_mut()) {
                        swap.words.push_str(&words);
                    }
                }
                Event::SoftBreak | Event::HardBreak => {
                    if let (Some(_), Some(node)) = (heading, nodes.last_mut()) {
                        node.heading.push(' ');
                    }
                    if let (Some(_), Some(swap)) = (swap, swaps.last_mut()) {
                        swap.words.push(' ');
                    }
                }
                _ => {}
            }
        }
        for swap in &mut swaps {
            swap.words = one_line(&swap.words);
            if swap.words.starts_with("image :") {
                swap.words = format!("({})", swap.words);
            }
        }
        for node in &mut nodes {
            node.heading = one_line(&node.heading);
        }
        Some(Self { body: body.to_owned(), nodes, boxes, swaps })
    }

    /// Les fiches de l'article, et combien de morceaux sont trop longs pour en être une.
    #[must_use]
    pub fn parts(&self) -> (Parts, usize) {
        let short = self
            .part(None)
            .filter(|p| self.nodes.len() == 1 || p.text.chars().count() <= limits::AI_ARTICLE_WHOLE_MAX_CHARS);
        if let Some(whole) = short {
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

    /// L'article entier ou une de ses sections ; `None` : elle n'existe pas, est vide, ou dépasse `AI_SECTION_MAX_CHARS`.
    #[must_use]
    pub fn part(&self, section: Option<u16>) -> Option<ArticlePart> {
        let Some(number) = section else {
            let text = self.join(&[Range { start: 0, end: self.body.len() }])?;
            return Some(ArticlePart { heading: String::new(), own: text.clone(), text });
        };
        if !self.leaves().contains(&number) {
            return None;
        }
        let number = usize::from(number);
        let node = self.nodes.get(number)?;
        // Les titres au-dessus : chacun est le dernier d'un niveau plus haut que le suivant.
        let mut path = vec![node];
        for above in self.nodes.iter().take(number).rev() {
            if path.last().is_some_and(|below| above.level < below.level) {
                path.push(above);
            }
        }
        path.reverse();
        let mut pieces: Vec<Range<usize>> = path.iter().map(|node| node.content.clone()).collect();
        let outside = |one: &&Range<usize>| !pieces.iter().any(|p| p.start <= one.start && one.end <= p.end);
        let outside: Vec<Range<usize>> = self.boxes.iter().filter(outside).cloned().collect();
        pieces.extend(outside);
        pieces.sort_by_key(|piece| piece.start);
        let headings: Vec<&str> = path.iter().map(|node| node.heading.as_str()).filter(|h| !h.is_empty()).collect();
        Some(ArticlePart {
            heading: headings.join(" › "),
            own: self.join(slice::from_ref(&node.content))?,
            text: self.join(&pieces)?,
        })
    }

    /// Mêmes titres, aux mêmes niveaux : la section `n` de l'un traduit la section `n` de l'autre.
    #[must_use]
    pub fn same_shape(&self, other: &Self) -> bool {
        self.nodes.iter().map(|node| node.level).eq(other.nodes.iter().map(|node| node.level))
    }

    /// Titres sans sous-titre et avec du texte. Un texte au-dessus de sous-titres part avec chacun d'eux.
    fn leaves(&self) -> Vec<u16> {
        let after = self.nodes.iter().skip(1).map(|node| node.level).chain([0]);
        let last = |(_, (node, next)): &(u16, (&Node, u8))| {
            let written = self.body.get(node.content.clone()).is_some_and(|text| !text.trim().is_empty());
            *next <= node.level && written
        };
        (0..).zip(self.nodes.iter().zip(after)).filter(last).map(|(number, _)| number).collect()
    }

    /// Ces morceaux, images et liens remplacés ; `None` : rien, ou trop long. La taille est comptée avant toute copie.
    fn join(&self, pieces: &[Range<usize>]) -> Option<String> {
        let bytes: usize = pieces.iter().map(ExactSizeIterator::len).sum();
        if bytes > 4 * limits::AI_SECTION_MAX_CHARS {
            return None;
        }
        let mut texts = Vec::new();
        for piece in pieces {
            let (mut text, mut from) = (String::new(), piece.start);
            for swap in self.swaps.iter().filter(|swap| piece.start <= swap.at.start && swap.at.end <= piece.end) {
                text.push_str(self.body.get(from..swap.at.start)?);
                text.push_str(&swap.words);
                from = swap.at.end;
            }
            text.push_str(self.body.get(from..piece.end)?);
            let text = text.trim_matches('\n').trim_end();
            if !text.is_empty() {
                texts.push(text.to_owned());
            }
        }
        let text = texts.join("\n\n");
        (!text.is_empty() && text.chars().count() <= limits::AI_SECTION_MAX_CHARS).then_some(text)
    }
}
