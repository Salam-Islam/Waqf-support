//! Second filet du masquage (ADR 0025 §3, P6-T9e) : après les règles ([`crate::redact`]), un petit détecteur local dit où
//! il reste une donnée personnelle. Ce qu'il trouve est masqué, puis le texte masqué est relu une fois. Encore une donnée,
//! une panne, un délai dépassé ou une réponse invalide : une erreur, et rien ne part. Pas encore branché.
//!
//! [`Passed`] est la preuve de cette relecture : ce module seul la fabrique, le texte masqué puis la requête la portent, et
//! ni [`crate::llm::ChatRequest::new`] ni l'adaptateur d'un profil externe n'acceptent une requête sans elle.

use std::collections::HashSet;
use std::future::Future;
use std::ops::Range;
use std::time::Duration;

use domain::limits;

use crate::personal::{Gender, Known};
use crate::profile::Profile;
use crate::redact::{Extra, Kind, Masked, Redacted, mask};

/// Ce que le détecteur croit avoir trouvé.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Category {
    Person,
    Address,
    Other,
}

impl Category {
    fn kind(self) -> Kind {
        match self {
            Category::Person => Kind::Person(Gender::Unsaid),
            Category::Address => Kind::Address,
            Category::Other => Kind::Literal,
        }
    }
}

/// Une donnée trouvée : sa place dans le texte lu, en octets. Rien n'est supposé juste avant [`redact_checked`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detection {
    pub category: Category,
    pub bytes: Range<usize>,
}

/// Pourquoi rien ne peut partir. Aucune variante ne porte de contenu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DetectorError {
    #[error("texte trop long pour être masqué")]
    TooLarge,
    #[error("détecteur en panne")]
    Unavailable,
    #[error("détecteur trop lent")]
    Timeout,
    #[error("réponse du détecteur invalide")]
    Malformed,
    #[error("donnée personnelle encore trouvée après le masquage")]
    StillFound,
}

/// Port vers le détecteur, qui tourne **chez nous** : le texte, déjà masqué par les règles, peut encore porter un nom. Il
/// ne calcule pas sur le fil appelant : le délai ne coupe qu'une attente.
pub trait Detector {
    fn detect(&self, text: &str) -> impl Future<Output = Result<Vec<Detection>, DetectorError>> + Send;
}

/// Preuve que le détecteur a relu le texte sans plus rien y trouver. Se fabrique seulement ici.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Passed(());

