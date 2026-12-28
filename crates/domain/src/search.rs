//! Recherche de demandes (P1-T21e1, SPEC F-SEARCH-2, CIBLE écran 09) : quelques mots cherchés comme une suite, puis
//! un seul regroupement à la fois. P2-T5a (F-SEARCH-1) : mots et texte cherché passent par la même normalisation
//! (`normalize`, et `search_normalize` dans la base), filtres `tag:` `lang:` `from:` (`Query`). L'index (trigrammes,
//! P2-T5b) est dans la base ; ce module ne fait que lire l'entrée et ranger des résultats déjà bornés.

use std::time::Duration;

use crate::limits::{BULK_PICKS_MAX, SEARCH_PERIOD_DAYS, SEARCH_TEXT_MAX_CHARS};
use crate::tag::TagSlug;
use crate::{ConversationNumber, ConversationPrefix, EmailAddress, Locale, Timestamp, Version};

/// Les mots cherchés : sans caractère de contrôle ni contrôle bidirectionnel, blancs réduits à une espace, au plus
/// `limits::SEARCH_TEXT_MAX_CHARS` caractères, jamais vides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchText(String);

/// Mots cherchés refusés.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SearchTextError {
    #[error("recherche trop longue")]
    TooLong,
}

impl SearchText {
    /// `Ok(None)` : rien à chercher (champ vide ou seulement des blancs) ; la page montre alors toute la période.
    pub fn parse(input: &str) -> Result<Option<Self>, SearchTextError> {
        // Marques de direction et caractères de largeur nulle : invisibles à la frappe, ils feraient tout manquer.
        let clean = crate::inbox::neutralize_bidi(input)
            .replace(['\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{061C}', '\u{FEFF}'], "");
        let text = clean.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            return Ok(None);
        }
        if text.chars().count() > SEARCH_TEXT_MAX_CHARS {
            return Err(SearchTextError::TooLong);
        }
        Ok(Some(Self(text)))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Lettres remplacées par la normalisation, une à une : `FOLD_FROM[i]` devient `FOLD_TO[i]`. Les mêmes paires sont
/// dans la fonction SQL `search_normalize` (migration 0062), coupées par écriture ; un test compare les deux sorties.
/// Latin minuscule accentué → lettre de base ; alif à hamza ou madda et alif wasla → ا ; ى → ي ; ة → ه ; ؤ → و ;
/// ئ → ي ; chiffres arabes-indiens et persans → 0-9 ; sigma final → σ.
pub const FOLD_FROM: &str = "àáâãäåāăąçćĉċčďđèéêëēĕėęěĝğġģĥħìíîïĩīĭįıĵķĺļľŀłñńņňòóôõöøōŏőŕŗřśŝşšșţťŧțùúûüũūŭůűųŵýÿŷźżž\
                             أإآٱىةؤئ٠١٢٣٤٥٦٧٨٩۰۱۲۳۴۵۶۷۸۹ς";
pub const FOLD_TO: &str = "aaaaaaaaacccccddeeeeeeeeegggghhiiiiiiiiijklllllnnnnooooooooorrrsssssttttuuuuuuuuuuwyyyzzz\
                           اااايهوي01234567890123456789σ";

/// Signes retirés : accents combinants latins, signes coraniques, harakat (tashkil), alif suscrit et tatweel ; puis
/// invisibles : largeur nulle, marques et contrôles de direction, marque arabe de lettre, BOM.
fn is_removed(c: char) -> bool {
    matches!(c, '\u{0300}'..='\u{036F}'
        | '\u{0610}'..='\u{061A}'
        | '\u{061C}'
        | '\u{0640}'
        | '\u{064B}'..='\u{065F}'
        | '\u{0670}'
        | '\u{06D6}'..='\u{06DC}'
        | '\u{06DF}'..='\u{06E8}'
        | '\u{06EA}'..='\u{06ED}'
        | '\u{200B}'..='\u{200F}'
        | '\u{202A}'..='\u{202E}'
        | '\u{2066}'..='\u{2069}'
        | '\u{FEFF}')
}

/// Blancs Unicode (propriété `White_Space`) : une suite de blancs devient une espace. Liste écrite ici, et la même
/// dans `search_normalize`, plutôt que `char::is_whitespace`, pour ne pas dépendre de la version d'Unicode.
fn is_blank(c: char) -> bool {
    matches!(c, '\t'..='\r'
        | ' '
        | '\u{0085}'
        | '\u{00A0}'
        | '\u{1680}'
        | '\u{2000}'..='\u{200A}'
        | '\u{2028}'
        | '\u{2029}'
        | '\u{202F}'
        | '\u{205F}'
        | '\u{3000}')
}

/// Forme de recherche d'un texte (SPEC F-SEARCH-1) : minuscules Unicode, signes et invisibles de `is_removed` retirés,
/// lettres de `FOLD_FROM` remplacées, puis chaque suite de blancs réduite à une espace. Idempotente ; ne fait jamais
/// grandir le texte (en caractères).
#[must_use]
pub fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let lower = text.to_lowercase();
    let folded = lower
        .chars()
        .filter(|c| !is_removed(*c))
        .map(|c| FOLD_FROM.chars().zip(FOLD_TO.chars()).find(|(from, _)| *from == c).map_or(c, |(_, to)| to));
    for c in folded {
        if !is_blank(c) {
            out.push(c);
        } else if !out.ends_with(' ') {
            out.push(' ');
        }
    }
    out
}

