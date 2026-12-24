//! Le début d'un article en une ligne de texte simple (P4-T2a) : ce qu'un moteur de recherche montre sous le titre.

use domain::article::{ArticleBody, displayable};
use domain::limits::HELP_EXCERPT_WORDS_BEFORE;
use domain::search::{Words, normalize};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};

/// Au plus `max` caractères du texte, coupés entre deux mots et finis par « … » s'il en reste. Titres, blocs de code,
/// images et HTML brut sont passés ; vide si l'article n'a rien d'autre. Le texte rendu n'est pas échappé.
#[must_use]
pub fn summary(body: &ArticleBody, max: usize) -> String {
    cut(&plain(body), max)
}

/// Le texte simple d'un article, sur une ligne.
fn plain(body: &ArticleBody) -> String {
    let mut out = String::new();
    let mut skipped = 0_usize;
    for event in Parser::new(body.as_str()) {
        match event {
            Event::Start(Tag::Heading { .. } | Tag::CodeBlock(_) | Tag::Image { .. }) => skipped += 1,
            Event::End(TagEnd::Heading(_) | TagEnd::CodeBlock | TagEnd::Image) => skipped = skipped.saturating_sub(1),
            Event::Text(text) | Event::Code(text) if skipped == 0 => {
                out.extend(text.chars().filter(|c| displayable(*c)));
            }
            Event::SoftBreak | Event::HardBreak | Event::End(TagEnd::Paragraph | TagEnd::Item) => out.push(' '),
            _ => {}
        }
    }
    out
}

fn cut(text: &str, max: usize) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let line = words.join(" ");
    if line.chars().count() <= max {
        return line;
    }
    // Une place de moins, pour « … ». Un seul mot trop long (langue sans espaces) est coupé où il faut.
    let kept: String = line.chars().take(max.saturating_sub(1)).collect();
    let whole = line.get(kept.len()..).is_some_and(|rest| rest.starts_with(' '));
    let end = if whole { kept.len() } else { kept.rfind(' ').unwrap_or(kept.len()) };
    format!("{}…", kept.get(..end).unwrap_or_default().trim_end())
}

/// Au plus `max` caractères autour du premier mot de l'article qui contient un des mots cherchés ; à défaut, son début.
#[must_use]
pub fn excerpt(body: &ArticleBody, words: &Words, max: usize) -> String {
    let text = plain(body);
    let parts: Vec<&str> = text.split_whitespace().collect();
    let holds = |part: &&str| {
        let part = normalize(part);
        words.as_slice().iter().any(|word| part.contains(word.as_str()))
    };
    let start = parts.iter().position(holds).unwrap_or(0).saturating_sub(HELP_EXCERPT_WORDS_BEFORE);
    let shown = parts.get(start..).unwrap_or_default().join(" ");
    if start == 0 { cut(&shown, max) } else { cut(&format!("… {shown}"), max) }
}