/// Comme [`crate::redact::redact_all`], avec le détecteur en second filet : le seul chemin vers un profil externe.
pub async fn redact_checked(
    profile: &Profile,
    inputs: &[&str],
    known: &[Known<'_>],
    detector: &impl Detector,
) -> Result<Vec<Redacted>, DetectorError> {
    within(limits::AI_DETECTOR_TIMEOUT, profile, inputs, known, detector).await
}

/// Un seul délai pour toutes les lectures.
async fn within(
    delay: Duration,
    profile: &Profile,
    inputs: &[&str],
    known: &[Known<'_>],
    detector: &impl Detector,
) -> Result<Vec<Redacted>, DetectorError> {
    let checked = tokio::time::timeout(delay, async {
        let rules = mask(profile, inputs, known, &Extra::default()).map_err(|_| DetectorError::TooLarge)?;
        let found = read(detector, &rules).await?;
        if found.values.is_empty() {
            return Ok(rules);
        }
        let masked = mask(profile, inputs, known, &found).map_err(|_| DetectorError::TooLarge)?;
        if read(detector, &masked).await?.values.is_empty() { Ok(masked) } else { Err(DetectorError::StillFound) }
    });
    let masked = checked.await.map_err(|_| DetectorError::Timeout)??;
    Ok(masked.into_iter().map(|one| one.redacted.passed(Passed(()))).collect())
}

/// Interroge le détecteur sur chaque message et contrôle ses réponses.
async fn read(detector: &impl Detector, masked: &[Masked]) -> Result<Extra, DetectorError> {
    let mut extra = Extra::default();
    let mut seen = HashSet::new();
    let mut count = 0;
    for one in masked {
        let text = one.redacted.text();
        let found = detector.detect(text).await?;
        count += found.len();
        if count > limits::AI_DETECTIONS_MAX {
            return Err(DetectorError::Malformed);
        }
        let (chars, starts): (Vec<char>, Vec<usize>) = text.char_indices().map(|(at, c)| (c, at)).unzip();
        // Une place juste commence et finit au début d'un signe, ou à la fin du texte.
        let sign = |byte: usize| {
            if byte == text.len() { Ok(chars.len()) } else { starts.binary_search(&byte) }
                .map_err(|_| DetectorError::Malformed)
        };
        let mut zones = Vec::new();
        for Detection { category, bytes } in found {
            let place = sign(bytes.start)?..sign(bytes.end)?;
            if place.is_empty() || place.len() > limits::AI_DETECTION_MAX_CHARS {
                return Err(DetectorError::Malformed);
            }
            for (exact, whole) in pieces(&chars, &one.origins, place, category) {
                if whole.len() > limits::AI_DETECTION_MAX_CHARS {
                    return Err(DetectorError::Malformed);
                }
                let origin = |at: usize| one.origins.get(at).copied().flatten();
                if let (Some(start), Some(last)) = (origin(whole.start), origin(whole.end - 1)) {
                    zones.push((start, last + 1, category.kind()));
                }
                // Le mot entier, et la valeur telle que trouvée (« كريم » dans « وكريم »), à chercher partout.
                for range in [whole, exact] {
                    let value: String = chars.get(range).unwrap_or_default().iter().collect();
                    if seen.insert((category, value.clone())) {
                        extra.values.push((category.kind(), value));
                    }
                }
            }
        }
        extra.zones.push(zones);
    }
    Ok(extra)
}

/// Morceaux d'une place hors des repères (`origins` : `None`), sans les blancs du bord ni, pour un nom ou une adresse, sa
/// ponctuation ; puis chacun élargi aux mots entiers. Un morceau sans lettre ni chiffre n'est pas une donnée.
fn pieces(
    chars: &[char],
    origins: &[Option<usize>],
    place: Range<usize>,
    category: Category,
) -> Vec<(Range<usize>, Range<usize>)> {
    let free = |at: usize, wanted: &dyn Fn(char) -> bool| {
        origins.get(at).is_some_and(Option::is_some) && chars.get(at).is_some_and(|&c| wanted(c))
    };
    let word = |at: usize| free(at, &char::is_alphanumeric);
    let kept = |at: usize| free(at, &|c| c.is_alphanumeric() || (category == Category::Other && !c.is_whitespace()));
    let mut found = Vec::new();
    let mut next = place.start;
    for run in origins.get(place).unwrap_or_default().split(Option::is_none) {
        let (from, end) = (next, next + run.len());
        next = end + 1;
        let (Some(first), Some(last)) = ((from..end).find(|&at| kept(at)), (from..end).rfind(|&at| kept(at))) else {
            continue;
        };
        if !(first..=last).any(word) {
            continue;
        }
        let start = (0..first).rev().take_while(|&at| word(at)).last().unwrap_or(first);
        let stop = (last + 1..chars.len()).take_while(|&at| word(at)).last().unwrap_or(last);
        found.push((first..last + 1, start..stop + 1));
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Slow(Duration);

    impl Detector for Slow {
        async fn detect(&self, _: &str) -> Result<Vec<Detection>, DetectorError> {
            tokio::time::sleep(self.0).await;
            Ok(Vec::new())
        }
    }

    /// Le délai couvre toutes les lectures ensemble : chacune, seule, tiendrait.
    #[tokio::test]
    async fn ac_p6_t9_slow_detector_sends_nothing() {
        let local = Profile::local();
        let read = |inputs: &'static [&'static str], each| {
            let local = &local;
            async move { within(Duration::from_millis(500), local, inputs, &[], &Slow(each)).await.map(|all| all.len()) }
        };
        assert_eq!(read(&["a"], Duration::ZERO).await, Ok(1));
        assert_eq!(read(&["a", "b", "c", "d"], Duration::from_millis(200)).await, Err(DetectorError::Timeout));
    }
}
