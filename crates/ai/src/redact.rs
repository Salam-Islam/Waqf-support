//! Masquage réversible (AI §5) : les emails, adresses web, adresses IP, numéros (téléphone, IBAN, carte) d'un texte sont
//! remplacés par `[EMAIL_1]`, `[URL_1]`, `[IP_1]`, `[TEL_1]`, `[NUM_1]` avant tout envoi au modèle, et les personnes par
//! `[FEMME_1]`, `[HOMME_1]` ou `[PERSONNE_1]` (ADR 0025 §3). La correspondance reste en mémoire, pour réinjecter les
//! valeurs dans le brouillon montré à l'agent, jamais ailleurs.
//!
//! Règle de complétude (testée par propriétés) : après masquage, le texte ne porte plus aucun `@`, `://` ni `www.`, ni
//! mot qui ressemble à une adresse web (formes pleine chasse comprises), ni `AI_REDACT_MIN_DIGITS` chiffres séparés
//! par de petits trous (trois signes au plus et une seule fin de ligne, ni lettre, ni chiffre, ni `:`). Un texte qui ressemble
//! déjà à un repère (`[TEL_3]`, `tel_3`) est masqué lui aussi (`[TXT_1]`) : le retour au texte d'origine est toujours
//! exact, secrets exceptés, et une seule règle ([`tag_like`]) dit ce qui ressemble à un repère à l'aller et au retour.
//! Limites assumées : une date (`16/12/2026`) est masquée comme un numéro ; une heure (`17:30`) reste lisible.

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::Arc;

use domain::EmailAddress;
use domain::limits;
use domain::response::{fold, forbidden, web_like};

use crate::detector::Passed;
use crate::llm::LlmError;
use crate::personal::{self, Gender, Known};
use crate::profile::Profile;

/// Le brouillon porte un repère inconnu, inventé ou mal recopié : il ne se montre pas (AI §4, V11). Sans contenu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("repère inconnu ou abîmé dans la réponse")]
pub struct UnknownTag;

/// Texte masqué et la correspondance de toute sa conversation. `Debug` ne montre jamais les valeurs d'origine.
#[derive(Clone, PartialEq, Eq)]
pub struct Redacted {
    text: String,
    originals: Arc<HashMap<String, (Kind, String)>>,
    checked: Option<Passed>,
}

/// Un texte masqué et, pour chacun de ses caractères, sa place dans l'original (`None` : dans un repère).
pub(crate) struct Masked {
    pub(crate) redacted: Redacted,
    pub(crate) origins: Vec<Option<usize>>,
}

/// Ce que le second filet ajoute aux règles : ses places dans chaque message, et leurs valeurs à chercher partout.
#[derive(Default)]
pub(crate) struct Extra {
    pub(crate) zones: Vec<Vec<Span>>,
    pub(crate) values: Vec<(Kind, String)>,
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

    pub(crate) fn passed(self, proof: Passed) -> Self {
        Self { checked: Some(proof), ..self }
    }

    /// Relu par le second filet ([`crate::detector`]). Ne suffit pas à partir vers un modèle externe (ADR 0026).
    pub fn is_checked(&self) -> bool {
        self.checked.is_some()
    }

    /// Remet les valeurs d'origine dans le brouillon du modèle, une seule fois ; `[SECRET_n]` y reste un repère. Tout ce
    /// qui ressemble à un repère sans en être un de cette conversation est refusé.
    pub fn restore(&self, draft: &str) -> Result<String, UnknownTag> {
        self.replace_tags(draft, |found| match found {
            Some((tag, (Kind::Secret, _))) => Ok(tag),
            Some((_, (_, original))) => Ok(original),
            None => Err(UnknownTag),
        })
    }

    /// Comme [`Redacted::restore`], secrets compris : pour rendre à une personne le texte qu'elle vient elle-même d'écrire.
    pub(crate) fn restore_all(&self, draft: &str) -> Result<String, UnknownTag> {
        self.replace_tags(draft, |found| found.map(|(_, (_, original))| original.as_str()).ok_or(UnknownTag))
    }

    /// `text`, composé de textes masqués avec celui-ci par [`redact_all`] et de nos propres mots.
    pub(crate) fn composed(self, text: String) -> Self {
        Self { text, checked: None, ..self }
    }

