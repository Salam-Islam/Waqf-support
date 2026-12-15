//! Langue d'une demande, détectée dans l'email (P1-T13c). Fonction pure, sans dépendance : l'écriture arabe se
//! reconnaît à ses lettres, une langue à écriture latine à ses mots les plus courants. On lit l'objet puis le texte
//! nouveau (sans citation ni signature, `quote::own_text`), jamais une adresse ni un lien. Dans le doute, la langue
//! reste inconnue : une langue fausse envoie les formules de l'email dans une langue que le contact ne lit pas.

use std::iter::once;

use crate::quote::own_text;
use crate::{Locale, limits};

/// Langues écrites en lettres arabes (parmi les langues de droite à gauche de `Locale`).
const ARABIC_SCRIPT: [&str; 7] = ["ar", "fa", "ur", "ps", "sd", "ug", "ckb"];

/// Lettres du persan, de l'ourdou et de leurs voisines, qu'un clavier arabe n'écrit pas : ک ی ے ہ ھ پ چ ژ گ ٹ ڈ ڑ ں.
const NOT_ARABIC_LETTERS: [char; 13] = [
    '\u{06A9}', '\u{06CC}', '\u{06D2}', '\u{06C1}', '\u{06BE}', '\u{067E}', '\u{0686}', '\u{0698}', '\u{06AF}',
    '\u{0679}', '\u{0688}', '\u{0691}', '\u{06BA}',
];

/// Mots les plus courants de chaque langue à écriture latine, en minuscules, séparés par une espace. Une apostrophe
/// coupe un mot : `l'heure` compte `l`. Un mot commun à plusieurs langues figure dans chacune : il ne départage pas.
const COMMON_WORDS: [(&str, &str); 8] = [
    (
        "fr",
        "le la les un une des du de et est en que qui pour dans pas ne je vous nous il elle sur au aux \
         avec ce cette mon ma notre votre sont ai avez mais ou merci bonjour plus a à j l d n c qu s \
         comment depuis tout bien veux suis mes me se très si on son sa peut avons fait y tu êtes cela \
         par quand",
    ),
    (
        "en",
        "the and is are to of in it you i we that this for not on with have has my your our be can was \
         but please how do does from at hello thank thanks what when would will a there by us now all \
         everything need help since an as or if no me am they he been any hi so",
    ),
    (
        "it",
        "il lo la i gli le un una di e è che per non in con del della dei delle sono ho ha mi si ci come \
         ma anche più questo questa grazie buongiorno salve nostro nostra al alla nel nella da su se a l \
         sul sulla dell tutto bene adesso vi ciao niente cosa ora ancora molto dopo quando o ed ad devo \
         posso",
    ),
    (
        "es",
        "el la los las un una de y es que en por para no con del se su mi nuestro nuestra hola gracias \
         pero como más está están tengo tiene hay lo al me nos muy cuando a desde qué después todo todos \
         mis favor puedo quiero otra ya sí queremos tenemos",
    ),
    (
        "de",
        "der die das und ist nicht ich wir sie es ein eine zu mit für auf den dem von im in bitte danke \
         hallo kann wie aber auch unsere unser haben hat sind wird bei mein meine was nach uns ihr noch \
         nur wenn oder an so man einen einem wo seit",
    ),
    (
        "nl",
        "de het een en is niet ik wij we je u van in op voor met dat die maar ook onze ons kan hoe hallo \
         bedankt zijn heeft hebben te bij naar er wordt mijn wat aan nog of als dan om zo wel geen mij \
         waar sinds",
    ),
    (
        "pt",
        "o a os as um uma de e é que em por para não com do da dos das se meu minha nosso nossa olá \
         obrigado mas como mais está tenho tem no na ao muito quando desde me te ou já só foi são temos \
         queremos onde posso quero todos meus minhas depois",
    ),
    (
        "tr",
        "ve bir bu için ile da de mi mü ne çok ama değil var yok merhaba teşekkürler lütfen nasıl ben biz \
         bize siz her şey daha gibi en istiyorum istiyoruz sonra kadar yeni artık bunu bunun mı mu o ki \
         olarak ya şu iyi",
    ),
];

/// Écriture qui porte plus de la moitié des lettres du texte lu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Script {
    Arabic,
    /// Lettres arabes d'une langue qui n'est pas l'arabe (persan, ourdou…).
    ArabicLettersOfAnotherLanguage,
    Latin,
    /// Autre écriture, mélange sans majorité, ou aucune lettre.
    Unclear,
}

#[derive(Debug, Default)]
struct Letters {
    arabic: usize,
    not_arabic: usize,
    latin: usize,
    other: usize,
}

