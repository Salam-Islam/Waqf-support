//! Masquage réversible (AI §5) : les emails, adresses web, adresses IP, numéros (téléphone, IBAN, carte) d'un texte sont
//! remplacés par `[EMAIL_1]`, `[URL_1]`, `[IP_1]`, `[TEL_1]`, `[NUM_1]` avant tout envoi au modèle. La correspondance
//! reste en mémoire, pour réinjecter les valeurs dans le brouillon montré à l'agent, jamais ailleurs.
//!
//! Règle de complétude (testée par propriétés) : après masquage, le texte ne porte plus aucun `@`, `://` ni `www.`, ni
//! mot qui ressemble à une adresse web (formes pleine chasse comprises), ni `AI_REDACT_MIN_DIGITS` chiffres séparés
//! par de petits trous (trois signes au plus et une seule fin de ligne, ni lettre, ni chiffre, ni `:`). Un texte qui ressemble
//! déjà à un repère (`[TEL_3]`) est masqué lui aussi (`[TXT_1]`) : le retour au texte d'origine est toujours exact.
//! Limites assumées : une date (`16/12/2026`) est masquée comme un numéro ; une heure (`17:30`) reste lisible.

use std::collections::HashMap;
use std::fmt;

use domain::limits;
use domain::response::{fold, web_like};

use crate::llm::LlmError;
use crate::personal::{self, Known};

/// Texte masqué et sa correspondance. `Debug` ne montre jamais les valeurs d'origine.
#[derive(Clone, PartialEq, Eq)]
pub struct Redacted {
    text: String,
    originals: HashMap<String, String>,
}

impl fmt::Debug for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Redacted")
            .field("chars", &self.text.chars().count())
            .field("entries", &self.originals.len())
            .finish()
    }
}

impl Redacted {
    /// Le texte masqué, seul texte du contact admis dans une requête au modèle.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Remet les valeurs d'origine dans un texte (le brouillon du modèle) ; un repère inconnu reste tel quel.
    pub fn restore(&self, text: &str) -> String {
        self.replace_tags(text, |original| original)
    }

    /// Le texte masqué sans ses repères : ce qui peut servir à une recherche.
    pub(crate) fn without_tags(&self) -> String {
        self.replace_tags(&self.text, |_| " ")
    }

    fn replace_tags<'a>(&'a self, text: &str, with: impl Fn(&'a str) -> &'a str) -> String {
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::with_capacity(text.len());
        let mut next = 0;
        for (i, &c) in chars.iter().enumerate() {
            if i < next {
                continue;
            }
            let found = placeholder_end(&chars, i).and_then(|end| {
                let tag: String = chars.get(i..end).unwrap_or_default().iter().collect();
                self.originals.get(&tag).map(|original| (end, original))
            });
            if let Some((end, original)) = found {
                out.push_str(with(original));
                next = end;
            } else {
                out.push(c);
            }
        }
        out
    }

    /// Début du texte masqué, d'au plus `max_bytes` octets, coupé après un mot entier (dans le mot s'il n'y en a qu'un).
    /// Coupé après le masquage : un morceau d'adresse ou de numéro ne reste jamais.
    pub(crate) fn head(mut self, max_bytes: usize) -> Self {
        if self.text.len() > max_bytes {
            let head = self.text.get(..self.text.floor_char_boundary(max_bytes)).unwrap_or_default();
            self.text = head.rsplit_once(char::is_whitespace).map_or(head, |(words, _)| words).to_owned();
        }
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    Email,
    Url,
    Ip,
    Phone,
    Number,
    Name,
    Address,
    Secret,
    Literal,
}

impl Kind {
    const ALL: [Kind; 9] = [
        Kind::Email,
        Kind::Url,
        Kind::Ip,
        Kind::Phone,
        Kind::Number,
        Kind::Name,
        Kind::Address,
        Kind::Secret,
        Kind::Literal,
    ];

    fn tag(self) -> &'static str {
        match self {
            Kind::Email => "EMAIL",
            Kind::Url => "URL",
            Kind::Ip => "IP",
            Kind::Phone => "TEL",
            Kind::Number => "NUM",
            Kind::Name => "NOM",
            Kind::Address => "ADR",
            Kind::Secret => "SECRET",
            Kind::Literal => "TXT",
        }
    }
}

/// Fin (exclue) d'un repère `[GENRE_n]` qui commence en `start`, s'il y en a un.
fn placeholder_end(chars: &[char], start: usize) -> Option<usize> {
    if chars.get(start) != Some(&'[') {
        return None;
    }
    let rest = chars.get(start + 1..)?;
    for kind in Kind::ALL {
        let name: Vec<char> = kind.tag().chars().chain(['_']).collect();
        if rest.starts_with(&name) {
            let digits = rest.get(name.len()..)?.iter().take_while(|c| c.is_ascii_digit()).count();
            if digits > 0 && rest.get(name.len() + digits) == Some(&']') {
                return Some(start + 1 + name.len() + digits + 1);
            }
        }
    }
    None
}

/// Signes retirés au début et à la fin d'un mot avant de le classer (ponctuation qui l'entoure).
fn edge(c: char) -> bool {
    matches!(
        c,
        '(' | ')'
            | '['
            | ']'
            | '{'
            | '}'
            | '<'
            | '>'
            | '"'
            | '\''
            | '«'
            | '»'
            | '‹'
            | '›'
            | ','
            | ';'
            | '.'
            | '!'
            | '?'
            | ':'
    )
}

