//! Mise en forme d'un texte brut (P1-T19) : paragraphes, listes et liens, calculés par nous à partir du texte seul.
//! Aucun balisage reçu n'est interprété : le résultat est une suite de blocs que chaque affichage (email envoyé,
//! écran de la demande) échappe puis habille. Un lien n'est reconnu que s'il est écrit en entier (`http://` ou
//! `https://`) et mène à un hôte en ASCII : son texte affiché est son adresse, il ne peut donc pas en montrer une autre.

use std::num::NonZeroUsize;

use crate::limits;

/// Un morceau de ligne : du texte, ou une adresse web écrite en entier. Dans un texte écrit par un agent seulement
/// (`authored_blocks`) : du gras, ou un lien qui porte un libellé.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    Text(String),
    Link(String),
    /// `**texte**`.
    Bold(String),
    /// `[libellé](https://adresse)` : le libellé ne ressemble jamais à une adresse.
    Named {
        label: String,
        url: String,
    },
}

/// Une ligne mise en forme.
pub type Line = Vec<Inline>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// Lignes consécutives, séparées à l'affichage par un retour à la ligne.
    Paragraph(Vec<Line>),
    /// Lignes qui commencent par `- `, `* ` ou `• `.
    Bullets(Vec<Line>),
    /// Lignes numérotées (`1. `, `2) `…) : la première porte le numéro 1, chacune le numéro suivant.
    Numbered(Vec<Line>),
}

/// Ces lignes ont-elles une lettre hors d'un lien ? Un lien s'affiche isolé (`<bdi>`) : `dir="auto"` ne le lit pas, et un
/// bloc fait de seuls liens s'alignerait toujours à gauche. `linked` faux : un libellé s'affiche comme du texte.
#[must_use]
pub fn has_direction(lines: &[Line], linked: bool) -> bool {
    lines.iter().flatten().any(|part| match part {
        Inline::Text(text) | Inline::Bold(text) => text.chars().any(char::is_alphabetic),
        Inline::Named { label, .. } => !linked && label.chars().any(char::is_alphabetic),
        Inline::Link(_) => false,
    })
}

/// Découpe un texte en morceaux `(numéro, texte)`, sans rien ajouter ni perdre : un numéro de téléphone écrit avec des
/// espaces (« +33 6 12 34 56 78 ») se lit à l'envers dans un texte arabe, et l'affichage l'isole de gauche à droite
/// (P1-T22x). Un numéro commence par `+` ou `0`, hors d'un mot ou d'une adresse, et compte 8 à 18 chiffres ; deux signes au plus séparent ses groupes.
#[must_use]
pub fn phones(text: &str) -> Vec<(bool, &str)> {
    let mut out = Vec::new();
    let (mut done, mut previous) = (0, None);
    for (start, c) in text.char_indices() {
        let free = previous.is_none_or(|p: char| !p.is_alphanumeric() && !"+/.-_=#".contains(p));
        previous = Some(c);
        if start < done || !free || !matches!(c, '+' | '0') {
            continue;
        }
        // Un seul chiffre de trop arrête la lecture : chaque départ lit un nombre borné de caractères.
        let (mut end, mut digits) = (start, usize::from(c == '0'));
        let (mut group, mut gap, mut spaced) = ((start, 0), 0_usize, false);
        for (at, next) in text.get(start..).unwrap_or_default().char_indices().skip(1) {
            if next.is_ascii_digit() {
                // Un numéro complet suivi d'un « 0 » après une espace : c'est le numéro suivant.
                if spaced && next == '0' && digits >= limits::PHONE_FULL_DIGITS {
                    break;
                }
                if gap > 0 {
                    group = (end, digits);
                }
                (end, digits, gap, spaced) = (start + at + 1, digits + 1, 0, false);
                if digits > limits::PHONE_MAX_DIGITS {
                    break;
                }
            } else if " .-()\u{a0}\u{202f}".contains(next) && gap < limits::PHONE_MAX_GAP {
                gap += 1;
                spaced |= next.is_whitespace();
            } else {
                // « 09:00 » ou « 24/7 » après un numéro : ce dernier groupe n'en fait pas partie.
                if gap == 0 && ":/".contains(next) {
                    (end, digits) = group;
                }
                break;
            }
        }
        if !(limits::PHONE_MIN_DIGITS..=limits::PHONE_MAX_DIGITS).contains(&digits) {
            continue;
        }
        // « (06) 12 » : la parenthèse ouvrante reste avec sa fermante.
        let piece = text.get(start..end).unwrap_or_default();
        let opened = text.get(done..start).unwrap_or_default().ends_with('(');
        let start = if opened && piece.matches(')').count() > piece.matches('(').count() { start - 1 } else { start };
        if start > done {
            out.push((false, text.get(done..start).unwrap_or_default()));
        }
        out.push((true, text.get(start..end).unwrap_or_default()));
        done = end;
    }
    if done < text.len() {
        out.push((false, text.get(done..).unwrap_or_default()));
    }
    out
}

/// Découpe un texte en blocs. Une ligne vide sépare deux paragraphes ; aucun caractère visible n'est perdu, sauf les
/// marques de liste (une liste numérotée s'affiche avec les numéros écrits : 1, 2, 3…).
#[must_use]
pub fn blocks(text: &str) -> Vec<Block> {
    blocks_of(text, Syntax::Received)
}

/// Comme `blocks`, pour un texte écrit par un agent (P1-T19c) : `**texte**` y devient du gras et
/// `[libellé](https://adresse)` un lien qui montre son libellé. Jamais pour un texte reçu ou cité : un libellé choisi
/// par un tiers pourrait cacher la destination.
#[must_use]
pub fn authored_blocks(text: &str) -> Vec<Block> {
    blocks_of(text, Syntax::Authored)
}

