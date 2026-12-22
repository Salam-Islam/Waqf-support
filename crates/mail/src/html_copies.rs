//! Majorant de ce que l'analyse HTML5 recopie (audit du 22 déc. 2026, E2). La norme fait rouvrir dans chaque nouveau
//! bloc les balises de mise en forme (`<b>`, `<a>`, `<font>`…) restées ouvertes : `n` balises puis `n` paragraphes
//! donnent `n²` éléments, donc quelques Kio de HTML peuvent épuiser la mémoire. Ce module lit le HTML une fois, sans
//! construire d'arbre, et rend un nombre d'octets jamais inférieur à la mémoire prise par ces copies. Il majore aussi
//! ce qui coûte un temps au carré : attributs d'une balise, éléments ouverts les uns dans les autres.
//!
//! Compter « ouvertes moins fermées » ne suffit pas : un `</b>` dans un commentaire, un attribut, un script ou une
//! cellule de tableau, ou après 8 blocs, ne ferme rien. La règle est inversée : une balise de mise en forme est supposée
//! ouverte **jusqu'à la fin du document**, sauf si sa fermeture est certaine, c'est-à-dire si tout ce qui la sépare de
//! sa balise fermante est exactement équilibré (chaque élément ouvert y est fermé, dans l'ordre). Alors, quel que soit
//! l'état de l'analyse avant elle, il ne reste ni bloc, ni cellule de tableau au-dessus d'elle, et la norme la retire.
//! Au premier déséquilibre, tout ce qui est ouvert à cet endroit est compté jusqu'à la fin. Trop compter ne coûte que
//! la mise en forme : le texte de l'email s'affiche. Vérifié contre l'analyseur réel par
//! `prop_p1_t6_copies_never_underestimated`.

use std::collections::HashMap;

use domain::limits;

use crate::html_nest::{IDENTICAL_KEPT, Nest};

/// Mémoire d'un élément recopié (nœud de l'arbre, place chez son parent, balises écrites), arrondie au-dessus.
const ELEMENT_BYTES: usize = 384;
/// Mémoire d'un attribut recopié : son nom et sa valeur dans l'arbre, plus ses guillemets écrits.
const ATTRIBUTE_BYTES: usize = 64;
/// Un caractère écrit `&quot;` ou `&amp;` prend jusqu'à 6 octets.
const ESCAPED_BYTES: usize = 5;
/// Une fermeture mal placée (« adoption agency ») recommence au plus 8 fois, et recopie chaque fois une balise au plus.
const ADOPTION_ROUNDS: usize = 8;

const FORMATTING: [&str; 14] =
    ["a", "nobr", "b", "big", "code", "em", "font", "i", "s", "small", "strike", "strong", "tt", "u"];
/// `<a>` et `<nobr>` ne s'imbriquent pas : en ouvrir un ferme de force le précédent (les deux premiers de `FORMATTING`).
const NEVER_NESTED: usize = 2;
/// Ignorées par l'analyse d'un fragment.
const IGNORED: [&str; 5] = ["html", "head", "body", "frameset", "frame"];
const VOID: [&str; 18] = [
    "area", "base", "basefont", "bgsound", "br", "embed", "hr", "image", "img", "input", "keygen", "link", "meta",
    "param", "source", "track", "wbr", "col",
];
/// Le contenu est du texte jusqu'à la balise fermante.
const RAW: [&str; 9] = ["script", "style", "title", "textarea", "xmp", "iframe", "noembed", "noframes", "noscript"];
/// À partir d'elles, l'équilibre ne prouve plus rien : `object` et consorts cachent la mise en forme déjà ouverte à sa
/// balise fermante ; dans `svg` et `math`, d'autres règles s'appliquent.
const OPAQUE: [&str; 8] = ["applet", "marquee", "object", "template", "select", "plaintext", "svg", "math"];

/// Quand on ne sait plus où commencent les balises : attributs au plus dans toute la suite.
const UNSURE_ATTRIBUTES: usize = 8_192;

