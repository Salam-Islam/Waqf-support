//! Masquage réversible (AI §5) : les emails, adresses web, adresses IP, numéros (téléphone, IBAN, carte) d'un texte sont
//! remplacés par `[EMAIL_1]`, `[URL_1]`, `[IP_1]`, `[TEL_1]`, `[NUM_1]` avant tout envoi au modèle. La correspondance
//! reste en mémoire, pour réinjecter les valeurs dans le brouillon montré à l'agent, jamais ailleurs.
//!
//! Règle de complétude (testée par propriétés) : après masquage, le texte ne porte plus aucun `@`, `://` ni `www.`, ni
//! mot qui ressemble à une adresse web (formes pleine chasse comprises), ni `AI_REDACT_MIN_DIGITS` chiffres séparés
//! par de petits trous (trois signes au plus, ni lettre, ni chiffre, ni `:`, ni fin de ligne). Un texte qui ressemble
//! déjà à un repère (`[TEL_3]`) est masqué lui aussi (`[TXT_1]`) : le retour au texte d'origine est toujours exact.
//! Limites assumées : une date (`16/12/2026`) est masquée comme un numéro ; une heure (`17:30`) reste lisible.

use std::collections::HashMap;
use std::fmt;

use domain::limits;
use domain::response::{fold, web_like};