/// Une adresse IP dans un mot, même collée (`ip=10.0.0.1`, `1.2.3.4:80`, `[2001:db8::1]:443`, `fe80::1/64`).
fn has_ip(word: &str) -> bool {
    let ipv4 = |p: &str| {
        let parts: Vec<&str> = p.split('.').collect();
        parts.len() == 4 && parts.iter().all(|n| (1..=3).contains(&n.len()) && n.chars().all(|c| c.is_ascii_digit()))
    };
    word.split(|c: char| !(c.is_ascii_hexdigit() || c == '.' || c == ':')).any(|piece| {
        let colons = piece.matches(':').count();
        let ipv6 =
            colons >= 2 && piece.contains(|c: char| c.is_ascii_hexdigit()) && (piece.contains("::") || colons >= 5);
        ipv6 || piece.split(':').any(|p| ipv4(p.trim_matches('.')))
    })
}

/// Nom de fichier seul (`photo.jpg`), que rien d'autre ne fait ressembler à une adresse.
fn file_name(lower: &str) -> bool {
    let name = |stem: &str| stem.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'));
    lower.rsplit_once('.').is_some_and(|(stem, end)| name(stem) && ["jpg", "jpeg", "png", "pdf"].contains(&end))
}

/// Genre d'un mot (déjà replié) : email, adresse web ou adresse IP.
fn word_kind(word: &str) -> Option<Kind> {
    let lower = word.to_lowercase();
    if lower.contains('@') {
        Some(Kind::Email)
    } else if has_ip(&lower) {
        Some(Kind::Ip)
    } else if lower.contains("://") || (web_like(&lower) && !file_name(&lower)) {
        Some(Kind::Url)
    } else {
        None
    }
}

/// Zone déjà prise ou fin du texte : ni chiffre, ni lettre, ni trou. Un `\0` du texte est lu comme une espace.
const STOP: char = '\0';

/// Signe admis dans le petit trou entre deux chiffres d'un numéro : ni lettre, ni chiffre, ni `:` (une heure reste
/// lisible). Espaces fines, tirets, barres, virgule arabe, signes invisibles et accents compris.
fn number_gap(c: char) -> bool {
    !c.is_alphanumeric() && c != ':' && c != STOP
}

/// Trou le plus long admis entre deux chiffres d'un numéro, en signes (fin de ligne non comptée).
const NUMBER_GAP_MAX: usize = 3;

pub(crate) fn sign(text: &[char], i: usize) -> char {
    text.get(i).copied().unwrap_or(STOP)
}

/// Fin du petit trou qui commence en `i`, et s'il passe à la ligne (une fois au plus : un email replié coupe un numéro,
/// une ligne vide le termine). `None` : trop long.
fn gap_end(text: &[char], i: usize) -> Option<(usize, bool)> {
    let (mut signs, mut wrapped) = (0, false);
    for j in i..=text.len() {
        match sign(text, j) {
            c if !number_gap(c) => return Some((j, wrapped)),
            '\n' if wrapped => return None,
            '\n' => wrapped = true,
            '\r' if sign(text, j + 1) == '\n' => {}
            _ => signs += 1,
        }
        if signs > NUMBER_GAP_MAX {
            return None;
        }
    }
    None
}

/// Premier signe à partir de `i` que `inside` n'admet pas, ou la fin du texte.
fn run_end(text: &[char], i: usize, inside: impl Fn(usize) -> bool) -> usize {
    (i..text.len()).find(|&j| !inside(j)).unwrap_or(text.len())
}

/// Chiffres du numéro qui commence en `i`, sans passer à la ligne.
fn digits_on_line(text: &[char], i: usize) -> usize {
    let (mut digits, mut next) = (0, i);
    for j in i..text.len() {
        if j < next {
            continue;
        }
        if !sign(text, j).is_numeric() {
            break;
        }
        digits += 1;
        if let Some((end, false)) = gap_end(text, j + 1) {
            next = end;
        }
    }
    digits
}

/// Groupe d'un IBAN qui commence en `i` : il porte un chiffre ; ou ce sont les quatre lettres de la banque, juste après
/// le début (`GB82 WEST …`), ou quatre lettres de même casse que le début, entre un groupe plein (`full` : quatre signes,
/// dont un chiffre) et un groupe qui porte un chiffre (`… 2345 MTLC AST0 …`). Les mots qui suivent un IBAN ou un sigle
/// (`TV55 ne marche pas`) n'en sont pas.
fn iban_group(text: &[char], start: usize, i: usize, bank: bool, full: bool) -> bool {
    let group = |i: usize| text.get(i..run_end(text, i, |j| sign(text, j).is_alphanumeric())).unwrap_or_default();
    let numbered = |i: usize| group(i).iter().any(|c| c.is_numeric());
    let upper = sign(text, start).is_ascii_uppercase();
    let letters = group(i).len() == 4 && group(i).iter().all(char::is_ascii_alphabetic);
    let inside = || {
        full && group(i).iter().all(|c| c.is_ascii_uppercase() == upper)
            && gap_end(text, i + 4).is_some_and(|(next, _)| numbered(next))
    };
    numbered(i) || (letters && (bank || inside()))
}