/// Le texte d'un agent pour la partie texte brut d'un email (P1-T19c) : le gras sans ses étoiles, un lien avec libellé
/// écrit « libellé (adresse) ». Lignes, marques de liste et espaces sont gardés tels quels.
#[must_use]
pub fn authored_plain(text: &str) -> String {
    let part = |inline: Inline| match inline {
        Inline::Text(s) | Inline::Link(s) | Inline::Bold(s) => s,
        Inline::Named { label, url } => format!("{label} ({url})"),
    };
    let line = |line: &str| inline(line, Syntax::Authored).into_iter().map(part).collect::<String>();
    text.split('\n').map(line).collect::<Vec<_>>().join("\n")
}

/// Une ligne d'un texte écrit par un agent, découpée comme `authored_blocks` la découpe (bibliothèque de réponses,
/// P1-T12) : rien n'est perdu, sauf les étoiles du gras.
#[must_use]
pub fn authored_line(line: &str) -> Line {
    inline(line, Syntax::Authored)
}

/// Qui a écrit le texte : seul celui d'un agent connaît le gras et le lien avec libellé.
#[derive(Clone, Copy)]
enum Syntax {
    Received,
    Authored,
}

fn blocks_of(text: &str, syntax: Syntax) -> Vec<Block> {
    let inline = |line: &str| inline(line, syntax);
    let mut out: Vec<Block> = Vec::new();
    // Une ligne vide ferme le paragraphe en cours.
    let mut open = false;
    for line in text.replace("\r\n", "\n").split(['\n', '\r']).map(str::trim) {
        if line.is_empty() {
            open = false;
            continue;
        }
        match (out.last_mut(), mark(line)) {
            // Une liste continue même après une ligne vide : on écrit souvent une étape par paragraphe.
            (Some(Block::Bullets(items)), Mark::Bullet(rest)) => items.push(inline(&rest)),
            // Seul le numéro attendu continue la liste : l'affichage ne renumérote jamais ce que l'agent a écrit.
            (Some(Block::Numbered(items)), Mark::Number(n, rest)) if n as usize == items.len() + 1 => {
                items.push(inline(&rest));
            }
            (_, Mark::Bullet(rest)) => out.push(Block::Bullets(vec![inline(&rest)])),
            (_, Mark::Number(1, rest)) => out.push(Block::Numbered(vec![inline(&rest)])),
            (Some(Block::Paragraph(lines)), _) if open => lines.push(inline(line)),
            _ => out.push(Block::Paragraph(vec![inline(line)])),
        }
        open = true;
    }
    out
}

enum Mark {
    None,
    Bullet(String),
    Number(u32, String),
}

/// Le texte d'un élément de liste, après sa marque : il en faut.
fn item(rest: &str) -> Option<String> {
    Some(rest.trim_start()).filter(|r| !r.is_empty()).map(str::to_owned)
}

/// La marque de liste d'une ligne déjà rognée : il faut une espace après la marque, puis du texte.
fn mark(line: &str) -> Mark {
    if let Some(rest) = ["- ", "* ", "• "].iter().find_map(|m| line.strip_prefix(m)).and_then(item) {
        return Mark::Bullet(rest);
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    let number = line.get(..digits).filter(|d| !d.starts_with('0')).and_then(|d| d.parse::<u32>().ok());
    let rest = line.get(digits..).and_then(|r| r.strip_prefix(". ").or_else(|| r.strip_prefix(") "))).and_then(item);
    match (number, rest) {
        (Some(number), Some(rest)) => Mark::Number(number, rest),
        _ => Mark::None,
    }
}

/// Ponctuation qui suit souvent une adresse sans en faire partie.
const TRAILING: [char; 14] = ['.', ',', ';', ':', '!', '?', ']', '»', '\'', '"', '…', '،', '؛', '؟'];
/// Caractères qui ne figurent jamais dans un lien reconnu : ils pourraient sortir d'un attribut, ou (invisibles,
/// marques de sens d'écriture) faire lire une autre adresse que celle qui est suivie.
const UNSAFE: [char; 25] = [
    '"', '<', '>', '\'', '`', '\\', '\u{00AD}', '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}',
    '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}',
    '\u{2069}', '\u{FEFF}', '\u{FFFC}',
];
/// Ponctuation lue au plus après une adresse de la longueur maximale, en caractères.
const TRAILING_MARGIN: usize = 64;

/// L'adresse sans la ponctuation qui la suit ; une parenthèse fermante n'est gardée que si elle en ferme une. Les
/// parenthèses sont comptées une seule fois : seules des fermantes sont ensuite retirées (`TRAILING` n'en a aucune).
fn without_trailing(token: &str) -> &str {
    let mut token = token.trim_end_matches(TRAILING);
    let mut unpaired = token.matches(')').count().saturating_sub(token.matches('(').count());
    while unpaired > 0 {
        let Some(shorter) = token.strip_suffix(')') else { break };
        token = shorter.trim_end_matches(TRAILING);
        unpaired -= 1;
    }
    token
}

/// Hôte d'un lien : lettres et chiffres ASCII, `-` et `.`, puis un port éventuel. Toute autre écriture pourrait se lire
/// comme un autre site : un sosie de `/` (`https://connu.org∕aide.autre`), un « а » cyrillique, un `@`
/// (`https://connu@autre`). Un nom internationalisé n'est donc un lien que sous sa forme `xn--`.
fn host_ok(host: &str) -> bool {
    let (name, port) = host.split_once(':').map_or((host, None), |(name, port)| (name, Some(port)));
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
        && port.is_none_or(|port| !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()))
}