impl Letters {
    fn count(kept: &[&str]) -> Self {
        let mut letters = Self::default();
        for c in kept.iter().flat_map(|chunk| chunk.chars()).filter(|c| c.is_alphabetic()) {
            match c {
                '\u{0600}'..='\u{06FF}'
                | '\u{0750}'..='\u{077F}'
                | '\u{08A0}'..='\u{08FF}'
                | '\u{FB50}'..='\u{FDFF}'
                | '\u{FE70}'..='\u{FEFF}' => {
                    letters.arabic += 1;
                    letters.not_arabic += usize::from(NOT_ARABIC_LETTERS.contains(&c));
                }
                '\u{0041}'..='\u{024F}' | '\u{1E00}'..='\u{1EFF}' => letters.latin += 1,
                _ => letters.other += 1,
            }
        }
        letters
    }

    fn total(&self) -> usize {
        self.arabic + self.latin + self.other
    }

    fn script(&self) -> Script {
        if self.arabic * 2 > self.total() {
            if self.not_arabic * 100 >= self.arabic * limits::LANGUAGE_NOT_ARABIC_PERCENT {
                return Script::ArabicLettersOfAnotherLanguage;
            }
            return Script::Arabic;
        }
        if self.latin * 2 > self.total() { Script::Latin } else { Script::Unclear }
    }
}

/// Langue de l'email, ou `None` (inconnue). Le texte décide s'il suffit ; sinon l'en-tête `Content-Language`, quand il
/// ne nomme qu'une langue et ne contredit pas l'écriture du texte. Totale et déterministe.
#[must_use]
pub fn detect(subject: &str, body: &str, content_language: Option<&str>) -> Option<Locale> {
    let text = read(subject, body);
    let kept: Vec<&str> = text.split_whitespace().filter(|chunk| !is_address(chunk)).collect();
    let letters = Letters::count(&kept);
    let script = letters.script();
    let from_text = match script {
        _ if letters.total() < limits::LANGUAGE_MIN_LETTERS => None,
        Script::Arabic => Locale::parse("ar").ok(),
        Script::Latin => by_common_words(&kept),
        Script::ArabicLettersOfAnotherLanguage | Script::Unclear => None,
    };
    from_text.or_else(|| from_header(content_language?, script))
}

/// Ordre de priorité : langue choisie par la personne, puis langue détectée, puis langue du contact, sinon inconnue.
#[must_use]
pub fn resolve(chosen: Option<Locale>, detected: Option<Locale>, contact: Option<Locale>) -> Option<Locale> {
    chosen.or(detected).or(contact)
}

/// Début de ce qui est lu : l'objet, puis le texte nouveau sans ses lignes citées (`>`).
fn read(subject: &str, body: &str) -> String {
    let new = own_text(body);
    let lines = new.lines().filter(|line| !line.trim_start().starts_with('>'));
    let chars = once(subject).chain(lines).flat_map(|line| line.chars().chain(once('\n')));
    chars.take(limits::LANGUAGE_DETECT_MAX_CHARS).collect()
}

fn is_address(chunk: &str) -> bool {
    chunk.contains("://") || chunk.contains('@') || chunk.starts_with("www.")
}

fn from_header(value: &str, script: Script) -> Option<Locale> {
    let locale = Locale::parse(value.trim()).ok()?;
    let arabic_letters = ARABIC_SCRIPT.contains(&locale.as_str());
    let agrees = match script {
        Script::Arabic => arabic_letters,
        Script::ArabicLettersOfAnotherLanguage => arabic_letters && locale.as_str() != "ar",
        Script::Latin => !arabic_letters,
        Script::Unclear => true,
    };
    agrees.then_some(locale)
}

/// Langue dont les mots courants reviennent le plus, si elle en a assez et devance nettement la suivante.
fn by_common_words(kept: &[&str]) -> Option<Locale> {
    let split = kept.iter().flat_map(|chunk| chunk.split(|c: char| !c.is_alphabetic()));
    let words: Vec<String> = split.filter(|word| !word.is_empty()).map(str::to_lowercase).collect();
    let hits = |common: &str| words.iter().filter(|word| common.split(' ').any(|c| c == word.as_str())).count();
    let mut scores: Vec<(usize, &str)> = COMMON_WORDS.iter().map(|(code, common)| (hits(common), *code)).collect();
    scores.sort_unstable_by(|a, b| b.cmp(a));
    let mut ranked = scores.into_iter();
    let (best_hits, best) = ranked.next()?;
    let second_hits = ranked.next().map_or(0, |(hits, _)| hits);
    let enough = best_hits >= limits::LANGUAGE_MIN_COMMON_WORDS
        && best_hits * 100 >= words.len() * limits::LANGUAGE_MIN_COMMON_PERCENT;
    let clear = best_hits * 100 >= second_hits * limits::LANGUAGE_LEAD_PERCENT;
    if enough && clear { Locale::parse(best).ok() } else { None }
}
