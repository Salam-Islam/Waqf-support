//! Données personnelles que la forme seule d'un mot ne trahit pas (AI §5) : valeurs du contact déjà connues (nom,
//! adresse), nom annoncé (« je m'appelle … »), adresse postale (« 12 rue … »), mot de passe ou code secret annoncé.
//! Règles à mots repères, sans dictionnaire : elles laissent passer un nom ou une adresse écrits autrement (limites
//! écrites dans AI §5).

use domain::{limits, parole};

use crate::llm::LlmError;
use crate::redact::{Kind, Span, sign};

/// Valeur du contact connue de l'appelant, cherchée sans tenir compte de la casse ni des accents.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Known<'a> {
    /// Nom affiché : le nom entier, puis chacun de ses mots d'au moins trois lettres, sauf ceux d'un lieu.
    Name(&'a str),
    /// Valeur entière seulement (adresse postale, référence).
    Exact(&'a str),
}

/// Listes séparées par `|`. Mots de prière et du métier : jamais masqués seuls, même s'ils sont aussi un nom (Iman,
/// Islam) ; en arabe, sans « ال ».
const COMMON: &str = "fajr|dhuhr|dohr|asr|maghrib|isha|icha|salah|salat|jumua|jumuah|adhan|iqama|iman|islam|ramadan|imam|\
    support|contact|les|des|the|فجر|ظهر|عصر|مغرب|عشاء|صلاة|جمعة|اذان|اقامة|ايمان|اسلام|رمضان|امام";
/// Mots de lieu d'un nom affiché : ni eux ni le mot qui les suit (« Mosquée de Lyon ») ne sont masqués seuls.
const PLACES: &str = "mosquee|mosque|masjid|centre|center|association|islamique|islamic|culturel|مسجد|جامع|جمعية|مركز";

/// Repères repliés par [`parole::fold`] : minuscules, sans accents, alif simple.
const SECRET_CUES: &str = "mot de passe|mots de passe|mdp|password|passwd|pwd|passcode|code pin|pin code|pin|otp|code secret|\
    code d acces|code de verification|code de confirmation|code de securite|code de connexion|\
    verification code|security code|access code|كلمة السر|كلمة المرور|كلمة سري|كلمة مروري|الرقم السري|\
    الرمز السري|رمز التحقق|رمز الدخول";
const SECRET_LINKS: &[&str] = &["est", "c est", "is", "etait", "was", "هو", "هي"];

const NAME_CUES: &str = "je m appelle|mon nom est|my name is|my name s|اسمي";
/// Champs d'un formulaire : repères seulement devant `:`.
const NAME_LABELS: &str = "nom|prenom|name|الاسم";
const NAME_PARTICLES: &[&str] = &["ben", "bin", "ibn", "al", "el", "abu", "abou", "بن", "ابن", "ابو", "عبد"];

const STREETS_BEFORE: &[&str] =
    &["rue", "avenue", "av", "boulevard", "bd", "chemin", "allee", "impasse", "place", "route", "quai", "square"];
const STREETS_AFTER: &[&str] =
    &["street", "st", "road", "rd", "avenue", "ave", "lane", "drive", "way", "square", "court"];
const STREETS_ARABIC: &[&str] = &["شارع", "نهج", "زنقة"];
const STREET_LEADS: &[&str] = &["de", "du", "des", "la", "le", "les", "l", "d"];

/// Un mot (lettres et chiffres) du texte et sa forme repliée.
struct Word {
    start: usize,
    end: usize,
    norm: String,
}

impl Word {
    fn is(&self, list: &[&str]) -> bool {
        list.contains(&self.norm.as_str())
    }

    /// Nombre d'au moins `min` et d'au plus `max` chiffres.
    fn is_number(&self, min: usize, max: usize) -> bool {
        (min..=max).contains(&self.norm.chars().count()) && self.norm.chars().all(char::is_numeric)
    }
}

fn words(text: &[char]) -> Vec<Word> {
    let letter = |c: char| c.is_alphanumeric() || matches!(c, '\u{0300}'..='\u{036F}');
    let mut found = Vec::new();
    let mut at = 0;
    for run in text.split(|&c| !letter(c)) {
        let end = at + run.len();
        if !run.is_empty() {
            found.push(Word { start: at, end, norm: parole::fold(&run.iter().collect::<String>()) });
        }
        at = end + 1;
    }
    found
}

struct Reader<'a> {
    text: &'a [char],
    words: Vec<Word>,
}

