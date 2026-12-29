//! Lecture d'un email mis en page (lettre d'information, reçu, notification ; P1-T23c, EMAIL §5) : titres, paragraphes,
//! listes et liens tirés du HTML **nettoyé**, au lieu de sa version texte, pleine d'adresses de suivi.
//!
//! Aucun HTML reçu n'entre dans la page : le résultat est fait de [`Block`], que l'écran échappe comme tout texte. Un lien
//! reçu garde son libellé en texte simple ; seul le nom du site où il mène, écrit par nous, est cliquable.

use domain::richtext::{self, Block, Inline, Line, site};

use crate::html::without_bidi_controls;

/// Une cellule qui suit une ligne plus longue, ou une cellule de plusieurs lignes, commence sa propre ligne ; sinon elle la continue
/// (« Total 12 € », petits liens côte à côte). En caractères.
const CELL_JOIN_MAX_CHARS: usize = 40;

/// Les blocs de `html`, sorti de [`crate::html::sanitize`]. Calcul linéaire, sans récursion. Sans `links` (message signalé
/// par un avertissement), le site d'un lien est écrit sans être cliquable.
#[must_use]
pub fn blocks(html: &str, links: bool) -> Vec<Block> {
    let mut letter = Letter { links, ..Letter::default() };
    let mut rest = html;
    while let Some((text, tail)) = rest.split_once('<') {
        letter.text(&unescaped(text));
        // Le HTML nettoyé écrit chaque valeur entre guillemets doubles : un `>` peut s'y trouver.
        let mut quoted = false;
        let end = tail.find(|c| {
            quoted ^= c == '"';
            c == '>' && !quoted
        });
        let Some((tag, after)) = end.and_then(|end| tail.split_at_checked(end)) else {
            rest = "";
            break;
        };
        letter.tag(tag);
        rest = after.strip_prefix('>').unwrap_or_default();
    }
    letter.text(&unescaped(rest));
    letter.close_link();
    letter.end_item();
    letter.out
}

/// Les seules entités que le nettoyage écrit, sans contrôle bidirectionnel (un email rangé avant leur retrait complet peut en
/// porter). `&amp;` en dernier : `&amp;lt;` est le texte `&lt;`.
fn unescaped(text: &str) -> String {
    let text = without_bidi_controls(text);
    text.replace("&nbsp;", " ").replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let mut parts = tag.split('"');
    while let (Some(before), Some(value)) = (parts.next(), parts.next()) {
        if before.split_whitespace().next_back().and_then(|word| word.strip_suffix('=')) == Some(name) {
            return Some(unescaped(value));
        }
    }
    None
}

/// Caractère sans dessin : les lettres d'information en remplissent leur amorce pour vider l'aperçu des messageries.
fn invisible(c: char) -> bool {
    matches!(c, '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{2060}'..='\u{2064}' | '\u{FEFF}')
}

/// Une adresse écrite par nous dans un texte : isolée, elle se lit de gauche à droite même dans une phrase en arabe.
fn apart(address: &str) -> String {
    format!("\u{2066}{address}\u{2069}")
}

/// `url` sous la forme que `site` lit : schéma en minuscules, apostrophe encodée.
fn normal(url: &str) -> String {
    let url = url.trim();
    let scheme =
        ["https://", "http://"].into_iter().find(|s| url.get(..s.len()).is_some_and(|u| u.eq_ignore_ascii_case(s)));
    let rest = scheme.and_then(|s| url.get(s.len()..)).unwrap_or(url);
    format!("{}{}", scheme.unwrap_or_default(), rest.replace('\'', "%27"))
}

/// Le nom de fichier qu'une messagerie donne à un logo ne décrit rien.
fn file_name(alt: &str) -> bool {
    let alt = alt.to_ascii_lowercase();
    !alt.contains(' ') && [".png", ".jpg", ".jpeg", ".gif"].iter().any(|end| alt.ends_with(end))
}

#[derive(Default)]
struct Link {
    url: String,
    label: String,
    strong: bool,
    /// Une espace est due avant le libellé.
    gap: bool,
}