    /// Le texte masqué sans ses repères : ce qui peut servir à une recherche.
    pub(crate) fn without_tags(&self) -> String {
        self.outside_tags(&self.text)
    }

    /// `text` sans ce qui ressemble à un repère.
    pub(crate) fn outside_tags(&self, text: &str) -> String {
        self.replace_tags(text, |_| Ok(" ")).unwrap_or_default()
    }

    /// Repères de cette conversation présents dans `text`.
    pub(crate) fn tags(&self, text: &str) -> BTreeSet<&str> {
        self.originals.keys().map(String::as_str).filter(|tag| text.contains(tag)).collect()
    }

    /// Vrai si une valeur que `draft` ferait revenir est une adresse web, même masquée sous un autre repère (`[EMAIL_1]` pour
    /// `https://site.example/@nom`).
    pub(crate) fn brings_link(&self, draft: &str) -> bool {
        let link = |value: &str| {
            let value: String = value.chars().map(fold).collect();
            value.contains("://") || web_like(&value) && EmailAddress::parse(&value).is_err()
        };
        let checked = self.replace_tags(draft, |found| match found {
            Some((_, (kind, value))) if *kind == Kind::Url || link(value) => Err(UnknownTag),
            _ => Ok(""),
        });
        checked.is_err()
    }

    /// Les règles y ont reconnu un email, un numéro ou une adresse IP (V9). Une date longue compte pour un numéro.
    pub(crate) fn holds_contact_details(&self) -> bool {
        self.originals.values().any(|(kind, _)| matches!(kind, Kind::Email | Kind::Ip | Kind::Phone | Kind::Number))
    }

    /// Texte d'origine, secrets compris : preuve que le masquage ne perd rien.
    #[cfg(test)]
    pub(crate) fn original(&self) -> Result<String, UnknownTag> {
        self.restore_all(&self.text)
    }

    fn replace_tags<'a>(
        &'a self,
        text: &str,
        with: impl Fn(Option<(&'a String, &'a (Kind, String))>) -> Result<&'a str, UnknownTag>,
    ) -> Result<String, UnknownTag> {
        let chars: Vec<char> = text.chars().collect();
        let folded = folded(&chars);
        let mut out = String::with_capacity(text.len());
        let mut next = 0;
        for (i, &c) in chars.iter().enumerate() {
            if i < next {
                continue;
            }
            if let Some(end) = tag_like(&folded, i) {
                let tag: String = chars.get(i..end).unwrap_or_default().iter().collect();
                out.push_str(with(self.originals.get_key_value(&tag))?);
                next = end;
            } else {
                out.push(c);
            }
        }
        Ok(out)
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
    Person(Gender),
    Address,
    Secret,
    Literal,
}

impl Kind {
    fn tag(self) -> &'static str {
        match self {
            Kind::Email => "EMAIL",
            Kind::Url => "URL",
            Kind::Ip => "IP",
            Kind::Phone => "TEL",
            Kind::Number => "NUM",
            Kind::Person(Gender::Woman) => "FEMME",
            Kind::Person(Gender::Man) => "HOMME",
            Kind::Person(Gender::Unsaid | Gender::Both) => "PERSONNE",
            Kind::Address => "ADR",
            Kind::Secret => "SECRET",
            Kind::Literal => "TXT",
        }
    }

    /// Les personnes partagent un seul compteur : `[FEMME_1]` et `[HOMME_1]` n'existent jamais ensemble, et un genre
    /// changé par le modèle est un repère inconnu, pas le nom d'une autre personne.
    fn counter(self) -> Kind {
        match self {
            Kind::Person(_) => Kind::Person(Gender::Unsaid),
            kind => kind,
        }
    }
}

/// Mots de nos repères, et « NOM », que le modèle peut inventer.
const TAG_WORDS: [&str; 12] =
    ["EMAIL", "URL", "IP", "TEL", "NUM", "FEMME", "HOMME", "PERSONNE", "ADR", "SECRET", "TXT", "NOM"];

/// Texte replié signe à signe ; un `\0` du texte est lu comme une espace ([`STOP`]).
fn folded(chars: &[char]) -> Vec<char> {
    chars.iter().map(|&c| if c == STOP { ' ' } else { fold(c) }).collect()
}

