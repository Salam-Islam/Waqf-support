//! Langue d'une demande, détectée dans l'email (P1-T13c). Fonction pure, sans dépendance : l'écriture arabe se
//! reconnaît à ses lettres, une langue à écriture latine à ses mots les plus courants. On lit l'objet puis le texte
//! nouveau (sans citation ni signature, `quote::own_text`), jamais une adresse ni un lien. Dans le doute, la langue
//! reste inconnue : une langue fausse envoie les formules de l'email dans une langue que le contact ne lit pas.

use std::iter::once;

use crate::classify::Category;
use crate::quote::{own_text, quoted};
use crate::threading::SenderCheck;
use crate::{Locale, limits};

/// Langues écrites en lettres arabes (parmi les langues de droite à gauche de `Locale`).
const ARABIC_SCRIPT: [&str; 7] = ["ar", "fa", "ur", "ps", "sd", "ug", "ckb"];

/// Langues qui ne s'écrivent ni en lettres latines ni en lettres arabes : un en-tête qui en nomme une contredit un
/// texte latin.
const OTHER_SCRIPTS: [&str; 16] =
    ["he", "yi", "dv", "ru", "uk", "bg", "el", "zh", "ja", "ko", "hi", "bn", "th", "ka", "hy", "am"];

/// Codes de trois lettres qui ne nomment aucune langue (indéterminée, plusieurs, aucune, non codée).
const NOT_A_LANGUAGE: [&str; 4] = ["und", "mul", "zxx", "mis"];

/// Mots courants du persan qui ne sont pas des mots arabes, avec leurs deux orthographes (clavier persan ou arabe).
const PERSIAN_WORDS: &str = "است از را با در برای براي شود نیست نيست هست شما";

/// Début d'objet d'une réponse ou d'un transfert, avant le `:` : cet objet n'a pas été écrit dans ce message.
const REPLY_MARKS: [&str; 10] = ["re", "tr", "fwd", "fw", "aw", "wg", "rif", "r", "i", "رد"];

/// Mots les plus courants de chaque langue à écriture latine, en minuscules, séparés par une espace. Une apostrophe
/// coupe un mot : `l'heure` compte `l`. Un mot commun à plusieurs langues figure dans chacune : il ne départage pas.
const COMMON_WORDS: [(&str, &str); 8] = [
    (
        "fr",
        "le la les un une des du de et est en que qui pour dans pas ne je vous nous il elle sur au aux \
         avec ce cette mon ma notre votre sont ai avez mais ou merci bonjour plus a à j l d n c qu \
         comment depuis tout bien veux suis mes me se très si on son sa peut avons fait y tu êtes cela \
         par quand après dois faire être avoir leur alors aussi comme sans donc bonsoir voudrais pouvez \
         peux puis faut encore ça",
    ),
    (
        "en",
        "the and is are to of in it you i we that this for not on with have has my your our be can was \
         but please how do does from at hello thank thanks what when would will a there by us now all \
         everything need help since an as or if no me am they he been any hi so could should about their \
         were which some dear",
    ),
    (
        "it",
        "il lo la i gli le un una di e è che per non in con del della dei delle sono ho ha mi si ci come \
         ma anche più questo questa grazie buongiorno salve nostro nostra al alla nel nella da su se a l \
         sul sulla dell tutto bene adesso vi ciao niente cosa ora ancora molto dopo quando o ed ad devo \
         posso abbiamo vorrei vorremmo tutti miei mio mia nuovo potete perché senza dove fare essere ogni \
         loro",
    ),
    (
        "es",
        "el la los las un una de y es que en por para no con del se su mi nuestro nuestra hola gracias \
         pero como más está están tengo tiene hay lo al me nos muy cuando a desde qué después todo todos \
         mis favor puedo quiero otra ya sí queremos tenemos aunque acabo debo hacer este esta buenos días \
         tardes dónde puede pueden son ser sin porque",
    ),
    (
        "de",
        "der die das und ist nicht ich wir sie es ein eine zu mit für auf den dem von im in bitte danke \
         hallo kann wie aber auch unsere unser haben hat sind wird bei mein meine was nach uns ihr noch \
         nur wenn oder an so man einen einem wo seit guten kein keine bin habe können möchte vielen dank",
    ),
    (
        "nl",
        "de het een en is niet ik wij we je u van in op voor met dat die maar ook onze ons kan hoe hallo \
         bedankt zijn heeft hebben te bij naar er wordt mijn wat aan nog of als dan om zo wel geen mij \
         waar sinds wil alle deze dit graag goedenavond kunt kunnen",
    ),
    (
        "pt",
        "o a os as um uma de e é que em por para não com do da dos das se meu minha nosso nossa olá \
         obrigado mas como mais está tenho tem no na ao muito quando desde me te ou já só foi são temos \
         queremos onde posso quero todos meus minhas depois boa tarde bom dia devo fazer há sem porque \
         pode podem",
    ),
    (
        "tr",
        "ve bir bu için ile da de mi mü ne çok ama değil var yok merhaba teşekkürler lütfen nasıl ben biz \
         bize siz her şey daha gibi en istiyorum istiyoruz sonra kadar yeni artık bunu bunun mı mu o ki \
         olarak ya şu iyi hangi neden bana",
    ),
];