#[derive(Default)]
struct Letter {
    links: bool,
    out: Vec<Block>,
    /// Lignes finies du paragraphe en cours.
    lines: Vec<Line>,
    line: Line,
    line_chars: usize,
    /// Une espace est due avant le mot suivant.
    gap: bool,
    /// Une cellule vient de s'ouvrir.
    cell: bool,
    /// Lignes finies du paragraphe au début de la dernière cellule écrite.
    cell_lines: usize,
    strong: usize,
    link: Option<Link>,
    /// Le tableau en cours a des titres de colonnes : une cellule vide s'y voit, sinon les suivantes changeraient de colonne.
    headed: bool,
    /// Listes ouvertes : le rang de la liste si elle est numérotée, et le numéro du dernier élément.
    lists: Vec<(Option<usize>, usize)>,
    /// Listes numérotées vues.
    numbered: usize,
    /// Liste du dernier bloc `Numbered`.
    last_numbered: usize,
    /// Élément de liste ouvert : sa liste et son numéro, ou `None` pour une puce.
    item: Option<Option<(usize, usize)>>,
}

impl Letter {
    fn text(&mut self, text: &str) {
        self.gap |= text.starts_with(char::is_whitespace);
        for (at, word) in text.split_whitespace().filter(|word| !word.chars().all(invisible)).enumerate() {
            self.gap |= at > 0;
            self.word(word);
        }
        self.gap |= text.ends_with(char::is_whitespace);
    }

    fn word(&mut self, word: &str) {
        let strong = self.strong > 0;
        if let Some(link) = &mut self.link {
            let gap = std::mem::take(&mut self.gap);
            if link.label.is_empty() {
                link.gap |= gap;
            } else if gap {
                link.label.push(' ');
            }
            link.label.push_str(word);
            link.strong |= strong;
        } else if word.contains("://") {
            // Adresse écrite en toutes lettres : mêmes règles que dans un email en texte.
            self.place(false);
            for part in richtext::blocks(word)
                .into_iter()
                .flat_map(|(Block::Paragraph(l) | Block::Bullets(l) | Block::Numbered(l))| l)
                .flatten()
            {
                match part {
                    Inline::Link(url) => self.push(Inline::Link(url)),
                    Inline::Text(text) | Inline::Bold(text) | Inline::Named { label: text, .. } => {
                        self.put(&text, strong)
                    }
                }
            }
        } else {
            self.put(word, strong);
        }
    }

    fn push(&mut self, link: Inline) {
        if let Inline::Link(label) | Inline::Named { label, .. } = &link {
            self.line_chars += label.chars().count();
        }
        self.line.push(link);
    }

    /// Ajoute `text` à la ligne, après l'espace ou le retour à la ligne dû.
    fn put(&mut self, text: &str, strong: bool) {
        self.place(strong);
        self.line_chars += text.chars().count();
        match self.line.last_mut() {
            Some(Inline::Bold(last)) if strong => last.push_str(text),
            Some(Inline::Text(last)) if !strong => last.push_str(text),
            _ if strong => self.line.push(Inline::Bold(text.to_owned())),
            _ => self.line.push(Inline::Text(text.to_owned())),
        }
    }

    /// L'espace ou le retour à la ligne dû ; l'espace n'est en gras qu'entre deux mots en gras.
    fn place(&mut self, strong: bool) {
        if std::mem::take(&mut self.cell) {
            // La cellule d'avant a plusieurs lignes : « titre, valeur » dans chaque colonne (reçu).
            if self.line_chars > CELL_JOIN_MAX_CHARS || self.lines.len() > self.cell_lines {
                self.end_line();
            } else {
                self.gap = true;
            }
            self.cell_lines = self.lines.len();
        }
        if std::mem::take(&mut self.gap) && !self.line.is_empty() {
            self.line_chars += 1;
            match self.line.last_mut() {
                Some(Inline::Bold(last)) if strong => last.push(' '),
                Some(Inline::Text(last)) => last.push(' '),
                _ => self.line.push(Inline::Text(" ".to_owned())),
            }
        }
    }

    fn end_line(&mut self) {
        // Un élément de liste tient sur une ligne.
        if self.item.is_some() || self.link.is_some() {
            self.gap = true;
            return;
        }
        self.gap = false;
        self.line_chars = 0;
        if !self.line.is_empty() {
            self.lines.push(std::mem::take(&mut self.line));
        }
    }

    fn end_paragraph(&mut self) {
        self.end_line();
        if self.item.is_none() && self.link.is_none() && !self.lines.is_empty() {
            self.cell_lines = 0;
            self.out.push(Block::Paragraph(std::mem::take(&mut self.lines)));
        }
    }

