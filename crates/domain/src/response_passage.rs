//! Passages d'une réponse type (ADR 0022, P1-T21f3) : un passage est un paragraphe, bloc de lignes séparé des autres par
//! une ligne vide. Le texte reste stocké entier ; les passages servent à dire ce qu'une traduction doit revoir.
//!
//! L'état d'un passage n'est jamais écrit : il se déduit de l'original en vigueur et, pour chaque passage de la
//! traduction, du texte du passage de l'original qu'il traduit (`sources`). Il ne peut donc pas mentir après un retour
//! arrière, une écriture concurrente ou un changement d'original.

use crate::limits;

/// Passages d'un texte, dans l'ordre : blocs séparés par au moins une ligne vide ou faite d'espaces, lignes gardées
/// telles quelles. Au plus `RESPONSE_PASSAGES_MAX` : au-delà (texte enregistré avant la borne), le reste entre dans le
/// dernier passage, séparé par une ligne vide.
pub fn split(text: &str) -> Vec<String> {
    let mut blocks: Vec<String> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    for line in text.split('\n').chain(std::iter::once("")) {
        if line.trim().is_empty() {
            if !current.is_empty() {
                blocks.push(current.join("\n"));
                current.clear();
            }
        } else {
            current.push(line);
        }
    }
    if blocks.len() > limits::RESPONSE_PASSAGES_MAX {
        let tail = blocks.split_off(limits::RESPONSE_PASSAGES_MAX.saturating_sub(1));
        blocks.push(tail.join("\n\n"));
    }
    blocks
}

/// Nombre de passages d'un texte, sans borne (refus d'un texte trop découpé à l'écriture).
pub fn count(text: &str) -> usize {
    let mut count = 0;
    let mut inside = false;
    for line in text.split('\n') {
        let blank = line.trim().is_empty();
        if !blank && !inside {
            count += 1;
        }
        inside = !blank;
    }
    count
}

/// État d'un passage, déduit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassageState {
    /// Le passage de l'original qu'il traduit existe encore tel quel.
    UpToDate,
    /// L'original a changé à cet endroit : la traduction traduisait `source`, l'original dit maintenant `original`.
    ToReview,
    /// Passage nouveau de l'original, sans traduction.
    ToTranslate,
    /// Traduction d'un passage retiré de l'original : à retirer.
    Orphan,
}

/// Une ligne de la comparaison : le passage de l'original (absent pour `Orphan`), celui de la traduction (absent pour
/// `ToTranslate`) et le texte de l'original qu'il traduisait (absent s'il n'est pas connu).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassageRow {
    pub state: PassageState,
    pub original: Option<String>,
    pub translation: Option<String>,
    pub source: Option<String>,
}

/// Compare les passages de l'original en vigueur à ceux d'une traduction, dont le i-ième traduit `sources[i]` (pas de
/// source connue au-delà de `sources`). Les lignes suivent l'ordre de l'original ; un passage traduit est à jour quand
/// sa source se retrouve dans l'original, dans l'ordre (le premier possible). Entre deux passages à jour, l'original et
/// la traduction restants se répondent dans l'ordre (à revoir) ; un passage de l'original en trop est à traduire, une
/// traduction en trop est à retirer.
pub fn compare(original: &[String], translation: &[String], sources: &[String]) -> Vec<PassageRow> {
    let sources = sources.iter().map(Some).chain(std::iter::repeat(None));
    let pairs: Vec<(&String, Option<&String>)> = translation.iter().zip(sources).collect();
    let mut rows = Vec::new();
    let mut rest = pairs.as_slice();
    let mut pending: Vec<&String> = Vec::new();
    for passage in original {
        let Some(at) = rest.iter().position(|(_, source)| *source == Some(passage)) else {
            pending.push(passage);
            continue;
        };
        let (gap, after) = rest.split_at(at);
        flush(&mut rows, &pending, gap);
        pending.clear();
        if let Some(((text, source), tail)) = after.split_first() {
            rows.push(PassageRow {
                state: PassageState::UpToDate,
                original: Some(passage.clone()),
                translation: Some((*text).clone()),
                source: source.cloned(),
            });
            rest = tail;
        }
    }
    flush(&mut rows, &pending, rest);
    rows
}

/// Passages de l'original et de la traduction restés sans correspondance entre deux passages à jour.
fn flush(rows: &mut Vec<PassageRow>, original: &[&String], translation: &[(&String, Option<&String>)]) {
    let width = original.len().max(translation.len());
    for i in 0..width {
        let (passage, translated) = (original.get(i), translation.get(i));
        let state = match (passage, translated) {
            (Some(_), Some(_)) => PassageState::ToReview,
            (Some(_), None) => PassageState::ToTranslate,
            _ => PassageState::Orphan,
        };
        rows.push(PassageRow {
            state,
            original: passage.map(|p| (*p).clone()),
            translation: translated.map(|(text, _)| (*text).clone()),
            source: translated.and_then(|(_, source)| source.cloned()),
        });
    }
}

/// Une langue est validée quand chacun de ses passages est à jour (ADR 0022 point 5).
pub fn validated(rows: &[PassageRow]) -> bool {
    rows.iter().all(|row| row.state == PassageState::UpToDate)
}