/// Fin (exclue) de ce qui commence en `start` et ressemble à un repère, exact, abîmé ou inventé, sans tenir compte de la
/// casse : entre crochets, un mot suivi de `_` et d'un nombre (`[امرأة_1]`), ou un de nos mots avec un nombre
/// (`[tel 1`, `[TEL\_1]`) ou seul (`[NOM]`) ; sans crochet ouvrant, un de nos mots, `_` et un nombre (`EMAIL_1`).
fn tag_like(text: &[char], start: usize) -> Option<usize> {
    let at = |i: usize| sign(text, i);
    let blank = |c: char| c != STOP && (c.is_whitespace() || forbidden(c));
    let open = at(start) == '[';
    if !open && start.checked_sub(1).is_some_and(|before| at(before).is_alphabetic()) {
        return None;
    }
    let from = if open { run_end(text, start + 1, |i| blank(at(i))) } else { start };
    let word_end = run_end(text, from, |i| at(i).is_alphabetic());
    let word = text.get(from..word_end).filter(|word| !word.is_empty())?.iter().collect::<String>().to_uppercase();
    let ours = TAG_WORDS.contains(&word.as_str());
    let link_end = run_end(text, word_end, |i| blank(at(i)) || matches!(at(i), '_' | '-' | '\\'));
    let linked = (word_end..link_end).any(|i| at(i) == '_');
    let end = run_end(text, link_end, |i| at(i).is_numeric());
    let numbered = end > link_end;
    let close = run_end(text, end, |i| blank(at(i)));
    let closed = open && at(close) == ']';
    let found = if open { numbered && (linked || ours) || ours && closed } else { ours && linked && numbered };
    found.then_some(if closed { close + 1 } else { end })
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

/// Début de l'adresse dans la fin d'un lien nommé (`guide](https://…)`), entre `start` et `end` ; l'adresse, elle, est toujours masquée.
fn address_after_label(text: &[char], start: usize, end: usize) -> Option<usize> {
    let word = text.get(start..end)?;
    let at = start + word.windows(2).position(|pair| pair == [']', '('])? + 2;
    let address: String = text.get(at..end)?.iter().take(8).collect();
    let address = address.to_lowercase();
    (address.starts_with("http://") || address.starts_with("https://")).then_some(at)
}

/// Une adresse email, web ou IP est-elle écrite en clair dans `text` ?
pub(crate) fn has_address(text: &str) -> bool {
    text.split_whitespace().any(|word| {
        let word: String = word.chars().map(fold).collect();
        word_kind(word.trim_matches(edge)).is_some()
    })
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

/// Masque un texte (message d'un contact, extrait d'une conversation), de la taille que le profil admet au plus.
/// `known` : le nom et l'adresse du contact déjà en base, à donner à chaque appel (liste vide seulement s'il n'y en a pas).
pub fn redact(profile: &Profile, input: &str, known: &[Known<'_>]) -> Result<Redacted, LlmError> {
    redact_all(profile, &[input], known)?.pop().ok_or(LlmError::RequestTooLarge)
}

/// Masque ensemble les messages d'une conversation, rendus dans leur ordre : même valeur, même repère partout, un nom
/// annoncé ou un genre écrit dans l'un vaut pour tous, et chaque texte masqué rend les valeurs de toute la conversation.
/// Au plus `AI_REDACT_MESSAGES_MAX` messages et `Profile::redact_max_chars` caractères en tout.
pub fn redact_all(profile: &Profile, inputs: &[&str], known: &[Known<'_>]) -> Result<Vec<Redacted>, LlmError> {
    Ok(mask(profile, inputs, known, &Extra::default())?.into_iter().map(|one| one.redacted).collect())
}

/// [`redact_all`], avec ce que le second filet a trouvé (rien au premier passage).
pub(crate) fn mask(
    profile: &Profile,
    inputs: &[&str],
    known: &[Known<'_>],
    extra: &Extra,
) -> Result<Vec<Masked>, LlmError> {
    let count: usize = inputs.iter().map(|input| input.chars().count()).sum();
    if inputs.len() > limits::AI_REDACT_MESSAGES_MAX || count > profile.redact_max_chars() {
        return Err(LlmError::RequestTooLarge);
    }
    let texts: Vec<Vec<char>> = inputs.iter().map(|input| input.chars().collect()).collect();
    let folded: Vec<Vec<char>> = texts.iter().map(|chars| folded(chars)).collect();
    let learned = personal::learn(&folded);
    let mut found = Vec::new();
    let mut genders: HashMap<String, Gender> = HashMap::new();
    for (n, text) in folded.iter().enumerate() {
        let zones = extra.zones.get(n).map_or(&[][..], Vec::as_slice);
        let spans = spans(text, known, &learned, zones, &extra.values)?;
        for &(s, e, kind) in &spans {
            if let Kind::Person(written) = kind {
                let gender = genders.entry(personal::form(text, s, e)).or_insert(Gender::Unsaid);
                *gender = gender.with(written);
            }
        }
        found.push(spans);
    }
    let mut tags: HashMap<(Kind, String), String> = HashMap::new();
    let mut originals = HashMap::new();
    let mut counts: HashMap<Kind, usize> = HashMap::new();
    let mut masked = Vec::new();
    for ((chars, folded), spans) in texts.iter().zip(&folded).zip(found) {
        let mut text = String::new();
        let mut origins = Vec::new();
        let mut at = 0;
        for (s, e, kind) in spans {
            text.extend(chars.get(at..s).unwrap_or_default());
            origins.extend((at..s).map(Some));
            let kind = match kind {
                Kind::Person(_) => {
                    Kind::Person(genders.get(&personal::form(folded, s, e)).copied().unwrap_or(Gender::Unsaid))
                }
                kind => kind,
            };
            let original: String = chars.get(s..e).unwrap_or_default().iter().collect();
            let tag = tags.entry((kind, original.clone())).or_insert_with(|| {
                let n = counts.entry(kind.counter()).or_insert(0);
                *n += 1;
                let tag = format!("[{}_{n}]", kind.tag());
                originals.insert(tag.clone(), (kind, original));
                tag
            });
            text.push_str(tag);
            origins.extend(tag.chars().map(|_| None));
            at = e;
        }
        text.extend(chars.get(at..).unwrap_or_default());
        origins.extend((at..chars.len()).map(Some));
        masked.push((text, origins));
    }
    let originals = Arc::new(originals);
    let redacted = |text| Redacted { text, originals: Arc::clone(&originals), checked: None };
    Ok(masked.into_iter().map(|(text, origins)| Masked { redacted: redacted(text), origins }).collect())
}

/// Zones à masquer d'un texte replié, dans l'ordre, sans recouvrement. `zones` et `values` : ce que le second filet y a
/// trouvé, et partout dans la conversation.
fn spans(
    folded: &[char],
    known: &[Known<'_>],
    learned: &[String],
    zones: &[Span],
    values: &[(Kind, String)],
) -> Result<Vec<Span>, LlmError> {
    let mut spans: Vec<Span> = Vec::new();
    let mut taken = vec![false; folded.len()];
    // 1. Mots : email, adresse IP, adresse web (ponctuation autour retirée, sinon le mot entier).
    let word = |s: usize, e: usize| folded.get(s..e).unwrap_or_default().iter().collect::<String>();
    let mut words = Vec::new();
    let mut start = None;
    for (j, c) in folded.iter().chain([&' ']).enumerate() {
        match (c.is_whitespace(), start) {
            (true, Some(s)) => {
                // Un lien nommé, `[notre guide](https://…)` : le libellé reste lisible, l'adresse est un mot à part.
                let s = match address_after_label(folded, s, j) {
                    Some(address) => {
                        words.push((s, address));
                        address
                    }
                    None => s,
                };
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
    for span in personal::spans(folded, known, learned)? {
        take_free(&mut spans, &mut taken, folded, span);
    }
    // 3. Numéros, jamais à travers une zone prise ni depuis l'intérieur d'un numéro déjà pris.
    let free =
        |taken: &[bool]| -> Vec<char> { folded.iter().zip(taken).map(|(&c, &t)| if t { STOP } else { c }).collect() };
    let mut open = free(&taken);
    separate_times(&mut open);
    for i in 0..open.len() {
        if taken.get(i) == Some(&false)
            && let Some((end, kind)) = number_at(&open, i)
        {
            take(&mut spans, &mut taken, i, end, kind);
        }
    }
    // 4. Second filet, après les règles pour ne rien leur retirer : la plus longue zone d'abord et, à longueur égale, celle
    // qui porte un genre.
    let mut found = personal::detected(folded, values);
    found.extend(zones);
    found.sort_by_key(|&(start, end, _)| std::cmp::Reverse(end - start));
    for span in found {
        take_free(&mut spans, &mut taken, folded, span);
    }
    // 5. Textes déjà en forme de repère, lus comme [`Redacted::restore`] les lira (une zone prise y est un crochet).
    let open = free(&taken);
    for i in 0..open.len() {
        if taken.get(i) == Some(&false)
            && let Some(end) = tag_like(&open, i)
        {
            take(&mut spans, &mut taken, i, end, Kind::Literal);
        }
    }
    spans.sort_by_key(|(s, _, _)| *s);
    Ok(spans)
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
    /// Civilité et nom fictif : le nom ne se lit plus, la civilité reste.
    const TITLED: &[(&str, &str)] = &[
        ("Mme Benali", "Benali"),
        ("mon frère Karim Exemple", "Karim"),
        ("Mr. Brown", "Brown"),
        ("السيدة فاطمة", "فاطمة"),
        ("M. Haddad", "Haddad"),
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
        let marks = TAG_WORDS.map(|word| format!("[{}_", word.to_lowercase()));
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
            proptest::sample::select(SENSITIVE).prop_map(|p| (p, Some(p))),
            proptest::sample::select(TITLED).prop_map(|(p, name)| (p, Some(name))),
            proptest::sample::select(PLAIN).prop_map(|p| (p, None)),
        ];
        proptest::collection::vec((piece, proptest::sample::select(SEPARATORS)), 1..12).prop_map(|parts| {
            let mut text = String::new();
            let mut secrets = Vec::new();
            for ((piece, secret), sep) in parts {
                text.push_str(piece);
                text.push_str(sep);
                secrets.extend(secret);
            }
            (text, secrets)
        })
    }

    /// Un texte recomposé n'a pas été relu par le détecteur, même si ses parties l'ont été.
    #[tokio::test]
    async fn ac_p6_t3_composed_text_is_not_checked() -> Result<(), crate::detector::DetectorError> {
        let quiet = crate::scripted::ScriptedDetector::new(vec![Ok(vec![])]);
        for one in crate::detector::redact_checked(&Profile::local(), &["écran noir"], &[], &quiet).await? {
            assert!(one.is_checked());
            let whole = one.composed("Contact : écran noir".to_owned());
            assert_eq!((whole.is_checked(), whole.text()), (false, "Contact : écran noir"));
        }
        Ok(())
    }

    proptest! {
        /// Deux messages masqués ensemble : réversible, complet, et le brouillon qui recopie un message masqué rend tout
        /// sauf les secrets, avec la correspondance de l'un comme de l'autre.
        #[test]
        fn prop_redact_reversible_and_complete((first, mut secrets) in mixed(), (second, more) in mixed()) {
            let texts = [first.as_str(), second.as_str()];
            let masked = redact_all(&Profile::local(), &texts, KNOWN).map_err(|e| TestCaseError::fail(e.to_string()))?;
            secrets.extend(more);
            for (one, text) in masked.iter().zip(texts) {
                check_masked(one, text)?;
                for secret in &secrets {
                    prop_assert!(!one.text().contains(secret), "{secret} reste dans {:?}", one.text());
                }
                for other in &masked {
                    prop_assert_eq!(other.restore(one.text()), one.restore(one.text()));
                }
            }
        }

        #[test]
        // Alphabet resserré sur les signes qui comptent (chiffres de deux écritures, `@`, `:`, `/`, `[`, `_`, lettres des
        // repères), pour que les cas limites sortent souvent.
        fn prop_redact_reversible_and_complete_on_any_text(text in "[a-zA-Z0-9@:/.w ()+\\-\\[\\]_٣＠\n]{0,60}|\\PC{0,60}") {
            check_masked(&redact(&Profile::local(), &text, KNOWN).map_err(|e| TestCaseError::fail(e.to_string()))?, &text)?;
        }

        /// Repères entiers, abîmés ou coupés, mêlés à des numéros et à des noms : jamais lus autrement au retour.
        #[test]
        fn prop_redact_typed_tags_reversible(
            text in "([\\[\\] _\\\\\u{0}-]|TEL|tel|FEMME|NOM|mdp :|x|1|0612345|Mme Ab|[\\[]TEL_1[\\]]|[\\[]FEMME_1[\\]]){0,14}"
        ) {
            check_masked(&redact(&Profile::local(), &text, KNOWN).map_err(|e| TestCaseError::fail(e.to_string()))?, &text)?;
        }
    }

    fn check_masked(masked: &Redacted, text: &str) -> Result<(), TestCaseError> {
        prop_assert_eq!(masked.original(), Ok(text.to_owned()));
        prop_assert!(complete(masked.text()), "incomplet : {:?}", masked.text());
        let restored = masked.restore(masked.text()).map_err(|e| TestCaseError::fail(e.to_string()))?;
        for (tag, (kind, secret)) in masked.originals.iter().filter(|(_, (kind, _))| *kind == Kind::Secret) {
            prop_assert!(!masked.text().contains(tag.as_str()) || restored.contains(tag.as_str()), "{kind:?} {secret}");
        }
        if !masked.text().contains("[SECRET_") {
            prop_assert_eq!(restored, text);
        }
        Ok(())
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
            let masked = redact(&Profile::local(), input, &[])?;
            assert_eq!(masked.text(), expected, "{input}");
            assert_eq!(masked.original().as_deref(), Ok(input));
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
            let masked = redact(&Profile::local(), &text, &[]).map_err(|e| TestCaseError::fail(e.to_string()))?;
            let left = masked.text().replace("_1]", "").chars().filter(char::is_ascii_digit).count();
            let allowed = if masked.text().contains("[IP_1]") { 6 } else { 0 };
            prop_assert!(left <= allowed, "{} : {}", text, masked.text());
        }
    }

    #[test]
    fn ac_p6_t1_redact_examples() -> Result<(), LlmError> {
        let masked = redact(
            &Profile::local(),
            "Écrivez à ali@example.org ou au 06 12 34 56 78, IBAN FR76 3000 6000 0112 3456 7890 189.",
            &[],
        )?;
        assert_eq!(masked.text(), "Écrivez à [EMAIL_1] ou au [TEL_1], IBAN [NUM_1].");
        // Même valeur, même repère ; les heures, versions et petits codes restent lisibles.
        let masked =
            redact(&Profile::local(), "ali@example.org puis ali@example.org, à 17:30, version 6.12, code 12345", &[])?;
        assert_eq!(masked.text(), "[EMAIL_1] puis [EMAIL_1], à 17:30, version 6.12, code 12345");
        // Le brouillon du modèle reçoit les valeurs (repère inventé : `ac_p6_t9_unknown_tag_blocks_the_draft`).
        assert_eq!(masked.restore("Votre adresse : [EMAIL_1].").as_deref(), Ok("Votre adresse : ali@example.org."));
        // Un repère déjà présent dans le message n'est pas confondu avec les nôtres.
        let masked = redact(&Profile::local(), "[EMAIL_1] et a@b.c", &[])?;
        assert_eq!(masked.text(), "[TXT_1] et [EMAIL_1]");
        assert_eq!(masked.restore(masked.text()).as_deref(), Ok("[EMAIL_1] et a@b.c"));
        let shown = format!("{masked:?}");
        assert!(!shown.contains("a@b.c") && shown.contains("Redacted") && shown.contains("entries: 2"), "{shown}");
        // Heures (avec secondes), plages horaires, dates courtes, versions, sigles à points, six chiffres, numéros
        // coupés par un trou de quatre signes restent lisibles.
        for plain in
            ["de 17:30 à 18:45 le 16/12, version 6.12.3", "à 17:30:00", "voir a.b.c.d", "123456", "123    4567"]
        {
            assert_eq!(redact(&Profile::local(), plain, &[])?.text(), plain);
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
            ("[TEL_] [TEL_1x [TEL_7]", "[TXT_1] [TXT_2]x [TXT_3]"),
        ];
        for (input, expected) in cases {
            assert_eq!(redact(&Profile::local(), input, &[])?.text(), expected, "{input}");
        }
        // Au-delà de la borne, refus sans rien parcourir.
        assert_eq!(
            redact(&Profile::local(), &"@ ".repeat(domain::limits::AI_REDACT_MAX_CHARS), &[]),
            Err(LlmError::RequestTooLarge)
        );
        // À la borne, le pire cas reste linéaire (un repère par mot) : borne de temps large, pour un build de debug.
        let start = std::time::Instant::now();
        redact(&Profile::local(), &"@ ".repeat(domain::limits::AI_REDACT_MAX_CHARS / 2), &[])?;
        redact(&Profile::local(), &"1 a ".repeat(domain::limits::AI_REDACT_MAX_CHARS / 4), &[])?;
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
        Ok(())
    }
}