/// Longueur, en octets, de l'adresse web qui commence `rest`, ou rien. Jamais zéro : `inline` avance toujours.
fn link_len(rest: &str) -> Option<NonZeroUsize> {
    if !["https://", "http://"].iter().any(|scheme| rest.starts_with(scheme)) {
        return None;
    }
    // Seul le début est lu (la longueur maximale et un peu de ponctuation) : un jeton qui le remplit sans blanc n'est
    // pas un lien, et une longue ligne sans espace ne coûte pas un parcours entier à chaque essai.
    let bound = limits::RICH_LINK_MAX_CHARS + TRAILING_MARGIN;
    let end = rest.char_indices().nth(bound).map_or(rest.len(), |(at, _)| at);
    let head = rest.get(..end)?;
    let token = head.split(char::is_whitespace).next().filter(|token| end == rest.len() || token.len() < head.len())?;
    let token = without_trailing(token);
    NonZeroUsize::new(token.len()).filter(|_| readable(token))
}

/// Le site où mène `url` (`exemple.org`), si elle est une adresse web lisible sans piège : ce qu'un écran peut en montrer
/// à la place de l'adresse entière, sans en cacher la destination.
#[must_use]
pub fn site(url: &str) -> Option<&str> {
    let after = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    after.split(['/', '?', '#']).next().filter(|_| is_web_address(url))
}

/// Une adresse sans blanc dont l'hôte se lit sans piège.
fn readable(token: &str) -> bool {
    let after = token.strip_prefix("https://").or_else(|| token.strip_prefix("http://"));
    after.and_then(|after| after.split(['/', '?', '#']).next()).is_some_and(host_ok)
        && !token.contains(UNSAFE)
        && !token.contains(char::is_control)
        && token.chars().count() <= limits::RICH_LINK_MAX_CHARS
}

/// `url` tout entier est une adresse web, mêmes règles que les liens d'un texte. La ponctuation finale en fait partie :
/// seul un lien deviné dans un texte (`link_len`) la laisse à la phrase.
#[must_use]
pub fn is_web_address(url: &str) -> bool {
    readable(url) && !url.contains(char::is_whitespace)
}

/// `**texte**` au début de `rest` : le gras et ce qui le suit. Le texte tient sur la ligne, sans étoile, sans blanc
/// au bord, et ne dépasse pas `RICH_BOLD_MAX_CHARS`.
fn bold(rest: &str) -> Option<(Inline, &str)> {
    let inner = rest.strip_prefix("**")?;
    let (content, tail) = inner.split_at_checked(inner.find('*')?)?;
    let tail = tail.strip_prefix("**")?;
    let ok = !content.is_empty() && content.trim() == content && content.chars().count() <= limits::RICH_BOLD_MAX_CHARS;
    ok.then(|| (Inline::Bold(content.to_owned()), tail))
}

/// Ce gras contient le début d'une adresse web.
fn holds_address(part: &Inline) -> bool {
    matches!(part, Inline::Bold(text) if text.contains("://"))
}

/// Ponctuation admise dans un libellé, en plus des lettres, des chiffres, du point et des voyelles brèves de l'arabe.
const LABEL_PUNCTUATION: &str = " '’-–,;:!?()«»\"&+%#/،؛؟";

/// Un libellé ne contient que des lettres, des chiffres et une ponctuation courante : aucun caractère invisible, aucune
/// marque de sens d'écriture, aucun faux point. Il ne peut pas non plus se lire comme une adresse : pas de `://`, pas
/// de `@`, pas de `www.` (même suivi d'une espace ou seul), et un point n'est jamais suivi d'une lettre ou d'un chiffre
/// (`site.org`), sauf dans un seul nombre à virgule (`version 2.1`, chiffres ASCII ou arabes seulement : un chiffre romain
/// Unicode comme `ⅽ` s'affiche comme une lettre). Sinon il ferait croire à une autre destination que celle du lien.
fn label_ok(label: &str) -> bool {
    let chars: Vec<char> = label.chars().collect();
    let allowed = |c: &char| {
        c.is_alphanumeric() || *c == '.' || LABEL_PUNCTUATION.contains(*c) || ('\u{064B}'..='\u{0652}').contains(c)
    };
    let digit =
        |c: &char| c.is_ascii_digit() || ('\u{0660}'..='\u{0669}').contains(c) || ('\u{06F0}'..='\u{06F9}').contains(c);
    let glued = |w: &[char]| matches!(w, [a, '.', b] if b.is_alphanumeric() && !(digit(a) && digit(b)));
    let decimals = chars.windows(3).filter(|w| matches!(w, [a, '.', b] if digit(a) && digit(b))).count();
    !label.is_empty()
        && label.trim() == label
        && chars.len() <= limits::RICH_LABEL_MAX_CHARS
        && chars.iter().all(allowed)
        && !label.contains("://")
        && !label.to_lowercase().contains("www.")
        && !label.starts_with('.')
        && !chars.windows(3).any(glued)
        && decimals <= 1
}