/// Les mots cherchés par le public dans le centre d'aide (P4-T2b) : normalisés, chacun une fois, tous exigés, dans
/// n'importe quel ordre. Jamais vide. Aucun filtre : `tag:x` est un mot comme un autre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Words(Vec<String>);

impl Words {
    /// `None` : rien ne reste après normalisation (seulement des voyelles, un tatweel…).
    #[must_use]
    pub fn parse(text: &SearchText) -> Option<Self> {
        let mut words: Vec<String> = Vec::new();
        for word in normalize(text.as_str()).split(' ') {
            if !word.is_empty() && !words.iter().any(|known| known == word) {
                words.push(word.to_owned());
            }
        }
        if words.is_empty() { None } else { Some(Self(words)) }
    }

    #[must_use]
    pub fn as_slice(&self) -> &[String] {
        &self.0
    }
}

/// Filtre de la syntaxe de recherche.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    /// `tag:<slug>`
    Tag,
    /// `lang:<code>`
    Lang,
    /// `from:<adresse>`
    From,
}

/// Recherche refusée : la page le dit et ne cherche rien.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum QueryError {
    #[error("filtre mal formé")]
    Malformed(Filter),
    #[error("filtre répété")]
    Repeated(Filter),
    /// Des mots, mais rien ne reste après normalisation (seulement des voyelles, un tatweel…).
    #[error("rien à chercher")]
    Empty,
}

/// Recherche analysée : mots normalisés (une suite, cherchée telle quelle) et au plus un filtre de chaque sorte.
/// `Query::default()` : tout, sans filtre.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    words: Option<String>,
    tag: Option<TagSlug>,
    lang: Option<Locale>,
    from: Option<EmailAddress>,
    number: Option<ConversationNumber>,
}

impl Query {
    /// Un mot qui commence exactement par `tag:`, `lang:` ou `from:` est un filtre ; les autres mots sont cherchés.
    pub fn parse(text: &SearchText) -> Result<Self, QueryError> {
        let mut query = Self::default();
        let mut words = Vec::new();
        for word in text.as_str().split(' ') {
            if let Some(value) = word.strip_prefix("tag:") {
                let slug = TagSlug::parse(value).map_err(|_| QueryError::Malformed(Filter::Tag))?;
                set(&mut query.tag, slug, Filter::Tag)?;
            } else if let Some(value) = word.strip_prefix("lang:") {
                let lang = Locale::parse(value).map_err(|_| QueryError::Malformed(Filter::Lang))?;
                set(&mut query.lang, lang, Filter::Lang)?;
            } else if let Some(value) = word.strip_prefix("from:") {
                let from = EmailAddress::parse(value).map_err(|_| QueryError::Malformed(Filter::From))?;
                set(&mut query.from, from, Filter::From)?;
            } else {
                words.push(word);
            }
        }
        if words.is_empty() {
            return Ok(query);
        }
        let words = normalize(&words.join(" ")).trim_matches(' ').to_owned();
        if words.is_empty() {
            return Err(QueryError::Empty);
        }
        query.words = Some(words);
        Ok(query)
    }

    /// Cherche aussi la demande dont les mots sont, à eux seuls, le numéro (P1-T22j) : « WS-1003 », « ws-1003 » ou « 1003 ».
    #[must_use]
    pub fn or_number(mut self, prefix: &ConversationPrefix) -> Self {
        self.number = self.words.as_deref().and_then(|words| {
            let lower = prefix.as_str().to_ascii_lowercase();
            let digits = words.strip_prefix(&lower).and_then(|rest| rest.strip_prefix('-')).unwrap_or(words);
            ConversationNumber::parse(&format!("{}-{digits}", prefix.as_str()), prefix).ok()
        });
        self
    }