/// Numéro qui commence en `start` (chiffre, `+` suivi d'un chiffre, ou début d'IBAN `AA00`, majuscules ou minuscules) :
/// fin exclue et genre, s'il compte au moins `AI_REDACT_MIN_DIGITS` chiffres.
fn number_at(text: &[char], start: usize) -> Option<(usize, Kind)> {
    let at = |i: usize| sign(text, i);
    let iban = start.checked_sub(1).is_none_or(|p| !at(p).is_alphanumeric())
        && at(start).is_ascii_alphabetic()
        && at(start + 1).is_ascii_alphabetic()
        && at(start + 2).is_ascii_digit()
        && at(start + 3).is_ascii_digit();
    if !iban && !(at(start).is_numeric() || (at(start) == '+' && at(start + 1).is_numeric())) {
        return None;
    }
    let body = |c: char| c.is_numeric() || (iban && c.is_ascii_alphabetic());
    let (mut digits, mut i, mut bank) = (0, start + usize::from(at(start) == '+'), true);
    let mut end = start;
    // Un groupe par tour.
    for _ in start..text.len() {
        end = run_end(text, i, |j| body(at(j)));
        digits += (i..end).filter(|&j| at(j).is_numeric()).count();
        let Some((next, wrapped)) = gap_end(text, end).filter(|&(next, _)| body(at(next))) else { break };
        if iban && !iban_group(text, start, next, bank, end - i == 4 && (i..end).any(|j| at(j).is_numeric())) {
            break;
        }
        // Deux numéros sur deux lignes restent deux numéros ; un chiffre seul en début de ligne est une liste.
        let below = if wrapped { digits_on_line(text, next) } else { 0 };
        if digits >= limits::AI_REDACT_MIN_DIGITS && (below == 1 || below >= limits::AI_REDACT_MIN_DIGITS) {
            break;
        }
        (i, bank) = (next, false);
    }
    if digits < limits::AI_REDACT_MIN_DIGITS {
        return None;
    }
    Some((end, if iban || digits > 15 { Kind::Number } else { Kind::Phone }))
}

/// Nombres d'un groupe de chiffres coupé par `sep`, si chacun a de un à `longest` chiffres, latins ou arabes.
fn values(token: &[char], sep: char, longest: usize) -> Option<Vec<u32>> {
    let digit = |c: &char| matches!(c, '0'..='9' | '٠'..='٩' | '۰'..='۹').then_some(u32::from(*c) & 0xF);
    let value = |group: &[char]| {
        if group.is_empty() || group.len() > longest {
            return None;
        }
        group.iter().try_fold(0, |n, c| Some(n * 10 + digit(c)?))
    };
    token.split(|c| *c == sep).map(value).collect()
}

/// `17:30`, `17:30:00` ou `17.30`.
fn is_time(token: &[char]) -> bool {
    let time = |sep| match values(token, sep, 2).as_deref() {
        Some([hour, minute]) => *hour < 24 && *minute < 60 && token.get(token.len() - 3) == Some(&sep),
        Some([hour, minute, second]) => sep == ':' && *hour < 24 && *minute < 60 && *second < 60,
        _ => false,
    };
    time(':') || time('.')
}

/// `16/12` ou `16/12/2026`.
fn is_date(token: &[char]) -> bool {
    match values(token, '/', 4).as_deref() {
        Some([day, month]) => *day < 32 && *month < 13,
        Some([day, month, year]) => *day < 32 && *month < 13 && *year > 999,
        _ => false,
    }
}

/// Une suite de groupes proches faite seulement d'heures et de dates (horaires de prière) : les heures n'y sont pas des
/// morceaux de numéro. Un seul autre groupe (`06:12 34 56 78`), et tout est un numéro, `:` lu comme une espace.
fn separate_times(text: &mut [char]) {
    let (mut tokens, mut next) = (Vec::new(), 0);
    for i in 0..text.len() {
        if i < next || !sign(text, i).is_numeric() {
            continue;
        }
        let digit = |j: usize| sign(text, j).is_numeric();
        let end = run_end(text, i, |j| digit(j) || (matches!(sign(text, j), ':' | '.' | '/') && digit(j + 1)));
        let follows = gap_end(text, end).map(|(next, _)| next).filter(|&next| digit(next));
        tokens.push((i, end));
        next = follows.unwrap_or(end);
        if follows.is_none() {
            settle_times(text, &tokens);
            tokens.clear();
        }
    }
}

fn settle_times(text: &mut [char], tokens: &[(usize, usize)]) {
    let times = tokens.iter().all(|&(s, e)| text.get(s..e).is_some_and(|t| is_time(t) || is_date(t)));
    for &(s, e) in tokens {
        let Some(token) = text.get_mut(s..e) else { continue };
        if !times {
            token.iter_mut().filter(|c| **c == ':').for_each(|c| *c = ' ');
        } else if is_time(token) {
            token.fill(STOP);
        }
    }
}

