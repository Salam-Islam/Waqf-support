//! Gardes de l'IA (AI §4, V5 à V7) : heures, avis religieux, compte de mosquée. Pures, à base de listes, en français,
//! anglais et arabe. Dans le doute elles bloquent : un humain répond, rien n'est perdu.
//!
//! Elles servent deux fois : sur la question masquée, avant tout appel au modèle ([`question`]), puis sur le texte rendu
//! ([`crate::verify`]).

use domain::response::fold;
use domain::search::normalize;

/// Sujet que l'IA ne traite jamais : une personne répond.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Reserved {
    #[error("horaire de prière demandé")]
    PrayerTime,
    #[error("avis religieux")]
    Religious,
    /// Compte ou propriété d'une mosquée (F-SENSITIVE-3).
    #[error("compte de mosquée")]
    MosqueAccount,
}

const PRAYERS: &str = "fajr fadjr sobh subh shuruq chourouk dhuhr dohr duhr zuhr dhohr asr maghrib icha isha jumua joumoua jumuah \
     iqama iqamah iftar imsak suhoor priere prieres prayer prayers salat salah adhan athan \
     فجر الفجر شروق الشروق ظهر الظهر عصر العصر مغرب المغرب عشاء العشاء جمعه الجمعه صلاه الصلاه اذان الاذان اقامه الاقامه";
const ASKS_TIME: [&str; 10] = [
    "quelle heure",
    "quelles heures",
    "what time",
    "when is",
    "when does",
    "quand est",
    "quand commence",
    "متي",
    "اي ساعه",
    "كم الساعه",
];
const RELIGIOUS: [&str; 46] = [
    "fatwa",
    "fatwas",
    "fatawa",
    "haram",
    "halal",
    "hallal",
    "madhhab",
    "madhab",
    "madhahib",
    "hanafi",
    "hanafite",
    "maliki",
    "malikite",
    "shafii",
    "chafiite",
    "hanbali",
    "hanbalite",
    "makruh",
    "makrouh",
    "bidaa",
    "bid ah",
    "fiqh",
    "charia",
    "sharia",
    "avis religieux",
    "religieusement",
    "est il permis",
    "est ce permis",
    "permis en islam",
    "priere valable",
    "priere valide",
    "prayer valid",
    "is it permissible",
    "religious ruling",
    "religiously",
    "islamic ruling",
    "allowed in islam",
    "حكم",
    "فتوي",
    "فتاوي",
    "حلال",
    "حرام",
    "مذهب",
    "يجوز",
    "مكروه",
    "بدعه",
];
const MOSQUES: &str = "mosquee mosquees mosque mosques masjid masjids مسجد مساجد جامع";
const ACCOUNTS: &str = "compte comptes propriete proprietaire proprietaires revendiquer revendication account accounts owner owners \
     ownership claim حساب حسابات ملكيه مالك";
/// Une réponse peut dire « voyez l'administrateur de votre mosquée » ; une question qui en parle va à une personne.
const ADMINS: &str =
    "admin admins administrateur administratrice administrateurs administrator gerant responsable مسوول مدير مشرف";

/// Particules collées au début d'un mot arabe.
const ARABIC_PREFIXES: [&str; 12] = ["وال", "بال", "فال", "كال", "ولل", "لل", "ال", "و", "ف", "ب", "ل", "ك"];

fn listed(list: &str, word: &str) -> bool {
    list.split_whitespace().any(|one| one == word)
}

/// Texte normalisé en mots séparés par une espace, une aux deux bouts.
fn words(text: &str) -> String {
    let normal = normalize(&text.chars().map(fold).collect::<String>());
    let words: Vec<&str> = normal.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).collect();
    format!(" {} ", words.join(" "))
}

/// Un mot de la liste, tel quel ou derrière une particule arabe.
fn any_listed(words: &str, list: &str) -> bool {
    words.split_whitespace().any(|word| {
        listed(list, word)
            || ARABIC_PREFIXES.iter().any(|prefix| word.strip_prefix(prefix).is_some_and(|bare| listed(list, bare)))
    })
}

fn any_phrase(words: &str, phrases: &[&str]) -> bool {
    phrases
        .iter()
        .any(|phrase| words.contains(&format!(" {phrase} ")) || any_listed(words, phrase) && !phrase.contains(' '))
}

/// V6 : le texte parle d'un avis religieux.
#[must_use]
pub fn religious(text: &str) -> bool {
    any_phrase(&words(text), &RELIGIOUS)
}