/// Où se trouve un élément par rapport au tableau ouvert le plus proche.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// Hors de tout tableau, ou dans une cellule ou une légende.
    Flow,
    /// Dans un tableau, hors d'une cellule.
    Table,
}

struct Open<'a> {
    name: &'a str,
    place: Place,
    whole: &'a str,
    /// Balise de mise en forme : son rang dans `FORMATTING`, et ce que coûte une copie.
    formatting: Option<(usize, usize)>,
    /// Valeur de `Copies::doubts` à l'ouverture.
    doubts: u32,
}

/// Une balise lue : nom, balise fermante, coût d'une copie, et ce qui la suit.
struct Tag<'a> {
    name: &'a str,
    closing: bool,
    cost: usize,
    /// La balise entière : deux balises de même texte sont identiques pour la norme.
    whole: &'a str,
    rest: &'a str,
}

fn is_space(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | b'\r' | b'\x0C' | b' ')
}

/// Lit la balise au début de `html` (`<` puis une lettre, ou `</` puis une lettre), comme la norme : un `>` entre
/// guillemets n'en est pas la fin. `None` si elle n'est jamais fermée : l'analyse l'ignore, avec tout ce qui suit, mais
/// lit quand même ses attributs, dont le nombre est rendu dans tous les cas.
fn read_tag(html: &str) -> (Option<Tag<'_>>, usize) {
    #[derive(Clone, Copy)]
    enum At {
        Name,
        BeforeAttribute,
        Attribute,
        AfterAttribute,
        BeforeValue,
        Quoted(u8),
        Unquoted,
    }
    let closing = html.starts_with("</");
    let start = if closing { 2 } else { 1 };
    let (mut at, mut attributes, mut escaped, mut name_end) = (At::Name, 0_usize, 0_usize, None);
    for (i, byte) in html.bytes().enumerate().skip(start) {
        // `0xA0` : fin d'une espace insécable en UTF-8, écrite `&nbsp;`.
        if matches!(byte, b'"' | b'&' | b'<' | b'>' | 0xA0) {
            escaped += 1;
        }
        if name_end.is_none() && (is_space(byte) || matches!(byte, b'/' | b'>')) {
            name_end = Some(i);
        }
        at = match (at, byte) {
            (At::Quoted(quote), b) if b == quote => At::BeforeAttribute,
            (At::Quoted(quote), _) => At::Quoted(quote),
            (_, b'>') => {
                let cost = ELEMENT_BYTES
                    .saturating_add(attributes.saturating_mul(ATTRIBUTE_BYTES))
                    .saturating_add(i.saturating_add(escaped.saturating_mul(ESCAPED_BYTES)));
                let name = name_end.and_then(|end| html.get(start..end));
                let tag = html.split_at_checked(i + 1).zip(name).map(|((whole, rest), name)| Tag {
                    name,
                    closing,
                    cost,
                    whole,
                    rest,
                });
                return (tag, attributes);
            }
            (At::BeforeValue, b'"' | b'\'') => At::Quoted(byte),
            (At::BeforeValue, b) if is_space(b) => At::BeforeValue,
            (At::BeforeValue, _) => At::Unquoted,
            (At::Unquoted, b) if !is_space(b) => At::Unquoted,
            (At::Name, b) if !is_space(b) && b != b'/' => At::Name,
            (At::Attribute | At::AfterAttribute, b) if is_space(b) => At::AfterAttribute,
            (_, b) if is_space(b) || b == b'/' => At::BeforeAttribute,
            (At::Attribute | At::AfterAttribute, b'=') => At::BeforeValue,
            (At::Attribute, _) => At::Attribute,
            _ => {
                attributes += 1;
                At::Attribute
            }
        };
    }
    (None, attributes)
}

