//! Disposition automatique d'un parcours (P5-T10b, « Ranger », BOT §16, ADR 0019 §3), en cases logiques : la colonne
//! d'un bloc est la plus longue marche qui y mène depuis un bloc sans entrée (le Début, ou un bloc non atteint), la
//! rangée son rang dans la colonne ; un bloc que rien n'atteint et qui a une suite va juste avant elle (P5-T7k). Dans une colonne, les blocs suivent l'ordre de leur premier parent (rangée, puis
//! rang de la sortie), puis l'ordre du parcours. Déterministe et sans chevauchement ; tout lien va vers la droite (le
//! graphe n'a pas de boucle). L'écran multiplie par la taille d'une case et calcule le miroir en arabe.

use super::{BlockId, FlowId, Graph};

/// Case d'un bloc : colonne (de gauche à droite dans l'ordre de lecture) et rangée (de haut en bas), à partir de 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Cell {
    pub column: usize,
    pub row: usize,
}

/// La case de chaque bloc du parcours, dans l'ordre du parcours ; `None` pour un parcours inconnu.
pub fn layout(graph: &Graph, flow: FlowId) -> Option<Vec<(BlockId, Cell)>> {
    let blocks = &graph.flows().iter().find(|f| f.id == flow)?.blocks;
    let count = blocks.len();
    let rank = |id: BlockId| blocks.iter().position(|b| b.id == id);
    // Liens (parent, rang de la sortie, enfant), en rangs dans le parcours.
    let links: Vec<(usize, usize, usize)> = blocks
        .iter()
        .enumerate()
        .flat_map(|(p, b)| b.kind.exits().into_iter().enumerate().map(move |(e, t)| (p, e, t)))
        .filter_map(|(p, e, t)| Some((p, e, rank(t?)?)))
        .collect();
    // Colonnes : relaxations successives, une par bloc (sans boucle, la plus longue marche a moins de `count` liens ;
    // au plus 150 blocs par parcours, donc pas d'arrêt anticipé à garder).
    let mut column = vec![0_usize; count];
    for _ in 0..count {
        for &(p, _, c) in &links {
            let want = column.get(p).map_or(0, |x| x + 1);
            if let Some(slot) = column.get_mut(c) {
                *slot = (*slot).max(want);
            }
        }
    }
    // Ce que le Début n'atteint pas (un bloc dupliqué) se rapproche de sa suite, sans jamais repasser devant un parent.
    let mut reached: Vec<bool> = (0..count).map(|i| i == 0).collect();
    for _ in 0..count {
        for &(p, _, c) in &links {
            if reached.get(p) == Some(&true)
                && let Some(slot) = reached.get_mut(c)
            {
                *slot = true;
            }
        }
    }
    for _ in 0..count {
        for p in (0..count).filter(|p| reached.get(*p) == Some(&false)) {
            let next = links.iter().filter(|(from, ..)| *from == p).filter_map(|(_, _, c)| column.get(*c)).min();
            if let Some(before) = next.and_then(|c| c.checked_sub(1))
                && let Some(slot) = column.get_mut(p)
            {
                *slot = before;
            }
        }
    }
    // Rangées, colonne par colonne : un parent est toujours dans une colonne plus à gauche, déjà rangée.
    let mut row: Vec<usize> = vec![0; count];
    let last = column.iter().copied().max().unwrap_or(0);
    for col in 0..=last {
        let mut here: Vec<(Option<(usize, usize)>, usize)> = (0..count)
            .filter(|i| column.get(*i) == Some(&col))
            .map(|i| {
                let parent =
                    links.iter().filter(|(_, _, c)| *c == i).filter_map(|(p, e, _)| Some((*row.get(*p)?, *e))).min();
                (parent, i)
            })
            .collect();
        // Sans parent, après les autres : un bloc non atteint ne prend pas la place d'un bloc du chemin.
        here.sort_by_key(|(parent, i)| (parent.is_none(), *parent, *i));
        for (r, (_, i)) in here.into_iter().enumerate() {
            if let Some(slot) = row.get_mut(i) {
                *slot = r;
            }
        }
    }
    let cell = |i: usize| Cell { column: column.get(i).copied().unwrap_or(0), row: row.get(i).copied().unwrap_or(0) };
    Some(blocks.iter().enumerate().map(|(i, b)| (b.id, cell(i))).collect())
}