/// Écriture du texte lu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Script {
    /// Plus de la moitié des lettres sont arabes, et rien ne dit une autre langue.
    Arabic,
    /// Lettres arabes d'une langue qui n'est pas l'arabe (persan, ourdou, sindhi, pachto…).
    ArabicLettersOfAnotherLanguage,
    /// Plus de la moitié des lettres sont latines.
    Latin,
    /// Plus de la moitié des lettres sont d'une autre écriture (cyrillique, hébreu…).
    Other,
    /// Aucune écriture n'a plus de la moitié des lettres.
    Mixed,
    NoLetters,
}

/// Ce que la détection retient d'un texte : son écriture, son nombre de lettres et ses mots en minuscules.
#[derive(Debug)]
struct Reading {
    script: Script,
    letters: usize,
    words: Vec<String>,
}

impl Reading {
    fn of(text: &str) -> Self {
        let kept: Vec<&str> = text.split_whitespace().filter(|chunk| !is_address(chunk)).collect();
        let (mut arabic, mut not_arabic, mut latin, mut other) = (0_usize, 0_usize, 0_usize, 0_usize);
        for c in kept.iter().flat_map(|chunk| chunk.chars()).filter(|c| c.is_alphabetic()) {
            match c {
                // Signes de vocalisation : ce ne sont pas des lettres.
                '\u{064B}'..='\u{065F}' | '\u{0670}' => {}
                // Alphabet arabe, et ses formes de présentation.
                '\u{0621}'..='\u{064A}' | '\u{0671}' | '\u{FB50}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFF}' => arabic += 1,
                // Lettres ajoutées à l'alphabet arabe par d'autres langues (ک ی ے پ چ گ ڪ ږ ڤ…).
                '\u{0600}'..='\u{06FF}' | '\u{0750}'..='\u{077F}' | '\u{08A0}'..='\u{08FF}' => not_arabic += 1,
                '\u{0041}'..='\u{024F}' | '\u{1E00}'..='\u{1EFF}' => latin += 1,
                _ => other += 1,
            }
        }
        let split = kept.iter().flat_map(|chunk| chunk.split(|c: char| !c.is_alphabetic()));
        let words: Vec<String> = split.filter(|word| !word.is_empty()).map(str::to_lowercase).collect();
        let arabic_letters = arabic + not_arabic;
        let letters = arabic_letters + latin + other;
        let script = if letters == 0 {
            Script::NoLetters
        } else if arabic_letters * 2 > letters {
            let persian = distinct(&words, PERSIAN_WORDS, 1);
            if not_arabic * 100 >= arabic_letters * limits::LANGUAGE_NOT_ARABIC_PERCENT
                || persian >= limits::LANGUAGE_MIN_PERSIAN_WORDS
            {
                Script::ArabicLettersOfAnotherLanguage
            } else {
                Script::Arabic
            }
        } else if latin * 2 > letters {
            Script::Latin
        } else if other * 2 > letters {
            Script::Other
        } else {
            Script::Mixed
        };
        Self { script, letters, words }
    }

    fn long_enough(&self) -> bool {
        self.letters >= limits::LANGUAGE_MIN_LETTERS
    }

    /// Langue que le texte suffit à dire.
    fn language(&self) -> Option<Locale> {
        match self.script {
            _ if !self.long_enough() => None,
            Script::Arabic => Locale::parse("ar").ok(),
            Script::Latin => by_common_words(&self.words),
            Script::ArabicLettersOfAnotherLanguage | Script::Other | Script::Mixed | Script::NoLetters => None,
        }
    }

    /// Langue de l'en-tête `Content-Language`, s'il nomme une seule langue que le texte ne contredit pas.
    fn header_language(&self, value: &str) -> Option<Locale> {
        let locale = Locale::parse(value.trim()).ok()?;
        let code = locale.as_str();
        let arabic_letters = ARABIC_SCRIPT.contains(&code);
        let ours = COMMON_WORDS.iter().any(|(known, _)| *known == code);
        let agrees = match self.script {
            Script::NoLetters => true,
            Script::Arabic => arabic_letters,
            Script::ArabicLettersOfAnotherLanguage => arabic_letters && code != "ar",
            // Un texte assez long dans une de nos langues latines aurait été reconnu.
            Script::Latin => !arabic_letters && !OTHER_SCRIPTS.contains(&code) && (!ours || !self.long_enough()),
            Script::Other => !arabic_letters && !ours,
            Script::Mixed => false,
        };
        (agrees && !NOT_A_LANGUAGE.contains(&code)).then_some(locale)
    }
}