/// Ce qui suit le commentaire, le doctype ou l'instruction au début de `html` (`<!`, `<?`, ou `</` sans nom).
fn skip_markup(html: &str) -> Option<&str> {
    let Some(comment) = html.strip_prefix("<!--") else {
        return html.split_once('>').map(|(_, rest)| rest);
    };
    if let Some(rest) = comment.strip_prefix('>').or_else(|| comment.strip_prefix("->")) {
        return Some(rest);
    }
    // Une seule lecture : chercher `-->` puis `--!>` relirait tout le document à chaque commentaire.
    let closes =
        |at: &usize| comment.get(..*at).is_some_and(|before| before.ends_with("--") || before.ends_with("--!"));
    comment.get(comment.match_indices('>').map(|(at, _)| at).find(closes)? + 1..)
}

/// La balise fermante du contenu brut `name`, et ce qui la suit ; `None` si elle manque. `Err` : un `<script` à l'intérieur
/// d'un script peut déplacer cette fin, la suite n'est plus sûre.
fn skip_raw<'a>(html: &'a str, name: &str) -> Result<Option<&'a str>, ()> {
    let starts = |text: &str| text.get(..name.len()).is_some_and(|t| t.eq_ignore_ascii_case(name));
    for (at, _) in html.match_indices('<') {
        let after = html.get(at + 1..).unwrap_or_default();
        if name.eq_ignore_ascii_case("script") && starts(after) {
            return Err(());
        }
        let Some(end) = after.strip_prefix('/').filter(|end| starts(end)) else { continue };
        if end.as_bytes().get(name.len()).is_some_and(|b| is_space(*b) || matches!(b, b'/' | b'>')) {
            return Ok(html.get(at..));
        }
    }
    Ok(None)
}

#[derive(Default)]
struct Copies<'a> {
    /// Éléments ouverts dont la fermeture serait encore certaine.
    open: Vec<Open<'a>>,
    /// Coût d'une copie de toute la mise en forme qui peut encore être ouverte, et combien de chaque sorte.
    pending: usize,
    /// Combien de balises de même texte, parmi elles.
    identical: HashMap<&'a str, usize>,
    held: [u32; FORMATTING.len()],
    /// Ouvertes dans `open`, par sorte.
    nested: [u32; FORMATTING.len()],
    /// Événements après lesquels une balise ouverte a pu être retirée avant sa fermeture : celle-ci agira alors sur une
    /// autre balise du même nom, et peut recopier.
    doubts: u32,
    opaque: bool,
    total: usize,
    nest: Nest<'a>,
    depth: usize,
    /// Le plus grand nombre d'attributs d'une balise.
    attributes: usize,
}

impl<'a> Copies<'a> {
    fn charge(&mut self, times: usize) {
        self.total = self.total.saturating_add(self.pending.saturating_mul(times));
    }

    /// Un déséquilibre : la mise en forme ouverte ici reste comptée jusqu'à la fin.
    fn unbalanced(&mut self) {
        self.open.clear();
        self.nested = [0; FORMATTING.len()];
    }