    #[must_use]
    pub fn number(&self) -> Option<ConversationNumber> {
        self.number
    }

    /// Mots normalisés, `None` sans mot.
    #[must_use]
    pub fn words(&self) -> Option<&str> {
        self.words.as_deref()
    }

    #[must_use]
    pub fn tag(&self) -> Option<&TagSlug> {
        self.tag.as_ref()
    }

    #[must_use]
    pub fn lang(&self) -> Option<&Locale> {
        self.lang.as_ref()
    }

    #[must_use]
    pub fn from(&self) -> Option<&EmailAddress> {
        self.from.as_ref()
    }
}

fn set<T>(slot: &mut Option<T>, value: T, filter: Filter) -> Result<(), QueryError> {
    if slot.replace(value).is_some() { Err(QueryError::Repeated(filter)) } else { Ok(()) }
}

/// Le regroupement unique de la page : un seul à la fois.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupBy {
    Tag,
    Person,
    Language,
    Status,
    Nothing,
}

impl GroupBy {
    /// Dans l'ordre de l'écran ; le premier est celui par défaut.
    pub const ALL: [Self; 5] = [Self::Tag, Self::Person, Self::Language, Self::Status, Self::Nothing];

    /// Nom dans l'URL (`?by=`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tag => "tag",
            Self::Person => "person",
            Self::Language => "language",
            Self::Status => "status",
            Self::Nothing => "none",
        }
    }

    /// Une des écritures exactes, rien d'autre.
    pub fn parse(input: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|by| by.as_str() == input)
    }
}

/// Période cherchée, sur la dernière activité de la demande.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Period {
    /// Les `limits::SEARCH_PERIOD_DAYS` derniers jours (par défaut).
    Recent,
    All,
}

impl Period {
    /// Nom dans l'URL (`?period=`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Recent => "recent",
            Self::All => "all",
        }
    }

    pub fn parse(input: &str) -> Option<Self> {
        [Self::Recent, Self::All].into_iter().find(|period| period.as_str() == input)
    }

    /// Instant à partir duquel une activité compte : `now` moins autant de fois 24 heures écoulées ; `None` pour toute
    /// la période.
    #[must_use]
    pub fn since(self, now: Timestamp) -> Option<Timestamp> {
        match self {
            Self::Recent => Some(
                now.checked_sub(Duration::from_hours(u64::from(SEARCH_PERIOD_DAYS) * 24)).unwrap_or(Timestamp::EPOCH),
            ),
            Self::All => None,
        }
    }
}

/// Un groupe de résultats : sa clé (vide : « sans » valeur, par exemple sans étiquette) et les positions des
/// résultats, dans leur ordre d'arrivée.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub key: String,
    pub members: Vec<usize>,
}

/// Range des résultats déjà bornés : `keys[i]` donne les clés du résultat `i` (plusieurs étiquettes : il est dans
/// chacun de leurs groupes ; aucune clé : dans le groupe à clé vide). Les groupes vont du plus grand au plus petit,
/// à taille égale par clé ; le groupe à clé vide est toujours le dernier.
#[must_use]
pub fn group(keys: &[Vec<String>]) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for (row, row_keys) in keys.iter().enumerate() {
        let none = [String::new()];
        let row_keys = if row_keys.is_empty() { &none[..] } else { row_keys.as_slice() };
        for key in row_keys {
            match groups.iter_mut().find(|g| &g.key == key) {
                Some(g) if g.members.last() == Some(&row) => {}
                Some(g) => g.members.push(row),
                None => groups.push(Group { key: key.clone(), members: vec![row] }),
            }
        }
    }
    groups.sort_by(|a, b| {
        a.key.is_empty().cmp(&b.key.is_empty()).then(b.members.len().cmp(&a.members.len())).then(a.key.cmp(&b.key))
    });
    groups
}

/// Une ligne cochée (P1-T21e2) : le numéro de la demande et la version que la page montrait, écrits `WS-12:3`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pick {
    pub number: ConversationNumber,
    pub version: Version,
}

/// Lignes cochées refusées.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PicksError {
    #[error("aucune demande cochée")]
    Empty,
    #[error("trop de demandes cochées")]
    TooMany,
    #[error("case mal formée")]
    Malformed,
    #[error("deux versions pour une même demande")]
    Conflict,
}

