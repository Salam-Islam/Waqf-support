//! Mise en forme d'un texte brut (P1-T19) : paragraphes, listes et liens, calculés par nous à partir du texte seul.
//! Aucun balisage reçu n'est interprété : le résultat est une suite de blocs que chaque affichage (email envoyé,
//! écran de la demande) échappe puis habille. Un lien n'est reconnu que s'il est écrit en entier (`http://` ou
//! `https://`) : son texte affiché est son adresse, il ne peut donc pas en montrer une autre.

use std::num::NonZeroUsize;

use crate::limits;

/// Un morceau de ligne : du texte, ou une adresse web écrite en entier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    Text(String),
    Link(String),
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

/// Découpe un texte en blocs. Une ligne vide sépare deux paragraphes ; aucun caractère visible n'est perdu, sauf les
/// marques de liste (une liste numérotée s'affiche avec les numéros écrits : 1, 2, 3…).
#[must_use]
pub fn blocks(text: &str) -> Vec<Block> {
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

/// L'adresse sans la ponctuation qui la suit ; une parenthèse fermante n'est gardée que si elle en ferme une.
fn without_trailing(token: &str) -> &str {
    let mut token = token.trim_end_matches(TRAILING);
    while token.matches(')').count() > token.matches('(').count() {
        let Some(shorter) = token.strip_suffix(')') else { break };
        token = shorter.trim_end_matches(TRAILING);
    }
    token
}

/// Longueur, en octets, de l'adresse web qui commence `rest`, ou rien. Jamais zéro : `inline` avance toujours.
fn link_len(rest: &str) -> Option<NonZeroUsize> {
    let scheme = ["https://", "http://"].iter().find(|s| rest.starts_with(**s))?;
    // Seul le début est lu (la longueur maximale et un peu de ponctuation) : un jeton qui le remplit sans blanc n'est
    // pas un lien, et une longue ligne sans espace ne coûte pas un parcours entier à chaque essai.
    let bound = limits::RICH_LINK_MAX_CHARS + TRAILING_MARGIN;
    let end = rest.char_indices().nth(bound).map_or(rest.len(), |(at, _)| at);
    let head = rest.get(..end)?;
    let token = head.split(char::is_whitespace).next().filter(|token| end == rest.len() || token.len() < head.len())?;
    let token = without_trailing(token);
    let host = token.get(scheme.len()..)?.split(['/', '?', '#']).next()?;
    // Un `@` dans l'hôte ferait lire un nom de site avant le vrai (`https://connu@autre`).
    let ok = host.chars().next().is_some_and(char::is_alphanumeric)
        && !host.contains('@')
        && !token.contains(UNSAFE)
        && !token.contains(char::is_control)
        && token.chars().count() <= limits::RICH_LINK_MAX_CHARS;
    NonZeroUsize::new(token.len()).filter(|_| ok)
}

fn inline(line: &str) -> Line {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut rest = line;
    let mut after_word = false;
    while let Some(c) = rest.chars().next() {
        let found = if after_word { None } else { link_len(rest) };
        if let Some((url, tail)) = found.and_then(|len| rest.split_at_checked(len.get())) {
            if !text.is_empty() {
                out.push(Inline::Text(std::mem::take(&mut text)));
            }
            out.push(Inline::Link(url.to_owned()));
            rest = tail;
        } else {
            text.push(c);
            rest = rest.get(c.len_utf8()..).unwrap_or_default();
            after_word = c.is_alphanumeric();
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
        ] {
            assert_eq!(blocks(plain), vec![Block::Paragraph(vec![vec![t(plain)]])], "{plain:?}");
        }
        // Après le premier `/`, un `@` est une partie ordinaire de l'adresse.
        assert_eq!(
            blocks("https://example.org/@equipe"),
            vec![Block::Paragraph(vec![vec![l("https://example.org/@equipe")]])]
        );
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

    fn visible(blocks: &[Block]) -> String {
        let mut out = String::new();
        for block in blocks {
            let (Block::Paragraph(lines) | Block::Bullets(lines) | Block::Numbered(lines)) = block;
            for inline in lines.iter().flatten() {
                let (Inline::Text(s) | Inline::Link(s)) = inline;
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
        fn ac_p1_t19_links_are_always_safe_addresses(text in "[a-z :/.\"<>'\n-]{0,80}(https?://)?[a-z@\u{200B}\u{200F}\\\\ :/.\"<>'\n1-]{0,80}") {
            for block in blocks(&text) {
                let (Block::Paragraph(lines) | Block::Bullets(lines) | Block::Numbered(lines)) = block;
                for inline in lines.into_iter().flatten() {
                    if let Inline::Link(url) = inline {
                        prop_assert!(url.starts_with("https://") || url.starts_with("http://"));
                        prop_assert!(!url.chars().any(|c| c.is_whitespace() || UNSAFE.contains(&c)));
                        prop_assert!(url.chars().count() <= limits::RICH_LINK_MAX_CHARS);
                    }
                }
            }
        }
    }
}