use crate::llm::LlmError;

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
        let mut i = 0;
        while let Some(&c) = chars.get(i) {
            let found = placeholder_end(&chars, i).and_then(|end| {
                let tag: String = chars.get(i..end).unwrap_or_default().iter().collect();
                self.originals.get(&tag).map(|original| (end, original))
            });
            if let Some((end, original)) = found {
                out.push_str(with(original));
                i = end;
            } else {
                out.push(c);
                i += 1;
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
enum Kind {
    Email,
    Url,
    Ip,
    Phone,
    Number,
    Literal,
}

impl Kind {
    const ALL: [Kind; 6] = [Kind::Email, Kind::Url, Kind::Ip, Kind::Phone, Kind::Number, Kind::Literal];

    fn tag(self) -> &'static str {
        match self {
            Kind::Email => "EMAIL",
            Kind::Url => "URL",
            Kind::Ip => "IP",
            Kind::Phone => "TEL",
            Kind::Number => "NUM",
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
        let ipv6 = colons >= 2 && (piece.contains("::") || colons >= 5);
        ipv6 || piece.split(':').any(|p| ipv4(p.trim_matches('.')))
    })
}

/// Genre d'un mot (déjà replié) : email, adresse web ou adresse IP.
fn word_kind(word: &str) -> Option<Kind> {
    let lower = word.to_lowercase();
    if lower.contains('@') {
        Some(Kind::Email)
    } else if has_ip(&lower) {
        Some(Kind::Ip)
    } else if lower.contains("://") || web_like(&lower) {
        Some(Kind::Url)
    } else {
        None
    }
}

/// Signe admis dans le petit trou entre deux chiffres d'un numéro : ni lettre, ni chiffre, ni `:` (une heure reste
/// lisible), ni fin de ligne. Espaces fines, tirets, barres, virgule arabe, signes invisibles et accents compris.
fn number_gap(c: char) -> bool {
    !c.is_alphanumeric() && c != ':' && c != '\n'
}

/// Trou le plus long admis entre deux chiffres d'un numéro, en signes.
const NUMBER_GAP_MAX: usize = 3;

/// Numéro qui commence en `start` (chiffre, `+` suivi d'un chiffre, ou début d'IBAN `AA00`) : fin exclue et genre,
/// s'il compte au moins `AI_REDACT_MIN_DIGITS` chiffres.
fn number_at(folded: &[char], start: usize) -> Option<(usize, Kind)> {
    let at = |i: usize| folded.get(i).copied().unwrap_or('\n');
    let iban = start.checked_sub(1).is_none_or(|p| !at(p).is_alphanumeric())
        && at(start).is_ascii_uppercase()
        && at(start + 1).is_ascii_uppercase()
        && at(start + 2).is_ascii_digit()
        && at(start + 3).is_ascii_digit();
    if !iban && !(at(start).is_numeric() || (at(start) == '+' && at(start + 1).is_numeric())) {
        return None;
    }
    let body = |c: char| c.is_numeric() || (iban && c.is_ascii_uppercase());
    let (mut end, mut digits, mut i) = (start, 0, start + usize::from(at(start) == '+'));
    // Au-delà du texte, `at` rend une fin de ligne : ni chiffre, ni trou, la boucle s'arrête.
    loop {
        if body(at(i)) {
            digits += usize::from(at(i).is_numeric());
            i += 1;
            end = i;
            continue;
        }
        let gap = (i..i + NUMBER_GAP_MAX).take_while(|&j| number_gap(at(j))).count();
        if gap == 0 || !body(at(i + gap)) {
            break;
        }
        i += gap;
    }
    if digits < limits::AI_REDACT_MIN_DIGITS {
        return None;
    }
    Some((end, if iban || digits > 15 { Kind::Number } else { Kind::Phone }))
}

type Span = (usize, usize, Kind);

/// Prend la zone `s..e` si aucun de ses signes n'est déjà pris.
fn take(spans: &mut Vec<Span>, taken: &mut [bool], s: usize, e: usize, kind: Kind) {
    if let Some(range) = taken.get_mut(s..e)
        && range.iter().all(|t| !t)
    {
        range.fill(true);
        spans.push((s, e, kind));
    }
}

/// Masque un texte (message d'un contact, extrait d'une conversation) d'au plus `AI_REDACT_MAX_CHARS` caractères.
pub fn redact(input: &str) -> Result<Redacted, LlmError> {
    let chars: Vec<char> = input.chars().collect();
    if chars.len() > limits::AI_REDACT_MAX_CHARS {
        return Err(LlmError::RequestTooLarge);
    }
    let folded: Vec<char> = chars.iter().map(|&c| fold(c)).collect();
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
    for (i, end) in words {
        let slice = folded.get(i..end).unwrap_or_default();
        let s = i + slice.iter().take_while(|&&c| edge(c)).count();
        let e = (end - slice.iter().rev().take_while(|&&c| edge(c)).count()).max(s);
        let found = word_kind(&word(s, e)).map(|k| (s, e, k)).or_else(|| word_kind(&word(i, end)).map(|k| (i, end, k)));
        if let Some((s, e, kind)) = found {
            take(&mut spans, &mut taken, s, e, kind);
        }
    }
    // 2. Textes déjà en forme de repère (aucun ne peut commencer dans un autre) ; 3. numéros, jamais à travers une zone
    // prise ni depuis l'intérieur d'un numéro déjà pris.
    for i in 0..chars.len() {
        if let Some(end) = placeholder_end(&chars, i) {
            take(&mut spans, &mut taken, i, end, Kind::Literal);
        }
    }
    let open: Vec<char> = folded.iter().zip(&taken).map(|(&c, &t)| if t { '\n' } else { c }).collect();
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
    ];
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
    /// (après repli pleine chasse) : la même règle que le masquage, écrite autrement.
    fn complete(text: &str) -> bool {
        let folded: String = text.chars().map(fold).collect::<String>().to_lowercase();
        let (mut digits, mut gap, mut longest) = (0_usize, 0_usize, 0_usize);
        for c in folded.chars() {
            if c.is_numeric() {
                digits = if gap > 3 { 1 } else { digits + 1 };
                gap = 0;
            } else if c.is_alphanumeric() || c == ':' || c == '\n' {
                (digits, gap) = (0, 0);
            } else {
                gap += 1;
            }
            longest = longest.max(digits);
        }
        let web = folded.split_whitespace().any(|w| w.contains("://") || web_like(w));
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
            let masked = redact(&text).map_err(|e| TestCaseError::fail(e.to_string()))?;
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
            let masked = redact(&text).map_err(|e| TestCaseError::fail(e.to_string()))?;
            prop_assert_eq!(masked.restore(masked.text()), text.clone());
            prop_assert!(complete(masked.text()), "incomplet : {:?}", masked.text());
        }
    }

    #[test]
    fn ac_p6_t1_redact_examples() -> Result<(), LlmError> {
        let masked = redact("Écrivez à ali@example.org ou au 06 12 34 56 78, IBAN FR76 3000 6000 0112 3456 7890 189.")?;
        assert_eq!(masked.text(), "Écrivez à [EMAIL_1] ou au [TEL_1], IBAN [NUM_1].");
        // Même valeur, même repère ; les heures, versions et petits codes restent lisibles.
        let masked = redact("ali@example.org puis ali@example.org, à 17:30, version 6.12, code 12345")?;
        assert_eq!(masked.text(), "[EMAIL_1] puis [EMAIL_1], à 17:30, version 6.12, code 12345");
        // Le brouillon du modèle reçoit les valeurs ; un repère inventé par le modèle reste tel quel.
        assert_eq!(
            masked.restore("Votre adresse : [EMAIL_1] ([EMAIL_2])."),
            "Votre adresse : ali@example.org ([EMAIL_2])."
        );
        // Un repère déjà présent dans le message n'est pas confondu avec les nôtres.
        let masked = redact("[EMAIL_1] et a@b.c")?;
        assert_eq!(masked.text(), "[TXT_1] et [EMAIL_1]");
        assert_eq!(masked.restore(masked.text()), "[EMAIL_1] et a@b.c");
        let shown = format!("{masked:?}");
        assert!(!shown.contains("a@b.c") && shown.contains("Redacted") && shown.contains("entries: 2"), "{shown}");
        // Heures (avec secondes), plages horaires, dates courtes, versions, sigles à points, six chiffres, numéros
        // coupés par un trou de quatre signes restent lisibles.
        for plain in
            ["de 17:30 à 18:45 le 16/12, version 6.12.3", "à 17:30:00", "voir a.b.c.d", "123456", "123    4567"]
        {
            assert_eq!(redact(plain)?.text(), plain);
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
            assert_eq!(redact(input)?.text(), expected, "{input}");
        }
        // Au-delà de la borne, refus sans rien parcourir.
        assert_eq!(redact(&"@ ".repeat(domain::limits::AI_REDACT_MAX_CHARS)), Err(LlmError::RequestTooLarge));
        // À la borne, le pire cas reste linéaire (un repère par mot) : borne de temps large, pour un build de debug.
        let start = std::time::Instant::now();
        redact(&"@ ".repeat(domain::limits::AI_REDACT_MAX_CHARS / 2))?;
        redact(&"1 a ".repeat(domain::limits::AI_REDACT_MAX_CHARS / 4))?;
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
        Ok(())
    }
}