impl Reader<'_> {
    fn between(&self, word: usize) -> &[char] {
        let bounds = self.words.get(word).zip(self.words.get(word + 1));
        bounds.and_then(|(a, b)| self.text.get(a.end..b.start)).unwrap_or_default()
    }

    /// Les mots `word` et `word + 1` se suivent dans une même expression : espace, apostrophe ou trait d'union.
    fn joined(&self, word: usize) -> bool {
        let gap = self.between(word);
        let short = self.words.get(word).is_some_and(|w| w.is(&["av", "bd", "st"]));
        let link =
            |c: &char| matches!(c, '\'' | '’' | '-') || (short && *c == '.') || (c.is_whitespace() && *c != '\n');
        (1..=3).contains(&gap.len()) && gap.iter().all(link)
    }

    /// Dernier mot de `phrase` si elle commence au mot `at`, avec au plus quatre signes et une fin de ligne entre deux.
    fn phrase<'p>(&self, at: usize, phrase: impl Iterator<Item = &'p str>) -> Option<usize> {
        let mut last = None;
        for part in phrase {
            let (next, gap) = last.map_or((at, &[][..]), |word| (word + 1, self.between(word)));
            let same = self.words.get(next).is_some_and(|w| w.norm == part);
            if !same || gap.len() > 4 || gap.iter().filter(|c| **c == '\n').count() > 1 {
                return None;
            }
            last = Some(next);
        }
        last
    }

    fn cue(&self, at: usize, cues: &str) -> Option<usize> {
        cues.split('|').filter_map(|cue| self.phrase(at, cue.split(' '))).max()
    }

    fn initial(&self, word: usize) -> char {
        self.words.get(word).map_or(' ', |w| sign(self.text, w.start))
    }

    fn capital(&self, word: usize) -> bool {
        self.initial(word).is_uppercase()
    }

    fn span(&self, first: usize, last: usize, kind: Kind) -> Option<Span> {
        Some((self.words.get(first)?.start, self.words.get(last)?.end, kind))
    }

    /// Valeurs connues : le nom entier avant ses mots. Une lettre arabe collée devant (« et », « à ») est admise.
    fn known(&self, known: &[Known<'_>], spans: &mut Vec<Span>) {
        for value in known {
            let (text, kind, name) = match value {
                Known::Name(text) => (text, Kind::Name, true),
                Known::Exact(text) => (text, Kind::Address, false),
            };
            let folded: Vec<char> = text.chars().map(domain::response::fold).collect();
            let parts: Vec<String> = words(&folded).into_iter().map(|w| w.norm).collect();
            let listed =
                |part: &str, list: &str| list.split('|').any(|word| word == part.strip_prefix("ال").unwrap_or(part));
            let telling = |part: &String| part.chars().count() > 2 && !listed(part, COMMON) && !listed(part, PLACES);
            // Le mot qui suit un mot de lieu (« Mosquée de Lyon ») nomme le lieu, pas la personne.
            let place = |at: usize| {
                let before = parts.iter().take(at).rev().find(|part| !STREET_LEADS.contains(&part.as_str()));
                before.is_some_and(|part| listed(part, PLACES))
            };
            let alone: Vec<&String> = parts
                .iter()
                .enumerate()
                .filter(|&(at, part)| name && telling(part) && !place(at))
                .map(|p| p.1)
                .collect();
            if parts.len() < 2 && !parts.iter().any(telling) {
                continue;
            }
            for at in 0..self.words.len() {
                if let Some(last) = self.phrase(at, parts.iter().map(String::as_str)) {
                    spans.extend(self.span(at, last, kind));
                }
            }
            for word in &self.words {
                let bare = word.norm.strip_prefix(['و', 'ل', 'ب', 'ف']).unwrap_or(&word.norm);
                if alone.iter().any(|part| **part == word.norm || *part == bare) {
                    spans.push((word.start, word.end, kind));
                }
            }
        }
    }

    /// Nom annoncé : le mot qui suit le repère, puis les mots à majuscule (deux mots au plus sans majuscules, en arabe).
    fn name(&self, at: usize) -> Option<Span> {
        let label = self.cue(at, NAME_LABELS).filter(|&last| self.between(last).contains(&':'));
        let first = self.cue(at, NAME_CUES).or(label)? + 1;
        let plain = |c: &char| *c == ':' || (c.is_whitespace() && *c != '\n');
        if !self.between(first - 1).iter().all(plain) || !self.initial(first).is_alphabetic() {
            return None;
        }
        let particle = |w: usize| self.words.get(w).is_some_and(|w| w.is(NAME_PARTICLES));
        let last = self.extend(first, 3, |w| {
            let initial = self.initial(w + 1);
            let caseless = initial.is_alphabetic() && !initial.is_lowercase() && w == first;
            self.capital(w + 1) || caseless || particle(w + 1) || particle(w)
        });
        self.span(first, last, Kind::Name)
    }

    /// Adresse postale : numéro et voie (« 12 bis rue des Lilas », « 12 Baker Street », « شارع … »), puis code postal et
    /// ville s'ils suivent.
    fn address(&self, at: usize) -> Option<Span> {
        let is = |w: usize, list: &[&str]| self.words.get(w).is_some_and(|w| w.is(list));
        let mut last = if is(at, STREETS_ARABIC) {
            self.extend(at, 2, |_| true)
        } else {
            self.words.get(at).filter(|w| w.is_number(1, 4))?;
            let street = if self.joined(at) && is(at + 1, &["bis", "ter", "quater"]) { at + 2 } else { at + 1 };
            if !(at..street).all(|w| self.joined(w) || matches!(self.between(w), [',', ' '])) {
                return None;
            }
            // « 1 place disponible » n'est pas une adresse.
            if is(street, &["place"]) && !is(street + 1, STREET_LEADS) && !self.capital(street + 1) {
                return None;
            }
            if is(street, STREETS_BEFORE) {
                let lead = self.extend(street, 3, |w| is(w + 1, STREET_LEADS));
                self.capitals(self.extend(lead, 1, |_| true))
            } else {
                (street..street + 3)
                    .take_while(|&w| self.capital(w) && self.joined(w))
                    .find(|&w| is(w + 1, STREETS_AFTER))?
                    + 1
            }
        };
        // Code postal (cinq chiffres, ou quatre devant une majuscule) et ville, à trois mots au plus de la voie.
        let near = |w: usize| {
            let gap = self.between(w);
            gap.len() <= 4 && gap.iter().filter(|c| **c == '\n').count() <= 1
        };
        let postcode = |w: usize| {
            let number = |min| self.words.get(w).is_some_and(|w| w.is_number(min, 5));
            number(5) || (number(4) && self.joined(w) && self.capital(w + 1))
        };
        if let Some(code) = (last + 1..last + 4).take_while(|&w| near(w - 1)).find(|&w| postcode(w)) {
            last = self.capitals(code);
        }
        self.span(at, last, Kind::Address)
    }

    /// Dernier mot de l'expression qui commence au mot `from` et avance, de `max` mots au plus, tant que `keep` l'admet.
    fn extend(&self, from: usize, max: usize, keep: impl Fn(usize) -> bool) -> usize {
        (from..from + max).take_while(|&w| self.joined(w) && keep(w)).last().map_or(from, |w| w + 1)
    }

    /// Dernier des mots à majuscule qui suivent `last`, quatre au plus.
    fn capitals(&self, last: usize) -> usize {
        self.extend(last, 4, |w| self.capital(w + 1))
    }

    /// Mot de passe ou code secret annoncé. Après `:` ou `=` (dans les `SECRET_REACH` signes), le mot qui suit est pris
    /// tel quel ; sans eux, le premier des quatre mots suivants qui porte un chiffre ou un signe, avec des lettres si
    /// d'autres mots que « est » le précèdent (« mot de passe oublié » ou « changé à 17h30 » restent lisibles).
    fn secret(&self, at: usize) -> Option<Span> {
        const SECRET_REACH: usize = 40;
        let mut from = self.words.get(self.cue(at, SECRET_CUES)?)?.end;
        let stop = |c: char| matches!(c, '\n' | '\0' | '.' | '!' | '?' | ',' | ';');
        // `17:30` est une heure, pas une annonce.
        let digit = |i: usize| sign(self.text, i).is_numeric();
        let mark = (from..from + SECRET_REACH)
            .take_while(|&i| !stop(sign(self.text, i)))
            .find(|&i| matches!(sign(self.text, i), ':' | '=') && !(digit(i - 1) && digit(i + 1)));
        from = mark.map_or(from, |i| i + 1);
        let telling = |c: &char| c.is_numeric() || "@#$%&*_+=~^".contains(*c);
        let mut letters = 0;
        for _ in 0..4 {
            let start = self.value_start(from)?;
            let chunk = self.text.get(start..)?.split(|c| c.is_whitespace()).next().filter(|c| !c.is_empty())?;
            let closing =
                chunk.iter().rev().take_while(|c| matches!(c, '.' | ',' | ';' | ')' | '"' | '»' | '”')).count();
            let value = chunk.get(..chunk.len() - closing)?;
            let likely = value.len() >= 4 && value.iter().any(telling);
            if mark.is_some() || (likely && value.iter().filter(|c| c.is_alphabetic()).count() >= letters) {
                return (!value.is_empty()).then_some((start, start + value.len(), Kind::Secret));
            }
            if chunk.last().is_some_and(|c| stop(*c)) {
                return None;
            }
            if !SECRET_LINKS.contains(&parole::fold(&chunk.iter().collect::<String>()).as_str()) {
                letters = 2;
            }
            from = start + chunk.len();
        }
        None
    }

    /// Début de la valeur après `at` : blancs (une fin de ligne au plus), virgule et guillemets passés.
    fn value_start(&self, at: usize) -> Option<usize> {
        let skipped = |c: &char| c.is_whitespace() || matches!(c, ',' | '(' | '"' | '«' | '“');
        let gap: Vec<char> = self.text.get(at..)?.iter().copied().take_while(skipped).collect();
        (gap.iter().filter(|c| **c == '\n').count() <= 1).then_some(at + gap.len())
    }
}

