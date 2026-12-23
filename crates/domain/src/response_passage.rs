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
    // Les passages au-delà du 19e forment le dernier (vide tant que la borne n'est pas atteinte).
    let tail = blocks.split_off(blocks.len().min(limits::RESPONSE_PASSAGES_MAX.saturating_sub(1)));
    if !tail.is_empty() {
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
/// source connue au-delà de `sources`). Les lignes suivent l'ordre de l'original, puis viennent les passages à retirer.
/// 1. À jour : la plus longue suite de passages dont la source est le passage de l'original, dans l'ordre (à égalité,
///    la plus tardive dans l'original).
/// 2. Déplacé : un passage de l'original resté seul prend la première traduction restante de même source ; il est à
///    revoir (sa place a changé).
/// 3. Les passages restants se répondent dans l'ordre (à revoir) ; un passage de l'original en trop est à traduire, une
///    traduction en trop est à retirer.
pub fn compare(original: &[String], translation: &[String], sources: &[String]) -> Vec<PassageRow> {
    let sources = sources.iter().map(Some).chain(std::iter::repeat(None));
    let pairs: Vec<(&String, Option<&String>)> = translation.iter().zip(sources).collect();
    let mut assigned: Vec<Option<(usize, PassageState)>> = vec![None; original.len()];
    let mut used = vec![false; pairs.len()];
    let mut assign = |assigned: &mut Vec<Option<(usize, PassageState)>>, i: usize, j: usize, state| {
        if let (Some(slot), Some(taken)) = (assigned.get_mut(i), used.get_mut(j)) {
            *slot = Some((j, state));
            *taken = true;
        }
    };
    for (i, j) in in_order(original, &pairs) {
        assign(&mut assigned, i, j, PassageState::UpToDate);
    }
    let free = |assigned: &[Option<(usize, PassageState)>]| -> Vec<usize> {
        let taken: Vec<usize> = assigned.iter().flatten().map(|(j, _)| *j).collect();
        (0..pairs.len()).filter(|j| !taken.contains(j)).collect()
    };
    for (i, passage) in original.iter().enumerate() {
        if assigned.get(i).is_some_and(Option::is_none) {
            let moved = free(&assigned).into_iter().find(|j| pairs.get(*j).is_some_and(|(_, s)| *s == Some(passage)));
            if let Some(j) = moved {
                assign(&mut assigned, i, j, PassageState::ToReview);
            }
        }
    }
    let alone: Vec<usize> = (0..original.len()).filter(|i| assigned.get(*i).is_some_and(Option::is_none)).collect();
    for (i, j) in alone.into_iter().zip(free(&assigned)) {
        assign(&mut assigned, i, j, PassageState::ToReview);
    }
    let row = |state, original: Option<&String>, pair: Option<&(&String, Option<&String>)>| PassageRow {
        state,
        original: original.cloned(),
        translation: pair.map(|(text, _)| (*text).clone()),
        source: pair.and_then(|(_, source)| source.cloned()),
    };
    let mut rows: Vec<PassageRow> = original
        .iter()
        .zip(&assigned)
        .map(|(passage, slot)| match slot {
            Some((j, state)) => row(*state, Some(passage), pairs.get(*j)),
            None => row(PassageState::ToTranslate, Some(passage), None),
        })
        .collect();
    rows.extend(free(&assigned).into_iter().map(|j| row(PassageState::Orphan, None, pairs.get(j))));
    rows
}

/// Plus longue suite de passages (indice dans l'original, indice dans la traduction) dont la source est le passage de
/// l'original, dans l'ordre des deux. Tableau borné par le nombre de passages (au plus `RESPONSE_PASSAGES_MAX` chacun
/// après `split`).
fn in_order(original: &[String], pairs: &[(&String, Option<&String>)]) -> Vec<(usize, usize)> {
    let (n, m) = (original.len(), pairs.len());
    let same = |i: usize, j: usize| original.get(i).is_some_and(|o| pairs.get(j).is_some_and(|(_, s)| *s == Some(o)));
    let at = |table: &[Vec<usize>], i: usize, j: usize| table.get(i).and_then(|row| row.get(j)).copied().unwrap_or(0);
    // table[i][j] : longueur de la plus longue suite commune de original[i..] et pairs[j..].
    let mut table = vec![vec![0; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            let value =
                if same(i, j) { at(&table, i + 1, j + 1) + 1 } else { at(&table, i + 1, j).max(at(&table, i, j + 1)) };
            if let Some(cell) = table.get_mut(i).and_then(|row| row.get_mut(j)) {
                *cell = value;
            }
        }
    }
    let (mut i, mut j, mut found) = (0, 0, Vec::new());
    // Chaque pas avance dans l'original ou la traduction : un pas par passage des deux suffit.
    for _ in original.iter().chain(pairs.iter().map(|(text, _)| *text)) {
        if same(i, j) {
            found.push((i, j));
            (i, j) = (i + 1, j + 1);
        } else if at(&table, i + 1, j) == at(&table, i, j) {
            // Passer ce passage de l'original ne fait rien perdre.
            i += 1;
        } else {
            j += 1;
        }
    }
    found
}

/// Une langue est validée quand chacun de ses passages est à jour (ADR 0022 point 5).
pub fn validated(rows: &[PassageRow]) -> bool {
    rows.iter().all(|row| row.state == PassageState::UpToDate)
}

/// Geste d'une personne sur une ligne de la comparaison (ADR 0022 point 6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PassageEdit {
    /// Le passage traduit dit bien le passage de l'original en vigueur : il le traduit désormais.
    Validate,
    /// Nouveau texte du passage (corrigé ou traduit), qui traduit le passage de l'original en vigueur.
    Write(String),
    /// Le passage traduit est retiré (passage retiré de l'original).
    Remove,
}