/// Les lignes cochées, dans l'ordre de la page, chacune une fois (une ligne de plusieurs groupes arrive plusieurs fois
/// avec la même valeur), au plus `limits::BULK_PICKS_MAX`. `values` est déjà borné par le formulaire.
pub fn picks(values: &[String], prefix: &ConversationPrefix) -> Result<Vec<Pick>, PicksError> {
    let mut found: Vec<Pick> = Vec::new();
    for value in values {
        let pick = parse_pick(value, prefix).ok_or(PicksError::Malformed)?;
        match found.iter().find(|p| p.number == pick.number) {
            Some(seen) if seen.version == pick.version => {}
            Some(_) => return Err(PicksError::Conflict),
            None if found.len() == BULK_PICKS_MAX => return Err(PicksError::TooMany),
            None => found.push(pick),
        }
    }
    if found.is_empty() { Err(PicksError::Empty) } else { Ok(found) }
}

/// `WS-12:3` : un numéro de cette instance, `:`, puis une version en chiffres ASCII sans zéro en tête.
fn parse_pick(value: &str, prefix: &ConversationPrefix) -> Option<Pick> {
    let (number, version) = value.split_once(':')?;
    // Vide ou trop long : `parse` le refuse ; un signe `+` qu'il accepterait est refusé ici.
    if !version.bytes().all(|b| b.is_ascii_digit()) || (version.len() > 1 && version.starts_with('0')) {
        return None;
    }
    Some(Pick {
        number: ConversationNumber::parse(number, prefix).ok()?,
        version: Version::new(version.parse().ok()?).ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(rows: &[&[&str]]) -> Vec<Vec<String>> {
        rows.iter().map(|r| r.iter().map(|k| (*k).to_owned()).collect()).collect()
    }

    #[test]
    fn ac_p1_t21_search_text_is_cleaned_and_bounded() {
        assert_eq!(SearchText::parse(""), Ok(None));
        assert_eq!(SearchText::parse(" \t\n "), Ok(None));
        let text = SearchText::parse("  écran\u{202E}   éteint\u{0007}\n").unwrap().unwrap();
        assert_eq!(text.as_str(), "écran éteint");
        let text = SearchText::parse("\u{200F}شاشة\u{061C}\u{200B} سوداء\u{FEFF}").unwrap().unwrap();
        assert_eq!(text.as_str(), "شاشة سوداء");
        assert_eq!(SearchText::parse("\u{200E}\u{200F}"), Ok(None));
        let longest = "é".repeat(SEARCH_TEXT_MAX_CHARS);
        assert_eq!(SearchText::parse(&longest).unwrap().unwrap().as_str(), longest);
        assert_eq!(SearchText::parse(&format!("{longest}a")), Err(SearchTextError::TooLong));
        // Les blancs autour ne comptent pas dans la borne.
        assert!(SearchText::parse(&format!("   {longest}   ")).unwrap().is_some());
    }

    #[test]
    fn ac_p1_t21_search_parameters_parse_exactly() {
        for by in GroupBy::ALL {
            assert_eq!(GroupBy::parse(by.as_str()), Some(by));
        }
        for period in [Period::Recent, Period::All] {
            assert_eq!(Period::parse(period.as_str()), Some(period));
        }
        for bad in ["", "Tag", "tag ", "mosque", "30"] {
            assert_eq!(GroupBy::parse(bad), None);
            assert_eq!(Period::parse(bad), None);
        }
        let now = Timestamp::from_unix_micros(100 * 86_400_000_000).unwrap();
        let since = Period::Recent.since(now).unwrap();
        assert_eq!(since.as_unix_micros(), (100 - i64::from(SEARCH_PERIOD_DAYS)) * 86_400_000_000);
        assert_eq!(Period::All.since(now), None);
        // Trop près de l'origine : tout compte.
        assert_eq!(Period::Recent.since(Timestamp::EPOCH), Some(Timestamp::EPOCH));
    }

    #[test]
    fn ac_p1_t21_search_groups_by_size_empty_last() {
        let rows = keys(&[&["b"], &["a", "b"], &[], &["a"], &["c"], &["b", "b"], &[""]]);
        let groups = group(&rows);
        let summary: Vec<(&str, &[usize])> = groups.iter().map(|g| (g.key.as_str(), g.members.as_slice())).collect();
        assert_eq!(summary, [("b", &[0, 1, 5][..]), ("a", &[1, 3][..]), ("c", &[4][..]), ("", &[2, 6][..])]);
        assert_eq!(group(&[]), []);
        // Sans regroupement : une seule clé vide, tout dans l'ordre.
        let flat = group(&keys(&[&[], &[], &[]]));
        assert_eq!(flat, [Group { key: String::new(), members: vec![0, 1, 2] }]);
    }
}
