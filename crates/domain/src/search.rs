//! Recherche de demandes (P1-T21e1, SPEC F-SEARCH-2, CIBLE écran 09) : quelques mots cherchés tels quels, sans tenir
//! compte de la casse, puis un seul regroupement à la fois. La normalisation de l'arabe, l'index plein texte et la
//! syntaxe `tag:` viendront avec P2-T5 ; ce module ne fait que lire l'entrée et ranger des résultats déjà bornés.

use std::time::Duration;

use crate::Timestamp;
use crate::limits::{SEARCH_PERIOD_DAYS, SEARCH_TEXT_MAX_CHARS};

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