/// L'adresse d'un lien avec libellé et ce qui suit sa parenthèse fermante. L'adresse va jusqu'à la parenthèse qui
/// ferme le lien (celles de l'adresse vont par paires) et doit être tout entière une adresse reconnue.
fn named_url(after: &str) -> Option<(&str, &str)> {
    let mut depth = 0_usize;
    for (at, c) in after.char_indices().take(limits::RICH_LINK_MAX_CHARS + 1) {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => {
                let (url, tail) = after.split_at_checked(at)?;
                let whole = link_len(url).is_some_and(|len| len.get() == url.len());
                return tail.strip_prefix(')').filter(|_| whole).map(|tail| (url, tail));
            }
            ')' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// `[libellé](https://adresse)` au début de `rest` : le lien et ce qui le suit. L'adresse suit les règles de
/// `link_len` et doit être fermée par la parenthèse ; le libellé ne contient pas de crochet.
fn named(rest: &str) -> Option<(Inline, &str)> {
    let inner = rest.strip_prefix('[')?;
    let (label, tail) = inner.split_at_checked(inner.find(['[', ']'])?)?;
    let (url, tail) = named_url(tail.strip_prefix("](")?)?;
    label_ok(label).then(|| (Inline::Named { label: label.to_owned(), url: url.to_owned() }, tail))
}

fn inline(line: &str, syntax: Syntax) -> Line {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut rest = line;
    let (mut after_word, mut after_number) = (false, false);
    while let Some(c) = rest.chars().next() {
        let marked = match syntax {
            // Collées à un chiffre (`2**3**4`), les étoiles restent des étoiles ; après une lettre, un bout de mot en gras.
            // Autour d'un lien, là, elles restent des étoiles : des textes déjà enregistrés gardent ainsi leur lien.
            Syntax::Authored => bold(rest)
                .filter(|(part, _)| !(after_number || after_word && holds_address(part)))
                .or_else(|| named(rest)),
            Syntax::Received => None,
        };
        // `link_len` n'est jamais nul : la boucle avance toujours.
        let plain_link = || {
            let (url, tail) =
                link_len(rest).filter(|_| !after_word).and_then(|len| rest.split_at_checked(len.get()))?;
            Some((Inline::Link(url.to_owned()), tail))
        };
        if let Some((part, tail)) = marked.or_else(plain_link) {
            if !text.is_empty() {
                out.push(Inline::Text(std::mem::take(&mut text)));
            }
            out.push(part);
            rest = tail;
            (after_word, after_number) = (false, false);
        } else {
            text.push(c);
            rest = rest.get(c.len_utf8()..).unwrap_or_default();
            (after_word, after_number) = (c.is_alphanumeric(), c.is_numeric());
        }
    }
    if !text.is_empty() {
        out.push(Inline::Text(text));
    }
    out
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn t(s: &str) -> Inline {
        Inline::Text(s.to_owned())
    }
    fn l(s: &str) -> Inline {
        Inline::Link(s.to_owned())
    }

    #[test]
    fn ac_p1_t19_paragraphs_split_on_blank_lines() {
        let got = blocks("Salam,\r\nvoici la suite.\n\n\n  \nMerci.\n");
        assert_eq!(
            got,
            vec![
                Block::Paragraph(vec![vec![t("Salam,")], vec![t("voici la suite.")]]),
                Block::Paragraph(vec![vec![t("Merci.")]]),
            ]
        );
        assert_eq!(blocks(" \n\n"), vec![]);
    }

    #[test]
    fn ac_p1_t19_bullets_and_numbered_lists() {
        let got = blocks("Pour corriger :\n- un\n* deux\n• trois\nfin\n1. ouvrir\n2) régler\n3. finir");
        assert_eq!(
            got,
            vec![
                Block::Paragraph(vec![vec![t("Pour corriger :")]]),
                Block::Bullets(vec![vec![t("un")], vec![t("deux")], vec![t("trois")]]),
                Block::Paragraph(vec![vec![t("fin")]]),
                Block::Numbered(vec![vec![t("ouvrir")], vec![t("régler")], vec![t("finir")]]),
            ]
        );
    }

    #[test]
    fn ac_p1_t19_list_continues_across_blank_lines() {
        let got = blocks("1. un\n\n2. deux\n\n- a\n\n- b\n\ntexte\n\n2. seul");
        assert_eq!(
            got,
            vec![
                Block::Numbered(vec![vec![t("un")], vec![t("deux")]]),
                Block::Bullets(vec![vec![t("a")], vec![t("b")]]),
                Block::Paragraph(vec![vec![t("texte")]]),
                Block::Paragraph(vec![vec![t("2. seul")]]),
            ]
        );
    }

    /// Les numéros écrits par l'agent ne sont jamais remplacés : seul le numéro suivant continue la liste, un
    /// nouveau `1.` en ouvre une autre, tout autre numéro reste du texte.
    #[test]
    fn ac_p1_t19_numbered_list_keeps_the_written_numbers() {
        let got = blocks("1. un\n5. cinq\n1. a\n2. b\n\n1. c\n01. zéro\n1000. mille");
        assert_eq!(
            got,
            vec![
                Block::Numbered(vec![vec![t("un")]]),
                Block::Paragraph(vec![vec![t("5. cinq")]]),
                Block::Numbered(vec![vec![t("a")], vec![t("b")]]),
                Block::Numbered(vec![vec![t("c")]]),
                Block::Paragraph(vec![vec![t("01. zéro")], vec![t("1000. mille")]]),
            ]
        );
        assert_eq!(blocks("- a\n1. b\n2. c\n- d").len(), 3);
    }

    /// Une adresse qui pourrait se lire autrement qu'elle ne mène reste du texte : caractère invisible ou marque de
    /// sens d'écriture, `@` dans l'hôte, barre oblique inversée.
    #[test]
    fn ac_p1_t19_misleading_addresses_stay_text() {
        for plain in [
            "https://exam\u{200B}ple.org/x",
            "https://example.org/\u{200F}x\u{200E}y",
            "https://example.org/\u{00AD}x",
            "https://example.org/\u{202E}gro.elpmaxe",
            "https://example.org/\u{2066}x\u{2069}",
            "https://connu.example@autre.example.net/login",
            "https://autre.example.net\\@connu.example.org",
            // Sosies de `/`, lettre d'une autre écriture, encodage : le nom lu n'est pas le site suivi.
            "https://connu.org\u{2215}aide.autre.example/",
            "https://connu.org\u{2044}aide.autre.example/",
            "https://connu.org\u{29F8}aide.autre.example/",
            "https://\u{0430}pple.example/",
            "https://connu.org%2Faide.autre.example/",
            "https://connu.org:aide.autre.example/",
            "https://connu.org:80:80/",
        ] {
            assert_eq!(blocks(plain), vec![Block::Paragraph(vec![vec![t(plain)]])], "{plain:?}");
        }
        // Un hôte en ASCII, son port et un nom internationalisé écrit en `xn--` restent des liens ; après l'hôte, toute
        // écriture est admise.
        for link in [
            "https://example.org:8443/x",
            "https://EXAMPLE.org",
            "https://1.example-a.org?q=مسجد",
            "https://xn--mgbh0fb.example/صلاة",
        ] {
            assert_eq!(blocks(link), vec![Block::Paragraph(vec![vec![l(link)]])], "{link:?}");
        }
        // Après le premier `/`, un `@` est une partie ordinaire de l'adresse.
        assert_eq!(
            blocks("https://example.org/@equipe"),
            vec![Block::Paragraph(vec![vec![l("https://example.org/@equipe")]])]
        );
    }

    /// Le site montré à la place d'une adresse est celui où elle mène ; aucun pour une adresse trompeuse.
    #[test]
    fn ac_p1_t23_site_of_an_address() {
        assert_eq!(site("https://suivi.example.org/c?x=1"), Some("suivi.example.org"));
        assert_eq!(site("http://example.org?x"), Some("example.org"));
        assert_eq!(site("https://example.org:8443#a"), Some("example.org:8443"));
        for none in
            ["https://connu.example@autre.example/", "ftp://example.org/", "mailto:a@example.org", "https://a b", ""]
        {
            assert_eq!(site(none), None, "{none:?}");
        }
    }

    /// La ponctuation qui suit une adresse n'en fait pas partie, en arabe non plus ; une parenthèse fermante est
    /// gardée quand elle en ferme une.
    #[test]
    fn ac_p1_t19_trailing_punctuation_is_not_part_of_the_link() {
        let got = blocks("انظر https://example.org/a، ثم https://example.org/b؟");
        assert_eq!(
            got,
            vec![Block::Paragraph(vec![vec![
                t("انظر "),
                l("https://example.org/a"),
                t("، ثم "),
                l("https://example.org/b"),
                t("؟"),
            ]])]
        );
        for (text, link, tail) in [
            ("https://example.org/wiki/Salle_(lieu)", "https://example.org/wiki/Salle_(lieu)", ""),
            ("(https://example.org/wiki/Salle_(lieu)).", "https://example.org/wiki/Salle_(lieu)", ")."),
            ("https://example.org/a;", "https://example.org/a", ";"),
            ("https://example.org/a!", "https://example.org/a", "!"),
            ("https://example.org/a…", "https://example.org/a", "…"),
            ("https://example.org/a]", "https://example.org/a", "]"),
        ] {
            let mut want = vec![];
            if let Some(open) = text.strip_suffix(tail).and_then(|s| s.strip_suffix(link)).filter(|s| !s.is_empty()) {
                want.push(t(open));
            }
            want.push(l(link));
            if !tail.is_empty() {
                want.push(t(tail));
            }
            assert_eq!(blocks(text), vec![Block::Paragraph(vec![want])], "{text}");
        }
    }

    /// Une liste numérotée commence à 1 ; une date, un tiret collé ou une marque seule restent du texte.
    #[test]
    fn ac_p1_t19_list_marks_need_a_space_and_a_start_at_one() {
        let got = blocks("3. trois\n-collé\n2026. Fin\n- \n1.sans espace");
        assert_eq!(
            got,
            vec![Block::Paragraph(vec![
                vec![t("3. trois")],
                vec![t("-collé")],
                vec![t("2026. Fin")],
                vec![t("-")],
                vec![t("1.sans espace")],
            ])]
        );
    }

    #[test]
    fn ac_p1_t19_links_only_full_http_addresses() {
        let got = blocks(
            "Voir https://example.org/aide?a=1&b=2. Puis (http://example.net/x), www.example.org ou javascript:alert(1) et ftp://example.org",
        );
        assert_eq!(
            got,
            vec![Block::Paragraph(vec![vec![
                t("Voir "),
                l("https://example.org/aide?a=1&b=2"),
                t(". Puis ("),
                l("http://example.net/x"),
                t("), www.example.org ou javascript:alert(1) et ftp://example.org"),
            ]])]
        );
        // Sans hôte, collé à un mot, ou avec un caractère qui sortirait d'un attribut : du texte.
        for plain in [
            "https://",
            "https://.",
            "xhttps://example.org",
            "https://exa\"mple.org",
            "https://a<b",
            "HTTPS://example.org",
        ] {
            assert_eq!(blocks(plain), vec![Block::Paragraph(vec![vec![t(plain)]])], "{plain}");
        }
        assert_eq!(blocks("- https://example.org/a"), vec![Block::Bullets(vec![vec![l("https://example.org/a")]])]);
    }

    #[test]
    fn ac_p1_t19_link_longer_than_the_limit_stays_text() {
        let prefix = "https://example.org/";
        let fits = format!("{prefix}{}", "a".repeat(limits::RICH_LINK_MAX_CHARS - prefix.len()));
        assert_eq!(blocks(&fits), vec![Block::Paragraph(vec![vec![l(&fits)]])]);
        let long = format!("{fits}a");
        assert_eq!(blocks(&long), vec![Block::Paragraph(vec![vec![t(&long)]])]);
        // La ponctuation et le texte qui suivent une adresse de la longueur maximale ne la font pas refuser.
        let followed =
            format!("{fits}). Puis la suite du message, bien plus longue que la marge lue après une adresse.");
        let tail = "). Puis la suite du message, bien plus longue que la marge lue après une adresse.";
        assert_eq!(blocks(&followed), vec![Block::Paragraph(vec![vec![l(&fits), t(tail)]])]);
        // Un jeton sans blanc qui remplit toute la marge lue n'est pas un lien, même fait d'une adresse et de points.
        let dotted = format!("{fits}{} x", ".".repeat(100));
        assert_eq!(blocks(&dotted), vec![Block::Paragraph(vec![vec![t(&dotted)]])]);
    }

    /// Un message reçu peut tenir en une seule très longue ligne : chaque essai de lien ne lit qu'un jeton borné,
    /// le temps reste donc proportionnel à la longueur (il était quadratique).
    #[test]
    fn ac_p1_t19_long_unbroken_line_stays_fast() {
        let line = "https://@".repeat(10_000);
        let started = std::time::Instant::now();
        assert_eq!(blocks(&line), vec![Block::Paragraph(vec![vec![t(&line)]])]);
        assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    }

    /// Audit du 22 déc. 2026 (T1) : des adresses refusées puis des centaines de parenthèses fermantes. Le compte des
    /// parenthèses était refait à chaque parenthèse retirée, à chaque essai de lien : 25 s de calcul par affichage pour
    /// la recette entière (96 répétitions, 198 144 caractères). Un douzième suffit à le voir.
    #[test]
    fn ac_p1_t19_closing_parentheses_stay_fast() {
        for refused in ["https://@", "https://a<"] {
            let line = format!("{}{}|", refused.repeat(76), ")".repeat(1_379)).replace('|', " ").repeat(8);
            let started = std::time::Instant::now();
            assert_eq!(blocks(&line).len(), 1);
            assert!(started.elapsed().as_secs() < 5, "{refused} : {:?}", started.elapsed());
        }
    }

    #[test]
    fn ac_p1_t19_trailing_parentheses_kept_in_pairs() {
        for (written, link, rest) in [
            ("https://example.org/a)", "https://example.org/a", ")"),
            ("https://example.org/a_(b)", "https://example.org/a_(b)", ""),
            ("https://example.org/a_(b))", "https://example.org/a_(b)", ")"),
            ("https://example.org/a_(b).).", "https://example.org/a_(b)", ".)."),
            ("https://example.org/a_((b)", "https://example.org/a_((b)", ""),
            ("https://example.org/a)b)", "https://example.org/a)b", ")"),
            ("https://example.org/)a(", "https://example.org/)a(", ""),
            ("https://example.org/a)))...", "https://example.org/a", ")))..."),
        ] {
            let mut line = vec![l(link)];
            if !rest.is_empty() {
                line.push(t(rest));
            }
            assert_eq!(blocks(written), vec![Block::Paragraph(vec![line])], "{written}");
        }
    }

    fn b(s: &str) -> Inline {
        Inline::Bold(s.to_owned())
    }
    fn n(label: &str, url: &str) -> Inline {
        Inline::Named { label: label.to_owned(), url: url.to_owned() }
    }
    fn para(line: Vec<Inline>) -> Vec<Block> {
        vec![Block::Paragraph(vec![line])]
    }

    /// P1-T19c : dans le texte d'un agent, `**texte**` devient du gras, y compris dans une liste et en arabe.
    #[test]
    fn ac_p1_t19c_bold_in_agent_text() {
        assert_eq!(
            authored_blocks("Appuyez sur **Enregistrer**, puis **Fermer la page**."),
            para(vec![t("Appuyez sur "), b("Enregistrer"), t(", puis "), b("Fermer la page"), t(".")])
        );
        assert_eq!(authored_blocks("- **مهم** جدا"), vec![Block::Bullets(vec![vec![b("مهم"), t(" جدا")]])]);
        assert_eq!(authored_blocks("**Important**"), para(vec![b("Important")]));
        // Une adresse dans du gras reste du texte en gras : un seul habillage à la fois.
        assert_eq!(authored_blocks("**https://example.org/a**"), para(vec![b("https://example.org/a")]));
    }

    /// Un morceau de mot en gras (l'article ou la conjonction arabes, collés au mot) ; ce qui le suit y reste collé.
    #[test]
    fn ac_p1_t19c_bold_inside_a_word() {
        assert_eq!(authored_blocks("mot**gras**"), para(vec![t("mot"), b("gras")]));
        assert_eq!(authored_blocks("re**dé**marrer"), para(vec![t("re"), b("dé"), t("marrer")]));
        assert_eq!(authored_blocks("ال**مهم**"), para(vec![t("ال"), b("مهم")]));
        assert_eq!(authored_plain("mot**gras**"), "motgras");
        // Autour d'un lien, les étoiles restent des étoiles et le lien reste un lien ; loin d'un mot, rien ne change.
        let url = "https://example.org/a";
        assert_eq!(authored_blocks(&format!("ال**[دليل]({url})**")), para(vec![t("ال**"), n("دليل", url), t("**")]));
        assert_eq!(authored_blocks(&format!("mot**[aide]({url})**")), para(vec![t("mot**"), n("aide", url), t("**")]));
        assert_eq!(authored_blocks(&format!("**voir {url}**")), para(vec![b(&format!("voir {url}"))]));
        // Une adresse web, elle, ne commence pas au milieu d'un mot.
        assert_eq!(authored_blocks("mothttps://example.org"), para(vec![t("mothttps://example.org")]));
    }

    /// Des étoiles qui n'encadrent pas un texte restent écrites telles quelles.
    #[test]
    fn ac_p1_t19c_stray_stars_stay_text() {
        for plain in
            ["**", "****", "** espace**", "**espace **", "**sans fin", "2 * 3 * 4", "a**b*c**", "2**3**4", "٢**٣**٤"]
        {
            assert_eq!(authored_blocks(plain), para(vec![t(plain)]), "{plain}");
        }
        // Le gras ne passe pas d'une ligne à l'autre.
        assert_eq!(authored_blocks("**un\ndeux**"), vec![Block::Paragraph(vec![vec![t("**un")], vec![t("deux**")]])]);
        let fits = "a".repeat(limits::RICH_BOLD_MAX_CHARS);
        assert_eq!(authored_blocks(&format!("**{fits}**")), para(vec![b(&fits)]));
        let long = format!("**{fits}a**");
        assert_eq!(authored_blocks(&long), para(vec![t(&long)]));
    }

    /// P1-T19c : `[libellé](adresse)` devient un lien qui montre le libellé ; l'adresse suit les règles de T19a.
    #[test]
    fn ac_p1_t19c_link_with_label_in_agent_text() {
        assert_eq!(
            authored_blocks("Suivez [le guide d'installation](https://example.org/aide?a=1&b=2), puis écrivez-nous."),
            para(vec![
                t("Suivez "),
                n("le guide d'installation", "https://example.org/aide?a=1&b=2"),
                t(", puis écrivez-nous."),
            ])
        );
        assert_eq!(
            authored_blocks("[الدليل](https://example.org/wiki/Salle_(lieu))."),
            para(vec![n("الدليل", "https://example.org/wiki/Salle_(lieu)"), t(".")])
        );
        assert_eq!(
            authored_blocks("1. [ici](http://example.net/x) et https://example.org/b"),
            vec![Block::Numbered(vec![vec![n("ici", "http://example.net/x"), t(" et "), l("https://example.org/b")]])]
        );
        // Collé à la suite : la parenthèse fermante finit le lien, même sans espace ni ponctuation après elle.
        assert_eq!(
            authored_blocks("[a](https://example.org/x_(y)_(z))**b**[c](https://example.org/d)e"),
            para(vec![n("a", "https://example.org/x_(y)_(z)"), b("b"), n("c", "https://example.org/d"), t("e")])
        );
        // Une adresse de la longueur maximale est acceptée, un caractère de plus la fait refuser.
        let prefix = "https://example.org/";
        let longest = format!("{prefix}{}", "a".repeat(limits::RICH_LINK_MAX_CHARS - prefix.len()));
        assert_eq!(authored_blocks(&format!("[ici]({longest})")), para(vec![n("ici", &longest)]));
        let too_long = format!("[ici]({longest}a)");
        assert_eq!(authored_blocks(&too_long), para(vec![t(&too_long)]));
        let fits = "a".repeat(limits::RICH_LABEL_MAX_CHARS);
        assert_eq!(
            authored_blocks(&format!("[{fits}](https://example.org/)")),
            para(vec![n(&fits, "https://example.org/")])
        );
    }

    /// Un libellé qui ressemble à une adresse ferait croire à une autre destination : rien n'est habillé, l'adresse
    /// écrite reste visible en entier (et reste un lien vers elle-même).
    #[test]
    fn ac_p1_t19c_label_that_looks_like_an_address_is_refused() {
        let url = "https://autre.example.net/login";
        for label in [
            "https://connu.example.org",
            "HTTP://connu.example.org",
            "www.connu.example.org",
            "WWW.connu.example.org",
            "www.",
            "voir www.",
            "Www. connu",
            "banque1.\u{217D}\u{217E}",
            "\u{217D}\u{2170}\u{2174}\u{2170}\u{217C}.\u{217F}\u{217E}",
            "connu.example.org",
            "voir connu.org ici",
            "aide@connu.example.org",
            "aide@connu",
            "http://connu",
            "paypa1.com",
            "étape 2.b",
            ".org",
            "192.168.1.1",
            "2.1 ou 2.2",
            "connu\u{FF0E}org",
            "connu\u{2024}org",
            "http:\u{2215}\u{2215}connu",
            "connu\u{2063}.org",
            "le\tguide",
            "le\u{00A0}guide",
            "le\u{202E}guide",
            "le\u{200B}guide",
            " guide",
            "guide ",
            "",
            &"a".repeat(limits::RICH_LABEL_MAX_CHARS + 1),
        ] {
            let text = format!("[{label}]({url})");
            // Lu comme un texte reçu : rien n'est habillé.
            assert_eq!(authored_blocks(&text), blocks(&text), "{label:?}");
        }
        assert_eq!(
            authored_blocks(&format!("[connu.example.org]({url})")),
            para(vec![t("[connu.example.org]("), l(url), t(")")])
        );
        // Un nombre à virgule, un point de fin de phrase ou d'abréviation, une ponctuation courante, des voyelles
        // brèves en arabe : ce ne sont pas des adresses.
        for label in [
            "version 2.1",
            "voir p. 12",
            "Lire la suite.",
            "l'aide (étape 2) : écran & son",
            "الدَّلِيل",
            "الإصدار ٢.١",
            "نسخه ۲.۱",
        ] {
            assert_eq!(authored_blocks(&format!("[{label}]({url})")), para(vec![n(label, url)]), "{label}");
        }
    }

    /// Sans adresse complète et sûre, ou mal fermé, le lien avec libellé reste du texte.
    #[test]
    fn ac_p1_t19c_malformed_labelled_links_stay_text() {
        for plain in [
            "[guide](javascript:alert(1))",
            "[guide](www.example.org)",
            "[guide](example.org/aide)",
            "[guide]()",
            "[guide] (x)",
            "[un [deux](x)",
            "[guide](",
        ] {
            assert_eq!(authored_blocks(plain), para(vec![t(plain)]), "{plain}");
        }
        // Parenthèse absente, ponctuation avant elle, parenthèse de l'adresse jamais fermée : lu comme un texte reçu.
        for plain in
            ["[guide](https://example.org/a", "[guide](https://example.org/a.)", "[guide](https://example.org/(a)"]
        {
            assert_eq!(authored_blocks(plain), blocks(plain), "{plain}");
        }
        assert_eq!(
            authored_blocks("[guide](https://example.org/a suite)"),
            para(vec![t("[guide]("), l("https://example.org/a"), t(" suite)")])
        );
        assert_eq!(
            authored_blocks("[guide](https://connu.example@autre.example.net/x)"),
            para(vec![t("[guide](https://connu.example@autre.example.net/x)")])
        );
    }

    /// Le gras et le libellé n'existent que pour le texte d'un agent : un texte reçu qui les écrit reste tel quel
    /// (un libellé choisi par un tiers pourrait cacher la destination).
    #[test]
    fn ac_p1_t19c_received_text_never_gets_bold_or_label() {
        assert_eq!(
            blocks("**Urgent** [votre banque](https://evil.example.net/x)"),
            para(vec![t("**Urgent** [votre banque]("), l("https://evil.example.net/x"), t(")")])
        );
    }

    /// Partie texte brut de l'email : le gras perd ses étoiles, le lien s'écrit « libellé (adresse) », tout le reste
    /// (lignes, marques de liste, espaces) est gardé tel quel.
    #[test]
    fn ac_p1_t19c_plain_text_of_agent_text() {
        assert_eq!(
            authored_plain("Salam,\r\n\n- **Ouvrez** [le guide](https://example.org/aide).\n  2 * 3\n"),
            "Salam,\r\n\n- Ouvrez le guide (https://example.org/aide).\n  2 * 3\n"
        );
    }

    /// Une réponse de la taille maximale, faite d'une seule ligne de crochets ou d'étoiles jamais fermés, reste rapide :
    /// chaque essai lit au plus une adresse, pas la ligne entière.
    #[test]
    fn ac_p1_t19c_long_unclosed_marks_stay_fast() {
        for unit in ["[a", "**a ", "[a](", "[a](https://"] {
            let line = unit.repeat(limits::REPLY_MAX_CHARS / unit.len());
            let started = std::time::Instant::now();
            assert_eq!(authored_blocks(&line).len(), 1);
            assert!(started.elapsed().as_secs() < 5, "{unit} : {:?}", started.elapsed());
        }
    }

    fn visible(blocks: &[Block]) -> String {
        let mut out = String::new();
        for block in blocks {
            let (Block::Paragraph(lines) | Block::Bullets(lines) | Block::Numbered(lines)) = block;
            for inline in lines.iter().flatten() {
                let (Inline::Text(s) | Inline::Link(s) | Inline::Bold(s) | Inline::Named { label: s, .. }) = inline;
                out.extend(s.chars().filter(|c| !c.is_whitespace()));
            }
        }
        out
    }

    proptest! {
        /// Sans marque de liste dans le texte, tout caractère visible se retrouve, dans l'ordre.
        #[test]
        fn ac_p1_t19_no_visible_character_is_lost(text in "[a-zé :/.?&=\n\rhtps(),]{0,200}") {
            let expected: String = text.chars().filter(|c| !c.is_whitespace()).collect();
            prop_assert_eq!(visible(&blocks(&text)), expected);
        }

        /// Avec des marques de liste et des numéros, aucune lettre n'est perdue ni déplacée.
        #[test]
        fn ac_p1_t19_no_letter_is_lost_with_list_marks(text in "([a-zé]{0,6}|[0-9]{1,2}[.)] |[-*•] |\n| ){0,60}") {
            let letters = |s: &str| s.chars().filter(|c| c.is_alphabetic()).collect::<String>();
            prop_assert_eq!(letters(&visible(&blocks(&text))), letters(&text));
        }

        /// Un lien reconnu est toujours une adresse complète, sans espace ni caractère d'attribut, et bornée.
        #[test]
        fn ac_p1_t19_links_are_always_safe_addresses(text in "[a-z :/.\"<>'\n-]{0,80}(https?://)?[a-zа∕@\u{200B}\u{200F}\\\\ :/.\"<>'\n1-]{0,80}") {
            for block in blocks(&text) {
                let (Block::Paragraph(lines) | Block::Bullets(lines) | Block::Numbered(lines)) = block;
                for inline in lines.into_iter().flatten() {
                    if let Inline::Link(url) = inline {
                        prop_assert!(url.starts_with("https://") || url.starts_with("http://"));
                        prop_assert!(!url.chars().any(|c| c.is_whitespace() || UNSAFE.contains(&c)));
                        prop_assert!(url.chars().count() <= limits::RICH_LINK_MAX_CHARS);
                        let host = url.split(['/', '?', '#']).nth(2).unwrap_or_default();
                        prop_assert!(host.chars().all(|c| c.is_ascii_alphanumeric() || "-.:".contains(c)), "{host}");
                    }
                }
            }
        }
        /// P1-T19c : sans étoile ni crochet, le texte d'un agent se lit comme un texte reçu, et sa partie texte brut
        /// est le texte lui-même.
        #[test]
        fn ac_p1_t19c_agent_text_without_marks_is_unchanged(text in "[a-zé :/.?&=\n\rhtps(),0-9-]{0,200}") {
            prop_assert_eq!(authored_blocks(&text), blocks(&text));
            prop_assert_eq!(authored_plain(&text), text);
        }

        /// P1-T19c : un lien avec libellé mène toujours à une adresse complète et sûre, et son libellé ne contient
        /// jamais de quoi passer pour une adresse ; aucune lettre n'est perdue.
        #[test]
        fn ac_p1_t19c_named_links_are_always_safe(text in "([a-z]{0,5}|\\[|\\]\\(|\\)|\\*\\*|https?://|www\\.|@|\\.| |\n|\u{202E}){0,40}") {
            let got = authored_blocks(&text);
            for block in &got {
                let (Block::Paragraph(lines) | Block::Bullets(lines) | Block::Numbered(lines)) = block;
                for inline in lines.iter().flatten() {
                    if let Inline::Named { label, url } = inline {
                        prop_assert!(url.starts_with("https://") || url.starts_with("http://"));
                        prop_assert!(!url.chars().any(|c| c.is_whitespace() || UNSAFE.contains(&c)));
                        prop_assert!(!label.contains("://") && !label.contains('@') && !label.to_lowercase().contains("www."));
                        prop_assert!(!label.is_empty() && !label.contains(|c: char| !c.is_ascii() && UNSAFE.contains(&c)));
                    }
                }
            }
            let letters = |s: &str| s.chars().filter(|c| c.is_alphabetic()).collect::<String>();
            let mut shown = String::new();
            for block in &got {
                let (Block::Paragraph(lines) | Block::Bullets(lines) | Block::Numbered(lines)) = block;
                for inline in lines.iter().flatten() {
                    match inline {
                        Inline::Text(s) | Inline::Link(s) | Inline::Bold(s) => shown.push_str(s),
                        Inline::Named { label, url } => { shown.push_str(label); shown.push_str(url); }
                    }
                }
            }
            prop_assert_eq!(letters(&shown), letters(&text));
        }
    }
}
