//! Texte d'un email en HTML seul (audit du 22 déc. 2026, E10 et T5), pour la recherche, l'extrait et la citation. Il est
//! tiré du HTML **nettoyé** : ni script, ni style, et les bornes du nettoyage sont déjà passées. Calcul linéaire. Si le
//! nettoyage a refusé le HTML, `text_of_refused`.

use domain::limits;
use mail_parser::decoders::html::html_to_text;

use crate::html::CleanHtml;
use crate::parse::bounded;

const QUOTE_OPEN: &str = "<blockquote";
const QUOTE_CLOSE: &str = "</blockquote>";

/// Le texte de `html`, un bloc par ligne. Les lignes d'un `<blockquote>` commencent par `> `, comme dans un email en
/// texte brut : `domain::quote` y reconnaît donc le message cité. Une seule marque, quelle que soit la profondeur : des
/// citations imbriquées ne multiplient pas la taille.
#[must_use]
pub fn text(html: &CleanHtml) -> String {
    let html = html.as_str();
    let (mut out, mut depth, mut start) = (String::new(), 0_usize, 0_usize);
    // Le HTML nettoyé écrit ses balises en minuscules, sans espace avant le nom ; un `<` du texte y est échappé.
    for (at, _) in html.match_indices('<') {
        let tag = html.get(at..).unwrap_or_default();
        let opens = tag.starts_with(QUOTE_OPEN);
        if !opens && !tag.starts_with(QUOTE_CLOSE) {
            continue;
        }
        push(&mut out, html.get(start..at).unwrap_or_default(), depth > 0);
        depth = if opens { depth + 1 } else { depth.saturating_sub(1) };
        start = at;
    }
    // Le HTML nettoyé ferme tous ses éléments : la fin n'est jamais dans une citation.
    push(&mut out, html.get(start..).unwrap_or_default(), false);
    bounded(out.trim(), limits::PARSED_MAX_BODY_CHARS)
}

/// Le texte d'un HTML que le nettoyage a refusé : sans lui, un email en HTML seul n'aurait aucun corps. Simple suppression
/// des balises, sans arbre ni citation reconnue ; le résultat est du texte, toujours échappé à l'affichage.
#[must_use]
pub fn text_of_refused(received: &str) -> String {
    bounded(html_to_text(received).trim(), limits::PARSED_MAX_BODY_CHARS)
}

fn push(out: &mut String, html: &str, quoted: bool) {
    for line in html_to_text(html).trim().lines() {
        if quoted {
            out.push_str("> ");
        }
        out.push_str(line);
        out.push('\n');
    }
}