/// Passages d'une traduction et, pour chacun, le texte du passage de l'original qu'il traduit (vide : inconnu).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rewritten {
    pub passages: Vec<String>,
    pub sources: Vec<String>,
}

/// Traduction après un geste sur la ligne `at` de `compare` : les passages traduits sont repris dans l'ordre des lignes
/// (ordre de l'original, puis passages à retirer) avec leur source, seule la ligne `at` change. `None` si le geste ne
/// s'applique pas à cette ligne (pas de passage de l'original à traduire, rien à valider ou à retirer, texte vide ou de
/// plusieurs passages).
pub fn apply(rows: &[PassageRow], at: usize, edit: &PassageEdit) -> Option<Rewritten> {
    let target = rows.get(at)?;
    let edited = match (edit, &target.original, &target.translation) {
        (PassageEdit::Validate, Some(original), Some(text)) => Some((text.clone(), original.clone())),
        (PassageEdit::Write(text), Some(original), _) if count(text) == 1 => {
            Some((split(text).concat(), original.clone()))
        }
        // Seul un passage dont l'original a disparu se retire.
        (PassageEdit::Remove, None, Some(_)) => None,
        _ => return None,
    };
    let kept = rows.iter().enumerate().filter(|(i, _)| *i != at).filter_map(|(i, row)| {
        let text = row.translation.clone()?;
        Some((i, (text, row.source.clone().unwrap_or_default())))
    });
    let mut all: Vec<(usize, (String, String))> = kept.chain(edited.map(|pair| (at, pair))).collect();
    all.sort_by_key(|(i, _)| *i);
    let (passages, sources) = all.into_iter().map(|(_, pair)| pair).unzip();
    Some(Rewritten { passages, sources })
}

/// Sources d'une traduction réécrite d'un bloc : un passage au texte inchangé garde la sienne (personne ne l'a relu) ;
/// un passage écrit traduit le passage de l'original en vigueur auquel répondait celui qu'il remplace, ou celui de même
/// place si le nombre de passages change (vide : aucun). `true` : au moins un passage inchangé.
pub fn carried(original: &[String], old: &Rewritten, new: &[String]) -> (Vec<String>, bool) {
    let rows = compare(original, &old.passages, &old.sources);
    let source_at = |j: usize| old.sources.get(j).cloned().unwrap_or_default();
    // Passage de l'original en vigueur face à l'ancien passage `j`.
    let facing = |j: usize| {
        let (text, source) = (old.passages.get(j), old.sources.get(j));
        let row = rows.iter().find(|row| row.translation.as_ref() == text && row.source.as_ref() == source);
        row.and_then(|row| row.original.clone()).unwrap_or_else(|| source_at(j))
    };
    let mut free: Vec<usize> = (0..old.passages.len()).collect();
    let mut unchanged = false;
    let mut sources = Vec::with_capacity(new.len());
    for (i, text) in new.iter().enumerate() {
        let same = free.iter().copied().find(|j| old.passages.get(*j) == Some(text));
        sources.push(match same {
            Some(j) => {
                free.retain(|k| *k != j);
                unchanged = true;
                source_at(j)
            }
            None if new.len() == old.passages.len() => facing(i),
            None => original.get(i).cloned().unwrap_or_default(),
        });
    }
    (sources, unchanged)
}