/// Suite probable d'une adresse web coupée par la fin de ligne : assez longue, avec un signe d'adresse, des lettres et
/// des chiffres mêlés, ou d'un seul tenant. Un mot ordinaire ou une heure (`17h30`) reste lisible.
fn url_tail(word: &str) -> bool {
    let count = word.chars().count();
    let mixed = word.chars().any(char::is_numeric) && word.chars().any(char::is_alphabetic);
    count >= 8 && (mixed || word.contains(['=', '&', '%', '/', '?', '#', '_']) || (count >= 20 && word.is_ascii()))
}

pub(crate) type Span = (usize, usize, Kind);

/// Prend la zone `s..e` si aucun de ses signes n'est déjà pris.
fn take(spans: &mut Vec<Span>, taken: &mut [bool], s: usize, e: usize, kind: Kind) {
    if let Some(range) = taken.get_mut(s..e)
        && range.iter().all(|t| !t)
    {
        range.fill(true);
        spans.push((s, e, kind));
    }
}

/// Prend ce qui reste libre de la zone `s..e`, morceau par morceau : rien n'échappe quand deux zones se recouvrent.
fn take_free(spans: &mut Vec<Span>, taken: &mut [bool], text: &[char], (s, e, kind): Span) {
    for from in s..e {
        if taken.get(from) != Some(&false) {
            continue;
        }
        let to = (from..e).find(|&i| taken.get(i) != Some(&false)).unwrap_or(e);
        if (from..to).any(|i| !sign(text, i).is_whitespace()) {
            take(spans, taken, from, to, kind);
        }
    }
}