/// Langue de l'email, ou `None` (inconnue). Le corps décide s'il suffit ; sinon l'objet s'y ajoute, sauf celui d'une
/// réponse ou d'un transfert ; sinon l'en-tête `Content-Language`. Totale et déterministe.
#[must_use]
pub fn detect(subject: &str, body: &str, content_language: Option<&str>) -> Option<Locale> {
    let own = own_lines(body);
    let mut reading = Reading::of(&own);
    if let Some(language) = reading.language() {
        return Some(language);
    }
    if !is_reply(subject) {
        let with_subject: String = subject.chars().take(limits::LANGUAGE_DETECT_MAX_CHARS).chain(once('\n')).collect();
        reading = Reading::of(&(with_subject + &own));
    }
    reading.language().or_else(|| reading.header_language(content_language?))
}

/// Un texte écrit par une machine peut-il être en `lang` ? Non s'il est reconnu dans une autre langue, ou dans l'écriture d'une autre.
#[must_use]
pub fn plausible(lang: Locale, text: &str) -> bool {
    let reading = Reading::of(text);
    if let Some(found) = reading.language() {
        return found == lang;
    }
    let code = lang.as_str();
    let (arabic_letters, other) = (ARABIC_SCRIPT.contains(&code), OTHER_SCRIPTS.contains(&code));
    match reading.script {
        Script::Arabic => arabic_letters,
        Script::ArabicLettersOfAnotherLanguage => arabic_letters && code != "ar",
        Script::Latin => !arabic_letters && !other,
        Script::Other => other,
        Script::Mixed | Script::NoLetters => true,
    }
}

/// Ordre de priorité : langue choisie par la personne, puis langue détectée, puis langue du contact, sinon inconnue.
#[must_use]
pub fn resolve(chosen: Option<Locale>, detected: Option<Locale>, contact: Option<Locale>) -> Option<Locale> {
    chosen.or(detected).or(contact)
}

/// Langue qu'un message reçu peut donner à sa demande : seulement celle d'une personne (une réponse automatique ou un
/// avis de non-remise parle la langue d'un logiciel), seulement du contact de la demande (pas d'un tiers qui écrit
/// dans le fil), et jamais d'un message rattaché sans preuve de son expéditeur (`threading::attached_unverified`).
#[must_use]
pub fn for_request(
    message: Option<&Locale>,
    category: Category,
    sender: SenderCheck,
    unproven: bool,
) -> Option<&Locale> {
    message.filter(|_| category == Category::Human && sender == SenderCheck::Contact && !unproven)
}

/// Début de ce que la personne a écrit elle-même, sans les lignes citées (`>`) qui restent.
fn own_lines(body: &str) -> String {
    let lines = own_text(body).lines().filter(|line| !quoted(line));
    lines.flat_map(|line| line.chars().chain(once('\n'))).take(limits::LANGUAGE_DETECT_MAX_CHARS).collect()
}

fn is_address(chunk: &str) -> bool {
    chunk.contains("://") || chunk.contains('@') || chunk.starts_with("www.")
}

fn is_reply(subject: &str) -> bool {
    subject.split_once(':').is_some_and(|(mark, _)| REPLY_MARKS.contains(&mark.trim().to_lowercase().as_str()))
}

/// Nombre de mots différents du texte, d'au moins `min_chars` lettres, qui figurent dans la liste `common`.
fn distinct(words: &[String], common: &str, min_chars: usize) -> usize {
    let found = common.split(' ').filter(|c| c.chars().count() >= min_chars && words.iter().any(|word| word == c));
    found.count()
}

/// Langue dont les mots courants reviennent le plus, si elle en a assez et devance nettement la suivante.
fn by_common_words(words: &[String]) -> Option<Locale> {
    let hits = |common: &str| words.iter().filter(|word| common.split(' ').any(|c| c == word.as_str())).count();
    let mut scores: Vec<(usize, &str, &str)> =
        COMMON_WORDS.iter().map(|(code, common)| (hits(common), *code, *common)).collect();
    scores.sort_unstable_by(|a, b| b.cmp(a));
    let mut ranked = scores.into_iter();
    let (best_hits, best, common) = ranked.next()?;
    let second_hits = ranked.next().map_or(0, |(hits, _, _)| hits);
    let enough = best_hits >= limits::LANGUAGE_MIN_COMMON_WORDS
        && best_hits * 100 >= words.len() * limits::LANGUAGE_MIN_COMMON_PERCENT
        && distinct(words, common, limits::LANGUAGE_LONG_WORD_MIN_CHARS) >= limits::LANGUAGE_MIN_LONG_COMMON_WORDS;
    let clear = best_hits * 100 >= second_hits * limits::LANGUAGE_LEAD_PERCENT;
    if enough && clear { Locale::parse(best).ok() } else { None }
}