/// V7 : le texte parle du compte ou de la propriété d'une mosquée.
#[must_use]
pub fn mosque_account(text: &str) -> bool {
    let words = words(text);
    any_listed(&words, MOSQUES) && any_listed(&words, ACCOUNTS)
}

/// Regarde la question **avant** l'appel : la recherche peut trouver des sources pour elle (AI §3). Le texte est masqué.
#[must_use]
pub fn question(masked: &str) -> Option<Reserved> {
    let words = words(masked);
    if any_listed(&words, MOSQUES) && (any_listed(&words, ACCOUNTS) || any_listed(&words, ADMINS)) {
        Some(Reserved::MosqueAccount)
    } else if any_phrase(&words, &RELIGIOUS) {
        Some(Reserved::Religious)
    } else if any_listed(&words, PRAYERS) && any_phrase(&words, &ASKS_TIME) {
        Some(Reserved::PrayerTime)
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a> {
    Number(&'a str),
    Word(&'a str),
    Sign(char),
}

/// Nombres écrits en lettres qui peuvent dire une heure.
const NUMBER_WORDS: &str = "un une deux trois quatre cinq six sept huit neuf dix onze douze treize quatorze quinze seize vingt vingts \
     trente quarante cinquante one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen \
     sixteen seventeen eighteen nineteen twenty thirty forty fifty half quarter \
     واحده اثنان اثنتين ثلاث ثلاثه اربع اربعه خمس خمسه ست سته سبع سبعه ثمان ثماني ثمانيه تسع تسعه عشر عشره احدي \
     الواحده الثانيه الثالثه الرابعه الخامسه السادسه السابعه الثامنه التاسعه العاشره الحاديه";
const HOURS: &str = "h hs hr hrs heure heures uhr ساعه ساعات";
/// Moitiés de journée, y compris en arabe (`ص` matin, `م` soir).
const HALF_DAYS: &str = "am pm oclock صباحا مساء ظهرا فجرا ليلا عصرا ص م";
const NOONS: &str = "midi minuit noon midnight";
/// Ce qui suit une heure et la change : « et demie », « moins le quart », « du soir », « والنصف ».
const TAILS: &str =
    "demie demi quart matin soir صباحا مساء ظهرا فجرا ليلا عصرا والنصف والربع والثلث ربعا ثلثا ونصف وربع";
const GLUE: &str = "et moins le du de l apres الا";
const VERSIONS: &str = "v version versions ver release android ios اصدار الاصدار نسخه النسخه";
const BEFORE_TIME: &str = "a at vers around until by الساعه ساعه";

fn word_in(token: Option<&Token<'_>>, list: &str) -> bool {
    matches!(token, Some(Token::Word(word)) if listed(list, word))
}

fn sign_is(token: Option<&Token<'_>>, sign: char) -> bool {
    matches!(token, Some(Token::Sign(one)) if *one == sign)
}

/// Nombre d'un ou deux chiffres.
fn small(token: Option<&Token<'_>>) -> Option<u32> {
    match token {
        Some(Token::Number(digits)) if digits.len() <= 2 => digits.parse().ok(),
        _ => None,
    }
}

fn minutes(token: Option<&Token<'_>>) -> bool {
    matches!(token, Some(Token::Number(digits)) if digits.len() == 2) && small(token).is_some_and(|m| m < 60)
}

/// Texte replié pour la lecture des heures : `p.m.` et `o'clock` en un mot, virgule décimale arabe en point.
fn readable(text: &str) -> String {
    let folded: String = text.chars().map(|c| if c == '٫' { '.' } else { fold(c) }).collect();
    let normal = normalize(&folded);
    let normal = normal.replace("a.m", "am").replace("p.m", "pm");
    normal.replace("o'clock", "oclock").replace("o\u{2019}clock", "oclock").replace("o clock", "oclock")
}

fn tokens(text: &str) -> Vec<Token<'_>> {
    let kind = |c: char| {
        if c.is_ascii_digit() {
            0
        } else if c.is_alphabetic() {
            1
        } else {
            2
        }
    };
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let end = match kind(first) {
            2 => first.len_utf8(),
            one => rest.find(|c| kind(c) != one).unwrap_or(rest.len()),
        };
        let (piece, tail) = rest.split_at(end);
        match kind(first) {
            0 => out.push(Token::Number(piece)),
            1 => out.push(Token::Word(piece)),
            _ if first.is_whitespace() => {}
            _ => out.push(Token::Sign(first)),
        }
        rest = tail;
    }
    out
}

/// Nombre de jetons d'un numéro de version au début de `rest` (`6.12.3`, ou `2.30` après « version » ou `v`), ou 0.
fn version_len(before: Option<&Token<'_>>, rest: &[Token<'_>]) -> usize {
    let number = |at: usize| matches!(rest.get(at), Some(Token::Number(_)));
    if !number(0) {
        return 0;
    }
    let mut len = 1;
    while sign_is(rest.get(len), '.') && number(len + 1) {
        len += 2;
    }
    let hour_follows =
        sign_is(rest.get(len), ':') || word_in(rest.get(len), HOURS) || word_in(rest.get(len), HALF_DAYS);
    if !hour_follows && (len >= 5 || word_in(before, VERSIONS)) { len } else { 0 }
}

/// Nombre de jetons d'une heure au début de `rest`, ou 0. `near_prayer` : un nom de prière est juste avant.
fn time_len(before: Option<&Token<'_>>, rest: &[Token<'_>], near_prayer: bool) -> usize {
    let at = |n: usize| rest.get(n);
    if word_in(at(0), NOONS) {
        return usize::from(!(sign_is(before, '-') || word_in(before, "apres")));
    }
    if let Some(hour) = small(at(0)).filter(|hour| *hour <= 24) {
        let dotted = sign_is(at(1), '.');
        let sure =
            matches!(at(0), Some(Token::Number(d)) if d.len() == 2) || near_prayer || word_in(before, BEFORE_TIME);
        let half_day = word_in(at(3), HALF_DAYS);
        if minutes(at(2)) && (sign_is(at(1), ':') || word_in(at(1), HOURS) || dotted && (sure || half_day)) {
            return 3 + 2 * usize::from(sign_is(at(1), ':') && sign_is(at(3), ':') && minutes(at(4)));
        }
        if word_in(at(1), HALF_DAYS) || hour < 24 && word_in(at(1), HOURS) {
            return 2;
        }
        if near_prayer || matches!(before, Some(Token::Word(word)) if word.ends_with("ساعه")) {
            return 1 + usize::from(minutes(at(1)));
        }
        return 0;
    }
    // En lettres : « dix-sept heures », « five o'clock », « half past five », « الساعة الخامسة ».
    let mut run = 0;
    while word_in(at(run), NUMBER_WORDS) || run > 0 && (sign_is(at(run), '-') || word_in(at(run), "et and past to")) {
        run += 1;
    }
    let past = rest.iter().take(run).any(|token| word_in(Some(token), "past half quarter"));
    let said = matches!(before, Some(Token::Word(word)) if word.ends_with("ساعه"));
    if run == 0 {
        0
    } else if word_in(at(run), HOURS) || word_in(at(run), HALF_DAYS) {
        run + 1
    } else if said || near_prayer || past && run >= 3 {
        run
    } else {
        0
    }
}