/// Masque un texte (message d'un contact, extrait d'une conversation) d'au plus `AI_REDACT_MAX_CHARS` caractères.
/// `known` : le nom et l'adresse du contact déjà en base, à donner à chaque appel (liste vide seulement s'il n'y en a pas).
pub fn redact(input: &str, known: &[Known<'_>]) -> Result<Redacted, LlmError> {
    let chars: Vec<char> = input.chars().collect();
    if chars.len() > limits::AI_REDACT_MAX_CHARS {
        return Err(LlmError::RequestTooLarge);
    }
    let folded: Vec<char> = chars.iter().map(|&c| if c == STOP { ' ' } else { fold(c) }).collect();
    let mut spans: Vec<Span> = Vec::new();
    let mut taken = vec![false; chars.len()];
    // 1. Mots : email, adresse IP, adresse web (ponctuation autour retirée, sinon le mot entier).
    let word = |s: usize, e: usize| folded.get(s..e).unwrap_or_default().iter().collect::<String>();
    let mut words = Vec::new();
    let mut start = None;
    for (j, c) in folded.iter().chain([&' ']).enumerate() {
        match (c.is_whitespace(), start) {
            (true, Some(s)) => {
                words.push((s, j));
                start = None;
            }
            (false, None) => start = Some(j),
            _ => {}
        }
    }
    // Fin de la dernière adresse web, tant qu'aucun autre mot ne l'a suivie.
    let mut url_end: Option<usize> = None;
    for (i, end) in words {
        let slice = folded.get(i..end).unwrap_or_default();
        let s = i + slice.iter().take_while(|&&c| edge(c)).count();
        let e = (end - slice.iter().rev().take_while(|&&c| edge(c)).count()).max(s);
        let found = word_kind(&word(s, e)).map(|k| (s, e, k)).or_else(|| word_kind(&word(i, end)).map(|k| (i, end, k)));
        if s == e && found.is_none() {
            continue; // Ponctuation seule (`>` d'une citation).
        }
        let below = |u: usize| folded.get(u..i).unwrap_or_default().iter().filter(|c| **c == '\n').count() == 1;
        let tail = url_end.is_some_and(below) && url_tail(&word(s, e));
        let found = found.or_else(|| tail.then_some((s, e, Kind::Url)));
        if let Some((s, e, kind)) = found {
            take(&mut spans, &mut taken, s, e, kind);
        }
        let closed = matches!(slice.last(), Some('.' | ',' | ';' | '!' | ')' | '>' | '›' | '»' | '"'));
        url_end = (matches!(found, Some((_, _, Kind::Url))) && !closed).then_some(end);
    }
    // 2. Données annoncées ou connues : nom, adresse, secret.
    for span in personal::spans(&folded, known)? {
        take_free(&mut spans, &mut taken, &folded, span);
    }
    // 3. Textes déjà en forme de repère (aucun ne peut commencer dans un autre) ; 4. numéros, jamais à travers une zone
    // prise ni depuis l'intérieur d'un numéro déjà pris.
    for i in 0..chars.len() {
        if let Some(end) = placeholder_end(&chars, i) {
            take(&mut spans, &mut taken, i, end, Kind::Literal);
        }
    }
    let mut open: Vec<char> = folded.iter().zip(&taken).map(|(&c, &t)| if t { STOP } else { c }).collect();
    separate_times(&mut open);
    for i in 0..open.len() {
        if taken.get(i) == Some(&false)
            && let Some((end, kind)) = number_at(&open, i)
        {
            take(&mut spans, &mut taken, i, end, kind);
        }
    }
    spans.sort_by_key(|(s, _, _)| *s);
    let mut text = String::with_capacity(input.len());
    let mut tags: HashMap<(Kind, String), String> = HashMap::new();
    let mut originals = HashMap::new();
    let mut counts: HashMap<Kind, usize> = HashMap::new();
    let mut at = 0;
    for (s, e, kind) in spans {
        text.extend(chars.get(at..s).unwrap_or_default());
        let original: String = chars.get(s..e).unwrap_or_default().iter().collect();
        let tag = tags.entry((kind, original.clone())).or_insert_with(|| {
            let n = counts.entry(kind).or_insert(0);
            *n += 1;
            let tag = format!("[{}_{n}]", kind.tag());
            originals.insert(tag.clone(), original);
            tag
        });
        text.push_str(tag);
        at = e;
    }
    text.extend(chars.get(at..).unwrap_or_default());
    Ok(Redacted { text, originals })
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain::limits::AI_REDACT_MIN_DIGITS;
    use domain::response::{fold, web_like};
    use proptest::prelude::*;

    const SENSITIVE: &[&str] = &[
        "ali@example.org",
        "ＡＢ＠exemple.fr",
        "x\u{FE6B}y.com",
        "06 12 34 56 78",
        "06.12.34.56.78",
        "+33 6 12 34 56 78",
        "(+212) 612-345-678",
        "٠٦١٢٣٤٥٦٧٨",
        "FR76 3000 6000 0112 3456 7890 189",
        "GB82 WEST 1234 5698 7654 32",
        "4970 1012 3456 7890",
        "06 - 12 - 34 - 56 - 78",
        "06/12/34/56/78",
        "06\u{202F}12\u{202F}34\u{202F}56\u{202F}78",
        "06\u{2011}12\u{2011}34\u{2011}56\u{2011}78",
        "٠٦،١٢،٣٤،٥٦،٧٨",
        "٠٦٫١٢٫٣٤٫٥٦٫٧٨",
        "0\u{200B}6\u{200B}1\u{200B}2\u{200B}3\u{200B}4\u{200B}5\u{200B}6",
        "4970 / 1012 / 3456 / 7890",
        "exemple.org/reset?token=abc123",
        "https∶//exemple.org",
        "ip=10.0.0.1",
        "1.2.3.4:80",
        "[2001:db8::1]:443",
        "fe80::1/64",
        "https://exemple.org/reset?token=abc",
        "ｈｔｔｐｓ：／／exemple.org",
        "www.exemple.org/x",
        "192.168.1.20",
        "2001:db8::1",
        "06 12 34\n56 78 90",
        "06 12 34 \r\n> 56 78 90",
        "06 12 34 56\n78 90",
        "4970 1012\n3456 7890",
        "06:12:34:56:78",
        "٠٦:١٢:٣٤:٥٦:٧٨",
        "gb82 west 1234 5698 7654 32",
        "gb82west12345698765432",
        "fr76 3000 6000 0112 3456 7890 189",
        "exemple.xn--p1ai/reset?token=abc",
        "mdp: Soleil42",
        "mot de passe : 06 12 34",
        "je m'appelle Ahmed Benali",
        "12 rue des Lilas, 75011 Paris",
        "Yasmine Haddad",
        "yasmine",
    ];
    const KNOWN: &[Known<'static>] = &[Known::Name("Yasmine Haddad")];
    const PLAIN: &[&str] = &[
        "bonjour",
        "mosquée",
        "مرحبا بكم",
        "version 6.12",
        "à 17:30",
        "le 16/12",
        "code 12345",
        "[note]",
        "TV",
        "WS-123",
        "[EMAIL_1]",
        "[TEL_12]",
    ];
    const SEPARATORS: &[&str] = &[" ", "\n", ", ", " (", ") ", ". ", " : "];

    /// Aucun `@`, `://`, `www.`, mot en forme d'adresse web, ni chiffres au-delà du seuil séparés par de petits trous
    /// (après repli pleine chasse, nos repères retirés) : la même règle que le masquage, écrite autrement.
    fn complete(text: &str) -> bool {
        let folded: String = text.replace("\r\n", "\n").chars().map(fold).collect::<String>().to_lowercase();
        let web =
            folded.split_whitespace().any(|w| w.contains("://") || (web_like(w) && !file_name(w.trim_matches(edge))));
        let marks = Kind::ALL.map(|kind| format!("[{}_", kind.tag().to_lowercase()));
        let bare = marks.iter().fold(folded.clone(), |text, mark| {
            text.split(mark.as_str())
                .enumerate()
                .map(|(n, part)| if n == 0 { part } else { part.trim_start_matches(|c: char| c.is_ascii_digit()) })
                .collect::<Vec<_>>()
                .join("x")
        });
        let (mut digits, mut gap, mut lines, mut longest) = (0_usize, 0_usize, 0_usize, 0_usize);
        let mut bare: Vec<char> = bare.chars().map(|c| if c == STOP { ' ' } else { c }).collect();
        separate_times(&mut bare);
        for c in bare {
            if c.is_numeric() {
                digits = if gap > 3 || lines > 1 { 1 } else { digits + 1 };
                (gap, lines) = (0, 0);
            } else if c.is_alphanumeric() || c == ':' || c == STOP {
                (digits, gap, lines) = (0, 0, 0);
            } else if c == '\n' {
                lines += 1;
            } else {
                gap += 1;
            }
            longest = longest.max(digits);
        }
        !folded.contains('@') && !folded.contains("www.") && !web && longest < AI_REDACT_MIN_DIGITS
    }

    fn mixed() -> impl Strategy<Value = (String, Vec<&'static str>)> {
        let piece = prop_oneof![
            proptest::sample::select(SENSITIVE).prop_map(|p| (p, true)),
            proptest::sample::select(PLAIN).prop_map(|p| (p, false)),
        ];
        proptest::collection::vec((piece, proptest::sample::select(SEPARATORS)), 1..12).prop_map(|parts| {
            let mut text = String::new();
            let mut secrets = Vec::new();
            for ((piece, secret), sep) in parts {
                text.push_str(piece);
                text.push_str(sep);
                if secret {
                    secrets.push(piece);
                }
            }
            (text, secrets)
        })
    }

    proptest! {
        #[test]
        fn prop_redact_reversible_and_complete((text, secrets) in mixed()) {
            let masked = redact(&text, KNOWN).map_err(|e| TestCaseError::fail(e.to_string()))?;
            prop_assert_eq!(masked.restore(masked.text()), text.clone());
            prop_assert!(complete(masked.text()), "incomplet : {:?}", masked.text());
            for secret in secrets {
                prop_assert!(!masked.text().contains(secret), "{secret} reste dans {:?}", masked.text());
            }
        }

        #[test]
        // Alphabet resserré sur les signes qui comptent (chiffres de deux écritures, `@`, `:`, `/`, `[`, `_`, lettres des
        // repères), pour que les cas limites sortent souvent.
        fn prop_redact_reversible_and_complete_on_any_text(text in "[a-zA-Z0-9@:/.w ()+\\-\\[\\]_٣＠\n]{0,60}|\\PC{0,60}") {
            let masked = redact(&text, KNOWN).map_err(|e| TestCaseError::fail(e.to_string()))?;
            prop_assert_eq!(masked.restore(masked.text()), text.clone());
            prop_assert!(complete(masked.text()), "incomplet : {:?}", masked.text());
        }
    }

    /// Audit du 22 déc. 2026 (A3) : formes réelles d'un email en texte replié, d'un IBAN tapé en minuscules, d'un numéro
    /// à deux-points et d'une adresse web internationale.
    #[test]
    fn ac_p6_t1_redact_wrapped_and_unusual_forms() -> Result<(), LlmError> {
        let long = "https://exemple.org/reset?token=abcdef0123";
        let cases = [
            ("Mon numéro : 06 12 34\n56 78 90, merci", "Mon numéro : [TEL_1], merci"),
            ("06 12 34 \r\n> 56 78 90", "[TEL_1]"),
            // Deux numéros sur deux lignes restent deux numéros ; une liste numérotée n'est pas avalée.
            ("0612345678\n0712345678", "[TEL_1]\n[TEL_2]"),
            ("0612345678\n07 12 34 56 78", "[TEL_1]\n[TEL_2]"),
            ("0612345678\n2. écran noir", "[TEL_1]\n2. écran noir"),
            ("06 12 34 56\n78 90", "[TEL_1]"),
            ("123\r\r\r\r4567", "123\r\r\r\r4567"),
            // Une ligne vide sépare toujours.
            ("12345\n\n67890", "12345\n\n67890"),
            ("06:12:34:56:78", "[TEL_1]"),
            ("+33 6:12:34:56:78", "[TEL_1]"),
            ("12:34:56:78", "[TEL_1]"),
            // Une heure n'est jamais un morceau de numéro (horaires de prière).
            ("22/12/2026 17:30", "[TEL_1] 17:30"),
            ("Fajr 06:12, 22/12/2026", "Fajr 06:12, [TEL_1]"),
            ("après 17:30 0612345678", "après [TEL_1]"),
            ("٠٦:١٢ ١٢:٤٥ ١٥:٠٢ ١٧:٣٠", "٠٦:١٢ ١٢:٤٥ ١٥:٠٢ ١٧:٣٠"),
            ("06.12 12.45 15.02", "06.12 12.45 15.02"),
            ("numéro:0612345678", "numéro:[TEL_1]"),
            ("12:0612345678", "[TEL_1]"),
            ("06.12 34.56 78.90", "[TEL_1]"),
            ("23.59 12.60, 14.15", "[TEL_1]"),
            ("23.59 0.00, 14.15", "23.59 0.00, 14.15"),
            ("1234 12.60 12", "[TEL_1]"),
            ("24:10 12:45", "[TEL_1]"),
            ("23:59 6:00:59 12:45", "23:59 6:00:59 12:45"),
            ("12.30.15 17:30", "[TEL_1]"),
            ("17:5 12:45 06", "[TEL_1]"),
            ("17:5 12:45 6:15", "[TEL_1]"),
            ("003.45 12", "[TEL_1]"),
            ("6.1 12345", "[TEL_1]"),
            ("1234567:12", "[TEL_1]"),
            // Relecture (D1) : un groupe en forme d'heure au milieu d'un numéro en fait partie.
            ("06.12 34 56 78", "[TEL_1]"),
            ("+212 6.12 34 56 78", "[TEL_1]"),
            ("06:12 34 56 78", "[TEL_1]"),
            ("06 12 34 56:78", "[TEL_1]"),
            ("01 23 45 12.30", "[TEL_1]"),
            ("12.30 45 67 89", "[TEL_1]"),
            ("le 16/12, 17:30 et 18:45", "le 16/12, 17:30 et 18:45"),
            ("05:0000:0000", "[TEL_1]"),
            ("17:30. 18:45. 19:50.", "17:30. 18:45. 19:50."),
            ("24:00:00 12:45", "[TEL_1]"),
            ("12:60:00 12:45", "[TEL_1]"),
            ("12:00:60 12:45", "[TEL_1]"),
            ("32/12/2026 17:30", "[TEL_1]"),
            ("12/13/2026 17:30", "[TEL_1]"),
            ("12/12/999 17:30", "[TEL_1]"),
            ("17:30 32/12", "[TEL_1]"),
            ("17:30 12/13", "[TEL_1]"),
            ("17:30 12/12/26", "[TEL_1]"),
            ("17:30 31/12", "17:30 31/12"),
            ("numéro:06 12 34 56 78", "numéro:[TEL_1]"),
            ("bonjour :: merci, photo.jpg", "bonjour :: merci, photo.jpg"),
            ("::1 exemple.org/photo.jpg www.photo.jpg", "[IP_1] [URL_1] [URL_2]"),
            ("de 17:30:00 à 18:45, 1:20:30", "de 17:30:00 à 18:45, 1:20:30"),
            ("IBAN gb82 west 1234 5698 7654 32 merci", "IBAN [NUM_1] merci"),
            ("gb82west12345698765432", "[NUM_1]"),
            // Un modèle d'écran suivi de mots n'est pas un IBAN : les mots restent lisibles.
            ("MT84 MALT 0110 0001 2345 MTLC AST0 01S suite", "[NUM_1] suite"),
            ("mt84 malt 0110 0001 2345 mtlc ast0 01s", "[NUM_1]"),
            ("BE68 5390 0754 7034 avec 2 photos", "[NUM_1] avec 2 photos"),
            ("GB82 WEST 1234 5698 7654 32 AVEC 2 PHOTOS", "[NUM_1] AVEC 2 PHOTOS"),
            ("BE68 5390 0754 7034 MERCI 2", "[NUM_1] MERCI 2"),
            ("BE68 5390 0754 7034 AVEC MERCI", "[NUM_1] AVEC MERCI"),
            ("TV55 MARCHE 0612345678", "TV55 MARCHE [TEL_1]"),
            ("TV55 NE MARCHE PAS 0612345678", "TV55 NE MARCHE PAS [TEL_1]"),
            ("tv55 ne marche pas 0612345678", "tv55 ne marche pas [TEL_1]"),
            ("GB82 WEST ABCD 1234567", "GB82 WEST ABCD [TEL_1]"),
            ("tv55 abcé 1234567", "tv55 abcé [TEL_1]"),
            ("voir exemple.xn--p1ai/reset?token=abc", "voir [URL_1]"),
            // La suite d'une adresse web coupée par la fin de ligne, jamais le mot ordinaire ou l'heure qui suit.
            (&format!("{long}\nabcd4567efgh\nMerci"), "[URL_1]\n[URL_2]\nMerci"),
            (&format!("> {long}\r\n> abc&lang=fr"), "> [URL_1]\r\n> [URL_2]"),
            (&format!("{long}\nMerci beaucoup"), "[URL_1]\nMerci beaucoup"),
            // Ni après un autre mot, ni après une adresse finie par un point.
            ("bonjour\nabcd4567efgh", "bonjour\nabcd4567efgh"),
            (&format!("{long}.\nabcd4567efgh"), "[URL_1].\nabcd4567efgh"),
            (&format!("{long}\nCordialement"), "[URL_1]\nCordialement"),
            (&format!("{long}\nabcdefghijklmnopqrst"), "[URL_1]\n[URL_2]"),
            (&format!("{long}\nabcdefghijklmnopqrs"), "[URL_1]\nabcdefghijklmnopqrs"),
            (&format!("{long}\nintergouvernementalités"), "[URL_1]\nintergouvernementalités"),
            (&format!("{long}\n17h30 pour isha"), "[URL_1]\n17h30 pour isha"),
            (&format!("{long} abcd4567efgh"), "[URL_1] abcd4567efgh"),
            (&format!("{long}\n\nabcd4567efgh"), "[URL_1]\n\nabcd4567efgh"),
        ];
        for (input, expected) in cases {
            let masked = redact(input, &[])?;
            assert_eq!(masked.text(), expected, "{input}");
            assert_eq!(masked.restore(masked.text()), input);
        }
        Ok(())
    }

    /// Un numéro français ou marocain, ses groupes et le signe entre deux groupes.
    fn phone() -> impl Strategy<Value = String> {
        let start = proptest::sample::select(vec!["0", "+33 ", "+212 ", "00212"]);
        let sizes = proptest::sample::select(vec![
            vec![2, 2, 2, 2, 2],
            vec![2, 4, 4],
            vec![4, 3, 3],
            vec![4, 2, 2, 2],
            vec![3, 3, 4],
        ]);
        let signs = proptest::collection::vec(proptest::sample::select(vec![" ", ".", ":", "-"]), 4);
        (start, sizes, "[5-7][0-9]{8}", signs).prop_map(|(start, sizes, number, signs)| {
            let digits = format!("0{number}");
            let (mut groups, mut rest) = (Vec::new(), digits.as_str());
            for size in sizes {
                let (group, after) = rest.split_at(size);
                groups.push(group.to_owned());
                rest = after;
            }
            let mut text = groups.first().cloned().unwrap_or_default().replacen('0', start, 1);
            for (group, sign) in groups.iter().skip(1).zip(signs) {
                text.push_str(sign);
                text.push_str(group);
            }
            text
        })
    }

    proptest! {
        /// Relecture de la PR 332 (D1) : un numéro à dix chiffres n'est jamais lisible, quel que soit le signe entre ses
        /// groupes. Exceptions : une vraie suite d'heures (`06:12:12 13:14`), et les chiffres qui entourent quatre
        /// groupes à points, pris pour une adresse IP (`+212 [IP_1] 78`, six chiffres au plus).
        #[test]
        fn prop_redact_phone_never_readable(text in phone()) {
            let time = |t: &str| {
                let parts: Vec<&str> = t.split([':', '.']).collect();
                let limit = if t.contains(':') && !t.contains('.') { 3 } else { 2 };
                (2..=limit).contains(&parts.len()) && parts.iter().all(|p| p.len() <= 2)
                    && parts.iter().enumerate().all(|(i, p)| p.parse::<u8>().is_ok_and(|n| n < if i == 0 { 24 } else { 60 }))
            };
            prop_assume!(!text.split([' ', '-']).all(time));
            let masked = redact(&text, &[]).map_err(|e| TestCaseError::fail(e.to_string()))?;
            let left = masked.text().replace("_1]", "").chars().filter(char::is_ascii_digit).count();
            let allowed = if masked.text().contains("[IP_1]") { 6 } else { 0 };
            prop_assert!(left <= allowed, "{} : {}", text, masked.text());
        }
    }

    #[test]
    fn ac_p6_t1_redact_examples() -> Result<(), LlmError> {
        let masked =
            redact("Écrivez à ali@example.org ou au 06 12 34 56 78, IBAN FR76 3000 6000 0112 3456 7890 189.", &[])?;
        assert_eq!(masked.text(), "Écrivez à [EMAIL_1] ou au [TEL_1], IBAN [NUM_1].");
        // Même valeur, même repère ; les heures, versions et petits codes restent lisibles.
        let masked = redact("ali@example.org puis ali@example.org, à 17:30, version 6.12, code 12345", &[])?;
        assert_eq!(masked.text(), "[EMAIL_1] puis [EMAIL_1], à 17:30, version 6.12, code 12345");
        // Le brouillon du modèle reçoit les valeurs ; un repère inventé par le modèle reste tel quel.
        assert_eq!(
            masked.restore("Votre adresse : [EMAIL_1] ([EMAIL_2])."),
            "Votre adresse : ali@example.org ([EMAIL_2])."
        );
        // Un repère déjà présent dans le message n'est pas confondu avec les nôtres.
        let masked = redact("[EMAIL_1] et a@b.c", &[])?;
        assert_eq!(masked.text(), "[TXT_1] et [EMAIL_1]");
        assert_eq!(masked.restore(masked.text()), "[EMAIL_1] et a@b.c");
        let shown = format!("{masked:?}");
        assert!(!shown.contains("a@b.c") && shown.contains("Redacted") && shown.contains("entries: 2"), "{shown}");
        // Heures (avec secondes), plages horaires, dates courtes, versions, sigles à points, six chiffres, numéros
        // coupés par un trou de quatre signes restent lisibles.
        for plain in
            ["de 17:30 à 18:45 le 16/12, version 6.12.3", "à 17:30:00", "voir a.b.c.d", "123456", "123    4567"]
        {
            assert_eq!(redact(plain, &[])?.text(), plain);
        }
        // Bornes exactes : sept chiffres, quinze (téléphone) et seize (carte) ; `+` compris ; début d'IBAN exact.
        let cases = [
            ("1234567", "[TEL_1]"),
            ("123456789012345", "[TEL_1]"),
            ("4970 1012 3456 7890", "[NUM_1]"),
            ("+33 6 12 34 56 78", "[TEL_1]"),
            ("F176 3000 600", "F[TEL_1]"),
            ("FR76 3000 600", "[NUM_1]"),
            ("2001:0db8:0000:0000:0000:ff00:0042:8329", "[IP_1]"),
            ("x∶//y x:⁄⁄y x:∕∕y", "[URL_1] [URL_2] [URL_3]"),
            ("[TEL_] [TEL_1x [TEL_7]", "[TEL_] [TEL_1x [TXT_1]"),
        ];
        for (input, expected) in cases {
            assert_eq!(redact(input, &[])?.text(), expected, "{input}");
        }
        // Au-delà de la borne, refus sans rien parcourir.
        assert_eq!(redact(&"@ ".repeat(domain::limits::AI_REDACT_MAX_CHARS), &[]), Err(LlmError::RequestTooLarge));
        // À la borne, le pire cas reste linéaire (un repère par mot) : borne de temps large, pour un build de debug.
        let start = std::time::Instant::now();
        redact(&"@ ".repeat(domain::limits::AI_REDACT_MAX_CHARS / 2), &[])?;
        redact(&"1 a ".repeat(domain::limits::AI_REDACT_MAX_CHARS / 4), &[])?;
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
        Ok(())
    }
}