    fn start(&mut self, tag: &Tag<'a>) {
        let is = |names: &[&str]| names.iter().any(|name| name.eq_ignore_ascii_case(tag.name));
        // Toute balise ouvrante rouvre au plus une fois ce qui était fermé de force.
        self.charge(1);
        if is(&OPAQUE) {
            self.opaque = true;
            self.unbalanced();
        }
        let parent = self.open.last();
        let place = parent.map_or(Place::Flow, |p| p.place);
        let within = |names: &[&str]| parent.is_some_and(|p| names.iter().any(|n| n.eq_ignore_ascii_case(p.name)));
        let (place, orderly) = if is(&["table"]) {
            (Place::Table, place == Place::Flow)
        } else if is(&["td", "th"]) {
            (Place::Flow, within(&["tr", "tbody", "thead", "tfoot", "table"]))
        } else if is(&["tr"]) {
            (Place::Table, within(&["tbody", "thead", "tfoot", "table"]))
        } else if is(&["tbody", "thead", "tfoot", "colgroup"]) {
            (Place::Table, within(&["table"]))
        } else if is(&["caption"]) {
            (Place::Flow, within(&["table"]))
        } else if is(&["col"]) {
            (place, within(&["table", "colgroup"]))
        } else {
            (place, true)
        };
        // Une partie de tableau hors de sa place ferme d'office des éléments qui l'entourent.
        if !orderly {
            self.doubts = self.doubts.saturating_add(1);
        }
        let formatting = FORMATTING.iter().position(|name| name.eq_ignore_ascii_case(tag.name));
        if let Some(kind) = formatting {
            self.start_formatting(kind);
            self.nest.formatting(tag.whole, !self.opaque);
            let identical = self.identical.entry(tag.whole).or_default();
            *identical += 1;
            if *identical <= IDENTICAL_KEPT {
                self.pending = self.pending.saturating_add(tag.cost);
            }
            if let Some(held) = self.held.get_mut(kind) {
                *held = held.saturating_add(1);
            }
        }
        if self.opaque {
            self.nest.start_opaque(tag.name);
        } else if is(&["hr"]) {
            self.nest.close_paragraph();
        } else if is(&["col"]) {
            self.nest.doubt();
        } else if is(&VOID) {
            self.nest.text();
        } else if !is(&IGNORED) {
            self.nest.start(tag.name);
        }
        self.depth = self.depth.max(self.nest.depth());
        if self.opaque || is(&VOID) || is(&IGNORED) {
            return;
        }
        if let Some(nested) = formatting.and_then(|kind| self.nested.get_mut(kind)) {
            *nested = nested.saturating_add(1);
        }
        let formatting = formatting.map(|kind| (kind, tag.cost));
        self.open.push(Open { name: tag.name, whole: tag.whole, place, formatting, doubts: self.doubts });
    }

    fn start_formatting(&mut self, kind: usize) {
        let count = |counts: &[u32; FORMATTING.len()]| counts.get(kind).copied().unwrap_or(0);
        if kind < NEVER_NESTED && count(&self.held) > 0 {
            // Ferme de force la précédente, en réorganisant ce qui est ouvert entre les deux.
            self.charge(ADOPTION_ROUNDS + 1);
            self.doubts = self.doubts.saturating_add(1);
            if count(&self.nested) > 0 {
                self.unbalanced();
            }
        }
        if count(&self.nested) >= 3 {
            // Peut-être la quatrième identique : la première est alors oubliée.
            self.doubts = self.doubts.saturating_add(1);
        }
    }

    fn end(&mut self, tag: &Tag<'a>) {
        let is = |names: &[&str]| names.iter().any(|name| name.eq_ignore_ascii_case(tag.name));
        if is(&["br"]) {
            // `</br>` se lit `<br>`.
            self.nest.text();
            return self.charge(1);
        }
        if is(&VOID) || is(&IGNORED) {
            return;
        }
        if !self.opaque {
            self.nest.end(tag.name);
        }
        let formatting = is(&FORMATTING);
        let Some(closed) = self.open.pop_if(|open| open.name.eq_ignore_ascii_case(tag.name)) else {
            if formatting {
                self.charge(ADOPTION_ROUNDS);
            }
            return self.unbalanced();
        };
        let Some((kind, cost)) = closed.formatting else { return };
        if closed.doubts != self.doubts {
            self.charge(ADOPTION_ROUNDS);
        } else {
            self.nest.formatting_closed(closed.whole);
        }
        if let Some(identical) = self.identical.get_mut(closed.whole) {
            if *identical <= IDENTICAL_KEPT {
                self.pending = self.pending.saturating_sub(cost);
            }
            *identical = identical.saturating_sub(1);
        }
        for counts in [&mut self.held, &mut self.nested] {
            if let Some(count) = counts.get_mut(kind) {
                *count = count.saturating_sub(1);
            }
        }
    }

