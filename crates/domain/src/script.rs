//! Écritures admises par langue (BOT §4, P5-T1a2) : un texte du bot ne mélange pas les alphabets, ce qui ferme la
//! porte aux lettres d'aspect identique venues d'une autre écriture (`о` cyrillique dans un mot français).
//! Les langues à écriture arabe admettent aussi l'alphabet latin (noms de produits). Une langue absente de ces deux
//! listes n'est pas encore servie par le bot : l'y ajouter quand une association en a besoin.

use crate::Locale;

/// Langues écrites en alphabet latin.
const LATIN_LANGUAGES: [&str; 28] = [
    "fr", "en", "es", "de", "it", "pt", "nl", "tr", "id", "ms", "sq", "bs", "sw", "ha", "so", "wo", "ff", "ro", "pl",
    "sv", "da", "no", "fi", "cs", "hr", "sl", "az", "uz",
];

/// Langues écrites en alphabet arabe.
const ARABIC_LANGUAGES: [&str; 7] = ["ar", "fa", "ur", "ps", "ckb", "sd", "ug"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    /// Chiffres, ponctuation, symboles et émojis, admis dans toute langue.
    Common,
    Latin,
    Arabic,
    Other,
}

fn class(c: char) -> Class {
    match c {
        'a'..='z'
        | 'A'..='Z'
        | '\u{C0}'..='\u{D6}'
        | '\u{D8}'..='\u{F6}'
        | '\u{F8}'..='\u{24F}'
        | '\u{300}'..='\u{36F}'
        | '\u{1E00}'..='\u{1EFF}' => Class::Latin,
        '\u{0}'..='\u{7F}'
        | '\u{A0}'..='\u{BF}'
        | '\u{D7}'
        | '\u{F7}'
        | '\u{2000}'..='\u{200A}'
        | '\u{2010}'..='\u{2027}'
        | '\u{202F}'..='\u{205F}'
        | '\u{20A0}'..='\u{20C0}'
        | '\u{2116}'
        | '\u{2120}'
        | '\u{2122}'
        | '\u{2190}'..='\u{21FF}'
        | '\u{2300}'..='\u{23FF}'
        | '\u{2460}'..='\u{24FF}'
        | '\u{25A0}'..='\u{27BF}'
        | '\u{2B00}'..='\u{2BFF}'
        // Sélecteur de présentation d'un émoji (❤️) : `response::check_chars` ne l'admet que derrière un symbole.
        | '\u{FE0F}'
        // Formules en un seul caractère (ﷺ, ﷻ, ﷽), écrites telles quelles dans toute langue.
        | '\u{FDFA}' | '\u{FDFB}' | '\u{FDFD}'
        | '\u{1F000}'..='\u{1FAFF}' => Class::Common,
        '\u{600}'..='\u{6FF}'
        | '\u{750}'..='\u{77F}'
        | '\u{870}'..='\u{8FF}'
        | '\u{FB50}'..='\u{FDFF}'
        | '\u{FE70}'..='\u{FEFF}' => Class::Arabic,
        _ => Class::Other,
    }
}

/// Vrai si chaque caractère du texte appartient à une écriture admise pour la langue.
pub fn fits(locale: &Locale, text: &str) -> bool {
    let code = locale.as_str();
    let arabic = ARABIC_LANGUAGES.contains(&code);
    if !arabic && !LATIN_LANGUAGES.contains(&code) {
        return false;
    }
    text.chars().all(|c| match class(c) {
        Class::Common | Class::Latin => true,
        Class::Arabic => arabic,
        Class::Other => false,
    })
}
