//! Salutation d'ouverture d'un message (P1-T30) : l'aperçu d'une liste la saute, pour montrer ce que la personne demande. Le
//! message lui-même n'est jamais touché. Dans le doute, rien n'est sauté : un morceau ne compte que si tous ses mots sont de
//! salutation et s'il finit par un signe ou une fin de ligne (« Salam l'écran est noir » reste entier).

use crate::limits::{GREETING_MAX_PARTS, GREETING_MAX_WORDS};

/// Mots qui saluent à eux seuls, comme les rend [`plain`].
const GREETINGS: [&str; 34] = [
    "salam",
    "salem",
    "salaam",
    "selam",
    "salamou",
    "salamu",
    "assalam",
    "assalamu",
    "assalamou",
    "assalamo",
    "asalam",
    "essalem",
    "bonjour",
    "bonsoir",
    "salut",
    "hello",
    "hi",
    "hey",
    "dear",
    "madame",
    "monsieur",
    "mesdames",
    "messieurs",
    "cher",
    "chers",
    "chère",
    "chères",
    "السلام",
    "سلام",
    "مرحبا",
    "أهلا",
    "اهلا",
    "تحية",
    "hallo",
];
/// Mots qui accompagnent une salutation, jamais seuls.
const COMPANIONS: [&str; 44] = [
    "as",
    "es",
    "aleykoum",
    "aleykum",
    "aleikoum",
    "aleikum",
    "alaykoum",
    "alaykum",
    "alaikoum",
    "alaikum",
    "alikoum",
    "alaykom",
    "wa",
    "wr",
    "wb",
    "rahmatullah",
    "rahmatullahi",
    "rahmatoullah",
    "rahmatoullahi",
    "barakatuh",
    "barakatuhu",
    "barakatou",
    "barakatouh",
    "à",
    "a",
    "tous",
    "toutes",
    "et",
    "l'équipe",
    "équipe",
    "team",
    "all",
    "there",
    "everyone",
    "sir",
    "madam",
    "عليكم",
    "ورحمة",
    "رحمة",
    "الله",
    "وبركاته",
    "تعالى",
    "طيبة",
    "وسهلا",
];

/// Pas le deux-points : « Essalem : écran noir » nomme peut-être une mosquée.
fn ends_part(c: char) -> bool {
    matches!(c, ',' | '.' | '!' | ';' | '،' | '؛' | '…' | '\n' | '\r')
}

/// Un mot comparable : minuscules, apostrophe droite, sans signe de voyelle arabe.
fn plain(word: &str) -> String {
    word.chars()
        .filter(|c| !matches!(c, '\u{64B}'..='\u{652}'))
        .flat_map(char::to_lowercase)
        .map(|c| if c == '’' { '\'' } else { c })
        .collect()
}

fn greets(part: &str) -> bool {
    let words: Vec<String> = part
        .split(|c: char| c.is_whitespace() || c == '-')
        .filter(|w| !w.is_empty())
        .take(GREETING_MAX_WORDS + 1)
        .map(plain)
        .collect();
    words.len() <= GREETING_MAX_WORDS
        && words.iter().any(|w| GREETINGS.contains(&w.as_str()))
        && words.iter().all(|w| GREETINGS.contains(&w.as_str()) || COMPANIONS.contains(&w.as_str()))
}

/// Le texte après ses salutations d'ouverture ; le texte entier s'il n'y en a pas, ou s'il ne resterait rien à lire.
#[must_use]
pub fn after_greeting(text: &str) -> &str {
    let mut rest = text.trim_start();
    for _ in 0..GREETING_MAX_PARTS {
        let Some((part, after)) = rest.split_once(ends_part) else { break };
        if !greets(part) {
            break;
        }
        rest = after.trim_start_matches(|c: char| ends_part(c) || c.is_whitespace());
    }
    if rest.chars().any(char::is_alphanumeric) { rest } else { text }
}

#[cfg(test)]
mod tests {
    use super::after_greeting;

    #[test]
    fn ac_p1_t30_preview_skips_an_opening_greeting() {
        for (text, kept) in [
            ("Salam aleykoum,\n\nL'écran est noir.", "L'écran est noir."),
            ("Assalamu alaykum wa rahmatullahi wa barakatuh\nHow can we", "How can we"),
            ("As-salam aleikoum ! Bonjour à tous, l'heure est fausse", "l'heure est fausse"),
            ("Bonjour Madame, Monsieur,\nJe", "Je"),
            ("Bonjour à toute l’équipe,\nJe", "Bonjour à toute l’équipe,\nJe"),
            ("Bonjour l’équipe…\nJe", "Je"),
            ("  Hi all; it stopped", "it stopped"),
            ("السلامُ عليكم ورحمة الله وبركاته،\nالشاشة لا تعمل", "الشاشة لا تعمل"),
            ("مرحبا\r\nكيف أغير المسجد؟", "كيف أغير المسجد؟"),
        ] {
            assert_eq!(after_greeting(text), kept, "{text}");
        }
    }

    #[test]
    fn ac_p1_t30_preview_keeps_any_doubt() {
        for text in [
            "Salam l'écran est noir, merci",
            "Salam",
            "Salam aleykoum !",
            "Bonjour,\n\n...",
            "Salam de Lyon, rien ne marche",
            "à tous, une question",
            "Essalem : écran noir",
            "L'écran est noir. Bonjour, Salam",
            "hi hi hi hi hi hi hi hi hi, suite",
            "",
        ] {
            assert_eq!(after_greeting(text), text, "{text}");
        }
        // Huit mots au plus par morceau, trois morceaux au plus.
        assert_eq!(after_greeting("hi hi hi hi hi hi hi hi, suite"), "suite");
        assert_eq!(after_greeting("hi, hi, hi, hi, suite"), "hi, suite");
    }
}