    fn end_item(&mut self) {
        // Un lien ouvert autour d'une liste : tout est dans son libellé.
        if self.link.is_some() {
            self.gap = true;
            return;
        }
        let Some(number) = self.item.take() else { return self.end_paragraph() };
        (self.gap, self.line_chars) = (false, 0);
        let mut line = std::mem::take(&mut self.line);
        if line.is_empty() {
            return;
        }
        match (self.out.last_mut(), number) {
            (Some(Block::Bullets(items)), None) => items.push(line),
            (_, None) => self.out.push(Block::Bullets(vec![line])),
            (Some(Block::Numbered(items)), Some((list, n))) if self.last_numbered == list && items.len() + 1 == n => {
                items.push(line);
            }
            (_, Some((list, 1))) => {
                self.last_numbered = list;
                self.out.push(Block::Numbered(vec![line]));
            }
            // Suite d'une liste coupée par autre chose : l'écran renuméroterait depuis 1.
            (_, Some((_, n))) => {
                line.insert(0, Inline::Text(format!("{n}. ")));
                self.out.push(Block::Paragraph(vec![line]));
            }
        }
    }

    /// Le libellé en texte, puis le site : jamais un libellé cliquable, il pourrait annoncer une autre destination.
    fn close_link(&mut self) {
        let Some(Link { url, label, strong, gap }) = self.link.take() else { return };
        if label.is_empty() {
            self.gap |= gap;
            return;
        }
        // Celle qui suit le lien attend qu'il soit écrit.
        let after = std::mem::replace(&mut self.gap, gap);
        let url = normal(&url);
        let Some(site) = site(&url) else {
            self.put(&label, strong);
            // Un `mailto:` et une adresse trompeuse se lisent en entier, ils ne s'ouvrent pas : l'agent répond depuis l'outil.
            let address = url.strip_prefix("mailto:").and_then(|to| to.split('?').next()).unwrap_or(&url);
            if !address.is_empty() && label != address {
                self.put(&format!(" ({})", apart(address)), false);
            }
            self.gap = after;
            return;
        };
        if label == url {
            self.place(false);
            self.push(Inline::Link(url));
            self.gap = after;
            return;
        }
        let bare = label.trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/');
        if bare.eq_ignore_ascii_case(site) {
            self.place(false);
        } else {
            self.put(&label, strong);
            self.put(" ", false);
        }
        if self.links {
            self.push(Inline::Named { label: site.to_owned(), url: url.clone() });
        } else {
            self.put(&apart(site), false);
        }
        self.gap = after;
    }

    fn tag(&mut self, tag: &str) {
        let (closes, tag) = tag.strip_prefix('/').map_or((false, tag), |tag| (true, tag));
        match tag.split([' ', '/']).next().unwrap_or_default() {
            "a" => {
                self.close_link();
                if !closes && let Some(url) = attribute(tag, "href") {
                    self.link = Some(Link { url, ..Link::default() });
                }
            }
            "img" => {
                if let Some(alt) = attribute(tag, "alt").filter(|alt| !file_name(alt)) {
                    self.gap = true;
                    self.text(&alt);
                    self.gap = true;
                }
            }
            "b" | "strong" => self.weigh(closes),
            // Un horaire barré ne doit pas se lire comme valable : `~5 h 40~`, comme dans les messageries.
            "s" | "del" => {
                let after = if closes { std::mem::take(&mut self.gap) } else { false };
                self.word("~");
                self.gap = after;
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.end_paragraph();
                self.weigh(closes);
            }
            "th" | "td" => {
                if tag.starts_with("th") {
                    self.weigh(closes);
                    self.headed = true;
                }
                if closes && self.cell && self.headed {
                    self.word("–");
                }
                self.gap = true;
                self.cell |= self.link.is_none();
            }
            "br" if self.line.is_empty() => self.end_paragraph(),
            "br" | "div" | "center" | "dt" | "dd" => self.end_line(),
            "table" => {
                self.end_paragraph();
                self.headed = false;
            }
            "p" | "tr" | "caption" | "dl" | "blockquote" | "hr" | "pre" => self.end_paragraph(),
            "ul" | "ol" => {
                self.end_item();
                if closes {
                    self.lists.pop();
                } else {
                    self.numbered += 1;
                    self.lists.push((tag.starts_with("ol").then_some(self.numbered), 0));
                }
            }
            "li" => {
                self.end_item();
                if !closes && self.link.is_none() {
                    self.item = Some(match self.lists.last_mut() {
                        Some((Some(list), number)) => {
                            *number += 1;
                            Some((*list, *number))
                        }
                        _ => None,
                    });
                }
            }
            _ => {}
        }
    }

    fn weigh(&mut self, closes: bool) {
        self.strong = if closes { self.strong.saturating_sub(1) } else { self.strong + 1 };
    }
}
