//! Différences par lignes entre deux textes (P4-T1g1, SPEC F-KB-2). Pur, à coût borné : le début et la fin communs sont
//! retirés, puis la plus longue sous-suite commune est cherchée sur le milieu, s'il tient dans
//! `limits::ARTICLE_DIFF_MAX_CELLS`.

use crate::limits;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffLine {
    Same(String),
    Removed(String),
    Added(String),
}

/// Une différence repliée : une ligne montrée, ou un nombre de lignes identiques cachées.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffPart {
    Line(DiffLine),
    Hidden(usize),
}

/// Toutes les lignes, dans l'ordre : `Same` et `Removed` redonnent l'ancien texte, `Same` et `Added` le nouveau, une fois
/// jointes par `\n` (un texte vide n'a aucune ligne). Là où le texte change, les retraits précèdent les ajouts.
pub fn diff(old: &str, new: &str) -> Vec<DiffLine> {
    let (old, new) = (lines(old), lines(new));
    let start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let (head, old) = old.split_at(start);
    let new = new.get(start..).unwrap_or_default();
    // Fin commune, cherchée après le début commun : une ligne ne compte jamais deux fois.
    let end = old.iter().rev().zip(new.iter().rev()).take_while(|(a, b)| a == b).count();
    let (old, tail) = old.split_at(old.len().saturating_sub(end));
    let new = new.get(..new.len().saturating_sub(end)).unwrap_or_default();

    let same = |line: &&str| DiffLine::Same((*line).to_owned());
    let mut out: Vec<DiffLine> = head.iter().map(same).collect();
    if old.len().saturating_mul(new.len()) <= limits::ARTICLE_DIFF_MAX_CELLS {
        out.extend(middle(old, new));
    } else {
        out.extend(old.iter().map(|line| DiffLine::Removed((*line).to_owned())));
        out.extend(new.iter().map(|line| DiffLine::Added((*line).to_owned())));
    }
    out.extend(tail.iter().map(same));
    out
}

fn lines(text: &str) -> Vec<&str> {
    if text.is_empty() { Vec::new() } else { text.split('\n').collect() }
}

/// Plus longue sous-suite commune : `table[i][j]` en est la longueur pour les `i` premières lignes de `old` et les `j`
/// premières de `new` ; on la remonte depuis la fin.
fn middle(old: &[&str], new: &[&str]) -> Vec<DiffLine> {
    let mut table: Vec<Vec<u32>> = vec![vec![0; new.len() + 1]];
    for a in old {
        let (mut row, mut left) = (vec![0], 0);
        if let Some(above) = table.last() {
            for (b, pair) in new.iter().zip(above.windows(2)) {
                if let [diagonal, up] = *pair {
                    left = if a == b { diagonal + 1 } else { up.max(left) };
                    row.push(left);
                }
            }
        }
        table.push(row);
    }
    let length = |i: usize, j: usize| table.get(i).and_then(|row| row.get(j)).copied().unwrap_or_default();

    let (mut i, mut j) = (old.len(), new.len());
    let mut out = Vec::new();
    // Chaque tour prend une ligne au moins d'un des deux textes : une boucle bornée, quoi qu'il arrive.
    for _ in 0..old.len() + new.len() {
        let a = i.checked_sub(1).and_then(|at| old.get(at));
        let b = j.checked_sub(1).and_then(|at| new.get(at));
        match (a, b) {
            (Some(a), Some(b)) if a == b => {
                out.push(DiffLine::Same((*a).to_owned()));
                (i, j) = (i - 1, j - 1);
            }
            // Sans cette ligne ajoutée, la partie commune est aussi longue. Pris d'abord : une fois remis à l'endroit, le
            // retrait précède l'ajout.
            (_, Some(b)) if length(i, j - 1) == length(i, j) => {
                out.push(DiffLine::Added((*b).to_owned()));
                j -= 1;
            }
            (Some(a), _) => {
                out.push(DiffLine::Removed((*a).to_owned()));
                i -= 1;
            }
            _ => break,
        }
    }
    out.reverse();
    out
}

/// Replie les longues zones identiques : garde `context` lignes autour de chaque changement (à l'écran :
/// `limits::ARTICLE_DIFF_CONTEXT_LINES`) et compte les lignes cachées.
pub fn hunks(lines: Vec<DiffLine>, context: usize) -> Vec<DiffPart> {
    // Distance au changement le plus proche avant, puis après.
    let distance = |from: &mut usize, line: &DiffLine| {
        *from = if matches!(line, DiffLine::Same(_)) { from.saturating_add(1) } else { 0 };
        Some(*from)
    };
    let before: Vec<usize> = lines.iter().scan(usize::MAX, distance).collect();
    let mut after: Vec<usize> = lines.iter().rev().scan(usize::MAX, distance).collect();
    after.reverse();

    let mut parts = Vec::new();
    let mut hidden = 0;
    for ((line, before), after) in lines.into_iter().zip(before).zip(after) {
        if before.min(after) > context {
            hidden += 1;
            continue;
        }
        if hidden > 0 {
            parts.push(DiffPart::Hidden(hidden));
            hidden = 0;
        }
        parts.push(DiffPart::Line(line));
    }
    if hidden > 0 {
        parts.push(DiffPart::Hidden(hidden));
    }
    parts
}