/// Zones à masquer d'un texte replié ; elles peuvent se recouvrir. Refus au-delà de `AI_REDACT_KNOWN_MAX` valeurs
/// connues ou si elles dépassent ensemble `AI_REDACT_MAX_CHARS` caractères.
pub(crate) fn spans(text: &[char], known: &[Known<'_>]) -> Result<Vec<Span>, LlmError> {
    let chars = known.iter().map(|k| match k {
        Known::Name(text) | Known::Exact(text) => text.chars().count(),
    });
    if known.len() > limits::AI_REDACT_KNOWN_MAX || chars.sum::<usize>() > limits::AI_REDACT_MAX_CHARS {
        return Err(LlmError::RequestTooLarge);
    }
    let reader = Reader { text, words: words(text) };
    let mut found = Vec::new();
    for at in 0..reader.words.len() {
        found.extend(reader.secret(at));
    }
    reader.known(known, &mut found);
    for at in 0..reader.words.len() {
        found.extend(reader.name(at));
        found.extend(reader.address(at));
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::Known;
    use crate::llm::LlmError;
    use crate::redact::redact;
    use domain::limits::{AI_REDACT_KNOWN_MAX, AI_REDACT_MAX_CHARS};

    fn check(known: &[Known<'_>], cases: &[(&str, &str)]) -> Result<(), LlmError> {
        for (input, expected) in cases {
            let masked = redact(input, known)?;
            assert_eq!(masked.text(), *expected, "{input}");
            assert_eq!(masked.restore(masked.text()), *input);
        }
        Ok(())
    }

    /// Audit du 22 déc. 2026 (A2) : le nom et l'adresse déjà connus du contact ne partent jamais au modèle.
    #[test]
    fn ac_p6_t1_redact_known_contact_values() -> Result<(), LlmError> {
        let known =
            [Known::Name("Hélène El Amrani"), Known::Name("أحمد بن علي"), Known::Exact("12 rue des Lilas, Lyon")];
        let cases = [
            ("Cordialement,\nHélène El Amrani", "Cordialement,\n[NOM_1]"),
            ("HELENE EL\nAMRANI", "[NOM_1]"),
            ("ici helene, pour l'écran d'Amrani", "ici [NOM_1], pour l'écran d'[NOM_2]"),
            ("Hélènette et el", "Hélènette et el"),
            // Quatre signes au plus entre deux mots d'un même nom.
            ("Hélène    El Amrani", "[NOM_1]"),
            ("Hélène     El Amrani", "[NOM_1]     El [NOM_2]"),
            ("Hélène\n\nEl Amrani", "[NOM_1]\n\nEl [NOM_2]"),
            ("أنا احمد وأحمد وعلي", "أنا [NOM_1] [NOM_2] [NOM_3]"),
            ("au 12, rue des lilas - Lyon ou à Lyon", "au [ADR_1] ou à Lyon"),
        ];
        check(&known, &cases)?;
        // Un compte au nom d'une mosquée n'efface pas les mots courants ; un nom trop court non plus.
        let known = [Known::Name("Mosquée de Lyon"), Known::Name("Centre"), Known::Name("Li"), Known::Name(" ")];
        let cases = [
            ("la mosquée de Lille, au centre, li", "la mosquée de Lille, au centre, li"),
            ("À Lyon", "À Lyon"),
            ("la mosquee de lyon", "la [NOM_1]"),
        ];
        check(&known, &cases)?;
        // Relecture (D2) : une personne et sa mosquée dans le même nom affiché.
        let known = [Known::Name("Ahmed Benali - Mosquée Bilal"), Known::Name("Centre culturel des Lilas, Omar")];
        let cases = [
            ("Ahmed Benali", "[NOM_1] [NOM_2]"),
            ("la mosquée Bilal, aux Lilas", "la mosquée Bilal, aux Lilas"),
            ("Merci, Omar", "Merci, [NOM_1]"),
        ];
        check(&known, &cases)?;
        // Ni une prière ni un mot du métier, même quand c'est aussi un nom.
        let known =
            [Known::Name("Iman Fajr"), Known::Name("Islam"), Known::Name("إيمان المغرب"), Known::Name("مسجد النور")];
        let cases = [
            ("iman, islam, Fajr à 06:12", "iman, islam, Fajr à 06:12"),
            ("iman fajr", "[NOM_1]"),
            ("المغرب والإيمان في النور", "المغرب والإيمان في النور"),
            ("في مسجد النور", "في [NOM_1]"),
        ];
        check(&known, &cases)?;
        // Bornes : refus au lieu d'un masquage partiel.
        assert!(redact("a", &[Known::Name("Ali"); AI_REDACT_KNOWN_MAX]).is_ok());
        assert_eq!(redact("a", &[Known::Name("Ali"); AI_REDACT_KNOWN_MAX + 1]), Err(LlmError::RequestTooLarge));
        assert!(redact("a", &[Known::Exact(&"a".repeat(AI_REDACT_MAX_CHARS))]).is_ok());
        let long = "a".repeat(AI_REDACT_MAX_CHARS + 1);
        assert_eq!(redact("a", &[Known::Exact(&long)]), Err(LlmError::RequestTooLarge));
        Ok(())
    }

    #[test]
    fn ac_p6_t1_redact_announced_names() -> Result<(), LlmError> {
        let cases = [
            ("Je m'appelle Ahmed Ben Salah et mon écran est noir", "Je m'appelle [NOM_1] et mon écran est noir"),
            ("Je m'appelle Ahmed ben Salah et", "Je m'appelle [NOM_1] et"),
            ("je m’appelle ahmed, bonjour", "je m’appelle [NOM_1], bonjour"),
            ("My name is John Smith.", "My name is [NOM_1]."),
            ("Nom : Benali\nPrénom : Ahmed", "Nom : [NOM_1]\nPrénom : [NOM_2]"),
            ("السلام عليكم اسمي أحمد العلوي وعندي مشكلة", "السلام عليكم اسمي [NOM_1] وعندي مشكلة"),
            ("اسمي أحمد بن علي", "اسمي [NOM_1]"),
            ("اسمي أحمد ok merci", "اسمي [NOM_1] ok merci"),
            ("Je m'appelle A B C D E", "Je m'appelle [NOM_1] E"),
            ("moi c'est pareil", "moi c'est pareil"),
            // Sans nom annoncé, rien n'est touché.
            ("le nom de la mosquée est faux", "le nom de la mosquée est faux"),
            ("je suis imam à Lyon", "je suis imam à Lyon"),
            ("Je m'appelle\nBonjour", "Je m'appelle\nBonjour"),
            ("mon nom est 42", "mon nom est 42"),
        ];
        check(&[], &cases)
    }

    #[test]
    fn ac_p6_t1_redact_postal_addresses() -> Result<(), LlmError> {
        let cases = [
            ("J'habite 12 rue des Lilas, 75011 Paris, merci", "J'habite [ADR_1], merci"),
            ("12 bis av. Jean Jaurès\n69007 Lyon\nBonjour", "[ADR_1]\nBonjour"),
            ("au 3 place de la République et mon écran", "au [ADR_1] et mon écran"),
            ("4 rue de l'église.", "[ADR_1]."),
            ("I live at 221 Baker Street, London", "I live at [ADR_1], London"),
            ("العنوان 12 شارع الحرية الجديد", "العنوان 12 [ADR_1]"),
            ("شارع الحرية الجديد القديم", "[ADR_1] القديم"),
            ("12 bd, Bonjour", "[ADR_1], Bonjour"),
            ("12 rue Hugo. Bonjour", "[ADR_1]. Bonjour"),
            ("3 rue de la de la paix bleue", "[ADR_1] paix bleue"),
            ("12 rue A B C D E F", "[ADR_1] F"),
            // Le code postal et la ville, seulement tout près et ensemble.
            ("12 rue Hugo\n\n69007 Lyon", "[ADR_1]\n\n69007 Lyon"),
            ("12 rue Hugo ---- 69007 Lyon", "[ADR_1] ---- 69007 Lyon"),
            ("12 rue Hugo, 75 Paris", "[ADR_1], 75 Paris"),
            ("12 rue 75011, 69007 Lyon", "[ADR_1]"),
            ("12 rue Hugo, 75011, Paris", "[ADR_1], Paris"),
            ("12 rue Hugo 75011 bonjour", "[ADR_1] bonjour"),
            ("12 rue Hugo, 1000, Bruxelles", "[ADR_1], 1000, Bruxelles"),
            ("12 rue Hugo, 2026 bonjour", "[ADR_1], 2026 bonjour"),
            ("I live at 221 Big Old Red Baker Street", "I live at 221 Big Old Red Baker Street"),
            ("I live at 221 Baker, Street", "I live at 221 Baker, Street"),
            ("12, rue des Lilas 75011 Paris", "[ADR_1]"),
            ("12 rue victor hugo 75011 paris merci", "[ADR_1] paris merci"),
            ("12 rue victor hugo marie curie 75011 paris", "[ADR_1] hugo marie curie 75011 paris"),
            ("12 rue victor hugo marie 75011 Paris", "[ADR_1]"),
            ("12 rue Hugo -- 69007 Lyon", "[ADR_1]"),
            ("3 place Bellecour", "[ADR_1]"),
            ("12 ; rue Hugo", "12 ; rue Hugo"),
            ("12 rue victor et mon écran", "[ADR_1] et mon écran"),
            ("12 rue Hugo 1000 Bruxelles", "[ADR_1]"),
            // Un nombre et un mot courants ne font pas une adresse.
            ("3 écrans dans la rue", "3 écrans dans la rue"),
            ("il reste 1 place disponible", "il reste 1 place disponible"),
            ("4 Écrans Noirs", "4 Écrans Noirs"),
            ("75011 Paris", "75011 Paris"),
        ];
        check(&[], &cases)
    }

    #[test]
    fn ac_p6_t1_redact_announced_secrets() -> Result<(), LlmError> {
        let cases = [
            ("mon mot de passe est Soleil42.", "mon mot de passe est [SECRET_1]."),
            ("mdp:Soleil!", "mdp:[SECRET_1]"),
            ("Mot de passe : soleil", "Mot de passe : [SECRET_1]"),
            ("Mot de passe du compte :\n« soleil »", "Mot de passe du compte :\n« [SECRET_1] »"),
            ("password=abc", "password=[SECRET_1]"),
            ("mon mot de passe, c'est Soleil42", "mon mot de passe, c'est [SECRET_1]"),
            ("mot de passe c’est 4821", "mot de passe c’est [SECRET_1]"),
            ("mot de passe actuel est Soleil42", "mot de passe actuel est [SECRET_1]"),
            ("mdp provisoire Soleil42", "mdp provisoire [SECRET_1]"),
            ("mot de passe wifi du bureau Soleil42", "mot de passe wifi du bureau [SECRET_1]"),
            ("mdp 2: soleil", "mdp 2: [SECRET_1]"),
            ("mdp:4821", "mdp:[SECRET_1]"),
            ("code PIN 4821, merci", "code PIN [SECRET_1], merci"),
            ("كلمة السر هي 4821", "كلمة السر هي [SECRET_1]"),
            ("mot de passe (ab#cd)", "mot de passe ([SECRET_1])"),
            // Le problème décrit reste lisible, comme un code d'erreur et une heure.
            ("mot de passe oublié !", "mot de passe oublié !"),
            ("mon mot de passe est incorrect", "mon mot de passe est incorrect"),
            ("mot de passe changé à 17:30", "mot de passe changé à 17:30"),
            ("mot de passe changé à 17h30", "mot de passe changé à 17h30"),
            ("code pin 123", "code pin 123"),
            ("mot de passe oublié A1234", "mot de passe oublié A1234"),
            ("mdp provisoire ab12", "mdp provisoire [SECRET_1]"),
            ("mot de passe oublié depuis 2026", "mot de passe oublié depuis 2026"),
            ("mot de passe oublié. Écran42", "mot de passe oublié. Écran42"),
            ("mot de passe perdu un deux trois Soleil42", "mot de passe perdu un deux trois Soleil42"),
            ("mot de passe oublié. Écran : noir", "mot de passe oublié. Écran : noir"),
            ("mot de passe :\n\nBonjour", "mot de passe :\n\nBonjour"),
            ("code erreur 4821", "code erreur 4821"),
            (
                "mot de passe que je tape depuis ce matin sur mon écran : noir",
                "mot de passe que je tape depuis ce matin sur mon écran : noir",
            ),
        ];
        check(&[], &cases)
    }
}