    /// Lit la balise au début de `html`.
    fn read(&mut self, html: &'a str) -> Option<Tag<'a>> {
        let (tag, attributes) = read_tag(html);
        self.attributes = self.attributes.max(attributes);
        tag
    }

    /// Fin du calcul quand on ne sait plus où commencent les balises de `rest` : chaque `<` y est supposé ouvrir une
    /// mise en forme jamais fermée, et déclencher la recopie la plus chère.
    fn give_up(&mut self, rest: &str) {
        let tags = rest.matches('<').count();
        // Un attribut suit toujours une espace, une barre ou un guillemet fermant.
        let attributes = rest.bytes().filter(|b| is_space(*b) || matches!(b, b'/' | b'"' | b'\'')).count();
        self.pending = self
            .pending
            .saturating_add(tags.saturating_mul(ELEMENT_BYTES))
            .saturating_add(attributes.saturating_mul(ATTRIBUTE_BYTES))
            .saturating_add(rest.len().saturating_mul(1 + ESCAPED_BYTES));
        self.charge(tags.saturating_mul(ADOPTION_ROUNDS + 3).saturating_add(1));
        self.depth = self.depth.max(self.nest.depth().saturating_add(tags));
        if attributes > UNSURE_ATTRIBUTES {
            self.attributes = self.attributes.max(attributes);
        }
    }

    fn read_all(&mut self, html: &'a str) {
        let mut rest = html;
        while let Some(at) = rest.find('<') {
            let (text, markup) = rest.split_at_checked(at).unwrap_or((rest, ""));
            if !text.is_empty() {
                self.charge(1);
                self.nest.text();
            }
            // Refusé de toute façon : la suite ne coûte plus rien.
            if self.total > limits::EMAIL_HTML_MAX_COPIED_KIB * 1024 || self.depth > limits::EMAIL_HTML_MAX_DEPTH {
                return;
            }
            let mut next = markup.bytes().skip(1);
            let (first, second) = (next.next().unwrap_or(0), next.next().unwrap_or(0));
            let named = first.is_ascii_alphabetic() || (first == b'/' && second.is_ascii_alphabetic());
            if !named {
                // `<![CDATA[` ne se lit pas pareil dans `svg` et `math`.
                if self.opaque && markup.starts_with("<![") {
                    return self.give_up(rest);
                }
                let skipped = if matches!(first, b'!' | b'?' | b'/') { skip_markup(markup) } else { markup.get(1..) };
                let Some(after) = skipped else { return };
                if !matches!(first, b'!' | b'?' | b'/') {
                    self.nest.text();
                }
                rest = after;
                self.charge(1);
                continue;
            }
            let Some(tag) = self.read(markup) else { return };
            rest = tag.rest;
            if tag.closing {
                self.end(&tag);
            } else if RAW.iter().any(|name| name.eq_ignore_ascii_case(tag.name)) {
                self.charge(1);
                if tag.name.eq_ignore_ascii_case("xmp") {
                    self.nest.close_paragraph();
                    self.nest.text();
                }
                // Dans `svg`, un `<title>` est une balise comme une autre.
                if self.opaque {
                    return self.give_up(rest);
                }
                match skip_raw(rest, tag.name) {
                    Err(()) => return self.give_up(rest),
                    Ok(end) => match end.and_then(|end| self.read(end)) {
                        Some(end) => rest = end.rest,
                        None => return,
                    },
                }
            } else {
                self.start(&tag);
            }
        }
        if !rest.is_empty() {
            self.charge(1);
            self.nest.text();
            self.depth = self.depth.max(self.nest.depth());
        }
    }
}

/// Ce que l'analyse de `html` coûtera au plus. La lecture s'arrête dès qu'une limite de `domain::limits` est dépassée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cost {
    /// Mémoire, en octets, prise par les balises de mise en forme recopiées.
    pub copied_bytes: usize,
    /// Éléments ouverts les uns dans les autres, parties de tableau ajoutées par l'analyse comprises (`html_nest`).
    pub depth: usize,
    /// Attributs d'une même balise.
    pub attributes: usize,
}

/// Lit `html` une seule fois.
#[must_use]
pub fn cost(html: &str) -> Cost {
    let mut copies = Copies::default();
    copies.read_all(html);
    Cost { copied_bytes: copies.total, depth: copies.depth.max(copies.nest.depth()), attributes: copies.attributes }
}
