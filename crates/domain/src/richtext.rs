//! Mise en forme d'un texte brut (P1-T19) : paragraphes, listes et liens, calculés par nous à partir du texte seul.
//! Aucun balisage reçu n'est interprété : le résultat est une suite de blocs que chaque affichage (email envoyé,
//! écran de la demande) échappe puis habille. Un lien n'est reconnu que s'il est écrit en entier (`http://` ou
//! `https://`) : son texte affiché est son adresse, il ne peut donc pas en montrer une autre.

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
    /// Lignes numérotées (`1. `, `2) `…) : la première porte le numéro 1.
    Numbered(Vec<Line>),
}

/// Découpe un texte en blocs. Une ligne vide sépare deux blocs ; aucun caractère visible n'est perdu, sauf les
/// marques de liste.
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
            (Some(Block::Bullets(items)), Mark::Bullet(rest))
            | (Some(Block::Numbered(items)), Mark::Number(_, rest)) => items.push(inline(&rest)),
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
    let number = line.get(..digits).filter(|d| (1..=3).contains(&d.len())).and_then(|d| d.parse::<u32>().ok());
    let rest = line.get(digits..).and_then(|r| r.strip_prefix(". ").or_else(|| r.strip_prefix(") "))).and_then(item);
    match (number, rest) {
        (Some(number), Some(rest)) => Mark::Number(number, rest),
        _ => Mark::None,
    }
}

/// Ponctuation qui suit souvent une adresse sans en faire partie.
const TRAILING: [char; 12] = ['.', ',', ';', ':', '!', '?', ')', ']', '»', '\'', '"', '…'];
/// Caractères qui ne figurent jamais dans un lien reconnu : ils pourraient sortir d'un attribut.
const UNSAFE: [char; 5] = ['"', '<', '>', '\'', '`'];

/// Longueur, en octets, de l'adresse web qui commence `rest`, ou rien.
fn link_len(rest: &str) -> Option<usize> {
    let scheme = ["https://", "http://"].iter().find(|s| rest.starts_with(**s))?;
    let token = rest.split(char::is_whitespace).next()?.trim_end_matches(TRAILING);
    let host = token.get(scheme.len()..)?;
    let ok = host.chars().next().is_some_and(char::is_alphanumeric)
        && !token.contains(UNSAFE)
        && token.chars().count() <= limits::RICH_LINK_MAX_CHARS;
    ok.then_some(token.len())
}

fn inline(line: &str) -> Line {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut rest = line;
    let mut after_word = false;
    while let Some(c) = rest.chars().next() {
        let found = if after_word { None } else { link_len(rest) };
        if let Some((url, tail)) = found.and_then(|len| rest.split_at_checked(len)) {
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
        let got = blocks("Pour corriger :\n- un\n* deux\n• trois\nfin\n1. ouvrir\n2) régler\n10. finir");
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

        /// Un lien reconnu est toujours une adresse complète, sans espace ni caractère d'attribut, et bornée.
        #[test]
        fn ac_p1_t19_links_are_always_safe_addresses(text in "[a-z :/.\"<>'\n-]{0,80}(https?://)?[a-z :/.\"<>'\n1-]{0,80}") {
            for block in blocks(&text) {
                let (Block::Paragraph(lines) | Block::Bullets(lines) | Block::Numbered(lines)) = block;
                for inline in lines.into_iter().flatten() {
                    if let Inline::Link(url) = inline {
                        prop_assert!(url.starts_with("https://") || url.starts_with("http://"));
                        prop_assert!(!url.chars().any(|c| c.is_whitespace() || matches!(c, '"' | '<' | '>' | '\'' | '`')));
                        prop_assert!(url.chars().count() <= limits::RICH_LINK_MAX_CHARS);
                    }
                }
            }
        }
    }
}