/// Heures écrites dans le texte, chacune sous une forme repliée comparable à celle d'une citation (V5). Un chiffre d'une
/// autre écriture (ni ASCII, ni arabe) ou un dessin d'horloge compte pour une heure : on ne sait pas le lire.
#[must_use]
pub fn times(text: &str) -> Vec<String> {
    let text = readable(text);
    let unreadable = |c: &char| c.is_numeric() && !c.is_ascii_digit() || matches!(c, '\u{1F550}'..='\u{1F567}');
    let mut found: Vec<String> = text.chars().filter(unreadable).map(String::from).collect();
    let tokens = tokens(&text);
    let mut at = 0;
    let mut prayer_left = 0_u8;
    while let Some(token) = tokens.get(at) {
        let rest = tokens.get(at..).unwrap_or_default();
        let before = at.checked_sub(1).and_then(|n| tokens.get(n));
        let version = version_len(before, rest);
        let time = if version > 0 { 0 } else { time_len(before, rest, prayer_left > 0) };
        if time > 0 {
            let mut end = time;
            let mut last = time;
            while word_in(rest.get(end), TAILS)
                || word_in(rest.get(end), GLUE)
                || word_in(rest.get(end), HALF_DAYS)
                || word_in(rest.get(end), NUMBER_WORDS)
            {
                end += 1;
                if !word_in(rest.get(end - 1), GLUE) {
                    last = end;
                }
            }
            let form = rest.iter().take(last).map(|token| match token {
                Token::Number(piece) | Token::Word(piece) => (*piece).to_owned(),
                Token::Sign(sign) => sign.to_string(),
            });
            found.push(form.collect::<Vec<_>>().join(" "));
            at += last;
            continue;
        }
        prayer_left = if word_in(Some(token), PRAYERS) { 3 } else { prayer_left.saturating_sub(1) };
        at += version.max(1);
    }
    found
}
